mod api;
mod format;

use std::cell::RefCell;
use std::collections::HashSet;

use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel, Weak};
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};
use wavelet_ui::{
    BrowseTab, Category, MainWindow, NowPlaying, RadioState, RadioView, SearchRow, StationCard,
};

use api::{Api, Station};

/// Radio Browser: internet radio stations by popularity, genre, country and
/// language. Stations play through the shared player in `wavelet_music`.
#[derive(Default)]
pub struct RadioBrowserApp;

/// Logo size to download, in pixels.
const LOGO_SIZE: i32 = 128;

impl App for RadioBrowserApp {
    fn id(&self) -> &'static str {
        "radiobrowser"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "RadioBrowser".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0xFFAE33), rgb(0xE8590C), rgb(0xFFFFFF)).with_icon_size(90.0)
    }

    fn attach(&self, ui: &MainWindow) {
        wavelet_music::install(ui);
        STATE.with(|state| state.borrow_mut().favorites = load_favorites());
        wire(ui);
    }
}

// --- state --------------------------------------------------------------------

#[derive(Default)]
struct State {
    popular: Vec<Station>,
    /// Genres, countries and languages, once loaded.
    categories: [Option<Vec<api::Category>>; 3],
    list: Vec<Station>,
    by_votes: bool,
    favorites: Vec<Station>,
    /// The stations handed to the player, to find the one it is playing.
    queued: Vec<Station>,
    /// Stations voted for since startup.
    voted: HashSet<String>,
    station: Option<Station>,
    /// The views below the current one (station -> list -> browse).
    nav: Vec<RadioView>,
    /// Bumped whenever a list or logos are asked for anew; late answers are dropped.
    request: u64,
    /// What the search screen is showing, and a counter bumped on every keystroke.
    search: Vec<Station>,
    search_request: u64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State { by_votes: true, ..State::default() });
}

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

async fn api() -> Api {
    static API: tokio::sync::OnceCell<Api> = tokio::sync::OnceCell::const_new();
    API.get_or_init(Api::connect).await.clone()
}

// --- wiring -------------------------------------------------------------------

fn wire(ui: &MainWindow) {
    let state = ui.global::<RadioState>();

    state.on_screen_opened({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            if with_state(|s| s.popular.is_empty()) {
                load_tab(&window, BrowseTab::Popular);
            }
        }
    });

    state.on_select_tab({
        let ui = ui.as_weak();
        move |tab| {
            if let Some(window) = ui.upgrade() {
                window.global::<RadioState>().set_tab(tab);
                load_tab(&window, tab);
            }
        }
    });

    state.on_open_station({
        let ui = ui.as_weak();
        move |id| {
            let Some(window) = ui.upgrade() else { return };
            let found = with_state(|s| {
                s.popular.iter().chain(&s.list).chain(&s.favorites).find(|st| st.uuid == id.as_str()).cloned()
            });
            if let Some(station) = found {
                show_station(&window, station);
            }
        }
    });

    state.on_open_category({
        let ui = ui.as_weak();
        move |id| {
            let Some(window) = ui.upgrade() else { return };
            let tab = window.global::<RadioState>().get_tab();
            open_category(&window, tab, id.to_string());
        }
    });

    state.on_open_tag({
        let ui = ui.as_weak();
        move |tag| {
            let Some(window) = ui.upgrade() else { return };
            let tag = tag.to_string();
            let title = format::title_case(&tag);
            open_list(&window, title, 1, ListSource::Tag(tag));
        }
    });

    state.on_open_favorites({
        let ui = ui.as_weak();
        move || {
            if let Some(window) = ui.upgrade() {
                open_list(&window, "Favorites".into(), 4, ListSource::Favorites);
            }
        }
    });

    state.on_play_station({
        let ui = ui.as_weak();
        move |id| {
            let Some(window) = ui.upgrade() else { return };
            play(&window, Some(id.to_string()));
        }
    });

    state.on_play_list({
        let ui = ui.as_weak();
        move || {
            if let Some(window) = ui.upgrade() {
                play(&window, None);
            }
        }
    });

    state.on_cycle_sort({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            let by_votes = with_state(|s| {
                s.by_votes = !s.by_votes;
                s.by_votes
            });
            resort(&window, by_votes);
        }
    });

    state.on_toggle_favorite({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            if let Some(station) = with_state(|s| s.station.clone()) {
                flip_favorite(&window, station);
            }
        }
    });

    // The Now Playing screen: its buttons act on the station being played.
    state.on_playing_changed({
        let ui = ui.as_weak();
        move || {
            if let Some(window) = ui.upgrade() {
                show_playing(&window);
            }
        }
    });

    state.on_toggle_playing_favorite({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            if let Some(station) = playing_station(&window) {
                flip_favorite(&window, station);
            }
        }
    });

    state.on_vote_playing({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            let Some(station) = playing_station(&window) else { return };
            let uuid = station.uuid;
            // Marked at once, and taken back if the service refuses.
            if !with_state(|s| s.voted.insert(uuid.clone())) {
                return;
            }
            show_playing(&window);

            let ui = window.as_weak();
            wavelet_music::handle().spawn(async move {
                if api().await.vote(&uuid).await.is_err() {
                    let _ = ui.upgrade_in_event_loop(move |window| {
                        with_state(|s| s.voted.remove(&uuid));
                        show_playing(&window);
                    });
                }
            });
        }
    });

    state.on_search({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            let state = window.global::<RadioState>();
            with_state(|s| {
                s.search_request += 1;
                s.search.clear();
                s.nav.push(state.get_view());
            });
            state.set_search_results(ModelRc::default());
            state.set_search_busy(false);
            state.set_view(RadioView::Search);
        }
    });

    state.on_search_edited({
        let ui = ui.as_weak();
        move |query| {
            let Some(window) = ui.upgrade() else { return };
            let query = query.trim().to_owned();
            let request = with_state(|s| {
                s.search_request += 1;
                s.search_request
            });
            let state = window.global::<RadioState>();

            if query.is_empty() {
                with_state(|s| s.search.clear());
                state.set_search_results(ModelRc::default());
                state.set_search_busy(false);
                return;
            }

            state.set_search_busy(true);
            let ui = window.as_weak();
            wavelet_music::handle().spawn(async move {
                // Wait for a pause in typing before asking the server.
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let result = api().await.search(&query).await.unwrap_or_default();
                let _ = ui.upgrade_in_event_loop(move |window| show_search(&window, result, request));
            });
        }
    });

    state.on_search_chosen({
        let ui = ui.as_weak();
        move |id| {
            let Some(window) = ui.upgrade() else { return };
            let found = with_state(|s| s.search.iter().find(|st| st.uuid == id.as_str()).cloned());
            if let Some(station) = found {
                show_station(&window, station);
            }
        }
    });

    state.on_search_cancel({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            let previous = with_state(|s| {
                s.search_request += 1;
                s.search.clear();
                s.nav.pop()
            });
            let state = window.global::<RadioState>();
            state.set_search_results(ModelRc::default());
            state.set_search_busy(false);
            state.set_view(previous.unwrap_or(RadioView::Browse));
        }
    });

    state.on_go_back({
        let ui = ui.as_weak();
        move || {
            let Some(window) = ui.upgrade() else { return };
            // Anything still loading for the screen we leave is dropped.
            let previous = with_state(|s| {
                s.request += 1;
                s.nav.pop()
            });
            let state = window.global::<RadioState>();
            state.set_loading(false);
            state.set_view(previous.unwrap_or(RadioView::Browse));
        }
    });
}

// --- browse ---------------------------------------------------------------------

fn load_tab(window: &MainWindow, tab: BrowseTab) {
    let state = window.global::<RadioState>();
    state.set_error("".into());

    // Cached already?
    if tab == BrowseTab::Popular {
        if !with_state(|s| s.popular.is_empty()) {
            return;
        }
    } else if let Some(cached) = with_state(|s| s.categories[tab_index(tab)].clone()) {
        state.set_categories(category_model(&cached));
        return;
    }

    if tab != BrowseTab::Popular {
        state.set_categories(ModelRc::default());
    }
    state.set_loading(true);
    let request = with_state(|s| {
        s.request += 1;
        s.request
    });
    let ui = window.as_weak();

    wavelet_music::handle().spawn(async move {
        let api = api().await;

        match tab {
            BrowseTab::Popular => {
                let result = api.popular().await;
                let _ = ui.upgrade_in_event_loop(move |window| {
                    let state = window.global::<RadioState>();
                    if with_state(|s| s.request) != request {
                        return;
                    }
                    state.set_loading(false);
                    match result {
                        Ok(stations) => {
                            with_state(|s| s.popular = stations.clone());
                            state.set_popular(card_model(&stations));
                            spawn_logos(window.as_weak(), &stations, Logos::Popular, request);
                        }
                        Err(message) => {
                            tracing::warn!("{message}");
                            state.set_error(message.into());
                        }
                    }
                });
            }
            _ => {
                let result = match tab {
                    BrowseTab::Genres => api.genres().await,
                    BrowseTab::Countries => api.countries().await,
                    _ => api.languages().await,
                };
                let _ = ui.upgrade_in_event_loop(move |window| {
                    let state = window.global::<RadioState>();
                    if with_state(|s| s.request) != request {
                        return;
                    }
                    state.set_loading(false);
                    match result {
                        Ok(categories) => {
                            state.set_categories(category_model(&categories));
                            with_state(|s| s.categories[tab_index(tab)] = Some(categories));
                        }
                        Err(message) => state.set_error(message.into()),
                    }
                });
            }
        }
    });
}

fn tab_index(tab: BrowseTab) -> usize {
    match tab {
        BrowseTab::Genres | BrowseTab::Popular => 0,
        BrowseTab::Countries => 1,
        BrowseTab::Languages => 2,
    }
}

fn open_category(window: &MainWindow, tab: BrowseTab, id: String) {
    let found = with_state(|s| {
        s.categories[tab_index(tab)].as_ref().and_then(|list| list.iter().find(|c| c.id == id).cloned())
    });
    let Some(category) = found else { return };
    let hue = with_state(|s| {
        s.categories[tab_index(tab)].as_ref().and_then(|l| l.iter().position(|c| c.id == id)).unwrap_or(0)
    }) as i32;

    let (title, source) = match tab {
        BrowseTab::Countries => (category.name.clone(), ListSource::Country(id)),
        BrowseTab::Languages => (format::title_case(&category.name), ListSource::Language(id)),
        _ => (format::title_case(&category.name), ListSource::Tag(id)),
    };
    open_list(window, title, hue, source);
}

// --- lists ----------------------------------------------------------------------

enum ListSource {
    Tag(String),
    Country(String),
    Language(String),
    Favorites,
}

/// Opens the list screen for `source` right away, then fills it in.
fn open_list(window: &MainWindow, title: String, hue: i32, source: ListSource) {
    let state = window.global::<RadioState>();

    let request = with_state(|s| {
        s.request += 1;
        s.nav.push(state.get_view());
        s.list.clear();
        s.by_votes = true;
        s.request
    });

    state.set_list_title(title.into());
    state.set_list_subtitle("".into());
    state.set_list_hue(hue);
    state.set_sort_label("By Votes".into());
    state.set_list(ModelRc::default());
    state.set_error("".into());
    state.set_view(RadioView::List);

    if let ListSource::Favorites = source {
        let favorites = with_state(|s| s.favorites.clone());
        fill_list(window, Ok(favorites), request);
        return;
    }

    state.set_loading(true);
    let ui = window.as_weak();
    wavelet_music::handle().spawn(async move {
        let api = api().await;
        let result = match source {
            ListSource::Tag(tag) => api.by_tag(&tag).await,
            ListSource::Country(code) => api.by_country(&code).await,
            ListSource::Language(language) => api.by_language(&language).await,
            ListSource::Favorites => Ok(Vec::new()),
        };
        let _ = ui.upgrade_in_event_loop(move |window| fill_list(&window, result, request));
    });
}

fn fill_list(window: &MainWindow, result: Result<Vec<Station>, String>, request: u64) {
    if with_state(|s| s.request) != request {
        return;
    }
    let state = window.global::<RadioState>();
    state.set_loading(false);

    match result {
        Ok(mut stations) => {
            sort(&mut stations, true);
            state.set_list_subtitle(format::count(stations.len() as u32).into());
            with_state(|s| s.list = stations.clone());
            state.set_list(card_model(&stations));
            spawn_logos(window.as_weak(), &stations, Logos::List, request);
        }
        Err(message) => state.set_error(message.into()),
    }
}

fn sort(stations: &mut [Station], by_votes: bool) {
    if by_votes {
        stations.sort_by(|a, b| b.votes.cmp(&a.votes));
    } else {
        stations.sort_by_key(|station| station.name.to_lowercase());
    }
}

/// Re-sorts the open list, keeping the logos that are already loaded.
fn resort(window: &MainWindow, by_votes: bool) {
    let state = window.global::<RadioState>();
    state.set_sort_label(if by_votes { "By Votes" } else { "By Name" }.into());

    let order: Vec<String> = with_state(|s| {
        sort(&mut s.list, by_votes);
        s.list.iter().map(|station| station.uuid.clone()).collect()
    });

    let current = state.get_list();
    let mut cards: Vec<StationCard> = current.iter().collect();
    cards.sort_by_key(|card| order.iter().position(|id| id.as_str() == card.id.as_str()).unwrap_or(usize::MAX));
    state.set_list(ModelRc::new(VecModel::from(cards)));
}

// --- one station ----------------------------------------------------------------

fn show_station(window: &MainWindow, station: Station) {
    let state = window.global::<RadioState>();

    // The card (with its logo if it is already loaded) from wherever it is shown.
    let id = station.uuid.clone();
    let existing = state
        .get_popular()
        .iter()
        .chain(state.get_list().iter())
        .find(|card| card.id == id.as_str());
    let card = existing.unwrap_or_else(|| format::card(&station));

    let favorite = with_state(|s| {
        s.nav.push(state.get_view());
        s.station = Some(station.clone());
        s.favorites.iter().any(|f| f.uuid == station.uuid)
    });

    state.set_station(card);
    state.set_station_country(station.country.clone().into());
    state.set_station_language(format::title_case(&station.language).into());
    state.set_station_format(format::format_of(&station).into());
    state.set_station_votes(format::thousands(station.votes).into());
    let tags: Vec<SharedString> = station.tags.iter().take(3).map(|tag| format::title_case(tag).into()).collect();
    state.set_station_tags(ModelRc::new(VecModel::from(tags)));
    state.set_station_favorite(favorite);
    state.set_view(RadioView::Station);
}

// --- playing ----------------------------------------------------------------------

/// The station the player is on, if it is one of ours.
fn playing_station(window: &MainWindow) -> Option<Station> {
    let id = window.global::<NowPlaying>().get_station_id();
    with_state(|s| s.queued.iter().find(|st| st.uuid == id.as_str()).cloned())
}

/// Updates the heart and thumb on the Now Playing screen.
fn show_playing(window: &MainWindow) {
    let id = window.global::<NowPlaying>().get_station_id();
    let (favorite, voted) = with_state(|s| {
        (s.favorites.iter().any(|f| f.uuid == id.as_str()), s.voted.contains(id.as_str()))
    });
    let state = window.global::<RadioState>();
    state.set_playing_favorite(favorite);
    state.set_playing_voted(voted);
}

/// Adds the station to the favourites, or removes it.
fn flip_favorite(window: &MainWindow, station: Station) {
    let (favorite, shown) = with_state(|s| {
        let was = s.favorites.iter().any(|f| f.uuid == station.uuid);
        if was {
            s.favorites.retain(|f| f.uuid != station.uuid);
        } else {
            s.favorites.insert(0, station.clone());
        }
        save_favorites(&s.favorites);
        (!was, s.station.as_ref().is_some_and(|open| open.uuid == station.uuid))
    });
    // The station screen may be showing the same station.
    if shown {
        window.global::<RadioState>().set_station_favorite(favorite);
    }
    show_playing(window);
}

/// Plays `id` (or the open list from the top when `None`).
fn play(window: &MainWindow, id: Option<String>) {
    let state = window.global::<RadioState>();
    let in_list = state.get_view() == RadioView::List;

    let (queue, start, clicked) = with_state(|s| {
        if in_list {
            s.queued = s.list.clone();
            let start = id.as_ref().and_then(|id| s.list.iter().position(|st| st.uuid == *id)).unwrap_or(0);
            let clicked = s.list.get(start).map(|st| st.uuid.clone());
            (s.list.iter().map(format::track).collect::<Vec<_>>(), start, clicked)
        } else {
            let station = s.station.clone().filter(|st| id.as_deref().is_none_or(|id| id == st.uuid));
            match station {
                Some(station) => {
                    s.queued = vec![station.clone()];
                    (vec![format::track(&station)], 0, Some(station.uuid))
                }
                None => (Vec::new(), 0, None),
            }
        }
    });

    if queue.is_empty() {
        return;
    }
    wavelet_music::play(queue, start);

    if let Some(uuid) = clicked {
        wavelet_music::handle().spawn(async move { api().await.count_click(&uuid).await });
    }
}

// --- search ---------------------------------------------------------------------

fn show_search(window: &MainWindow, stations: Vec<Station>, request: u64) {
    // Typed more in the meantime, or left the screen.
    if with_state(|s| s.search_request) != request {
        return;
    }
    let state = window.global::<RadioState>();
    state.set_search_busy(false);

    let rows: Vec<SearchRow> = stations
        .iter()
        .map(|station| {
            let card = format::card(station);
            SearchRow {
                id: card.id,
                title: card.name,
                subtitle: card.subtitle,
                art: Image::default(),
                has_art: false,
                hue: card.hue,
                initials: card.initials,
            }
        })
        .collect();
    state.set_search_results(ModelRc::new(VecModel::from(rows)));

    let urls: Vec<Option<String>> = stations
        .iter()
        .map(|station| {
            let url = station.favicon.trim();
            (url.starts_with("http://") || url.starts_with("https://")).then(|| url.to_owned())
        })
        .collect();
    with_state(|s| s.search = stations);

    let ui = window.as_weak();
    wavelet_music::handle().spawn(wavelet_music::load_pictures(urls, LOGO_SIZE, move |index, cover| {
        let _ = ui.upgrade_in_event_loop(move |window| {
            if with_state(|s| s.search_request) != request {
                return;
            }
            let model = window.global::<RadioState>().get_search_results();
            if let Some(mut row) = model.row_data(index) {
                row.art = wavelet_music::cover_image(cover);
                row.has_art = true;
                model.set_row_data(index, row);
            }
        });
    }));
}

// --- models and logos -------------------------------------------------------------

fn card_model(stations: &[Station]) -> ModelRc<StationCard> {
    ModelRc::new(VecModel::from(stations.iter().map(format::card).collect::<Vec<_>>()))
}

fn category_model(categories: &[api::Category]) -> ModelRc<Category> {
    let rows: Vec<Category> = categories
        .iter()
        .enumerate()
        .map(|(index, category)| Category {
            id: category.id.as_str().into(),
            name: if category.id.len() == 2 && category.id.chars().all(|c| c.is_ascii_uppercase()) {
                category.name.as_str().into()
            } else {
                format::title_case(&category.name).into()
            },
            count: format::count(category.stations).into(),
            hue: index as i32,
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

#[derive(Clone, Copy)]
enum Logos {
    Popular,
    List,
}

/// Downloads the stations' pictures and puts them on their cards as they arrive.
fn spawn_logos(ui: Weak<MainWindow>, stations: &[Station], target: Logos, request: u64) {
    let urls: Vec<Option<String>> = stations
        .iter()
        .map(|station| {
            let url = station.favicon.trim();
            (url.starts_with("http://") || url.starts_with("https://")).then(|| url.to_owned())
        })
        .collect();
    if urls.iter().all(Option::is_none) {
        return;
    }
    // Rows can be re-sorted while logos load, so cards are matched by id.
    let ids: Vec<String> = stations.iter().map(|station| station.uuid.clone()).collect();

    wavelet_music::handle().spawn(wavelet_music::load_pictures(urls, LOGO_SIZE, move |index, cover| {
        let id = ids[index].clone();
        let _ = ui.upgrade_in_event_loop(move |window| {
            if with_state(|s| s.request) != request {
                return;
            }
            let state = window.global::<RadioState>();
            let model = match target {
                Logos::Popular => state.get_popular(),
                Logos::List => state.get_list(),
            };
            let Some(row) = model.iter().position(|card| card.id == id.as_str()) else { return };
            if let Some(mut card) = model.row_data(row) {
                card.logo = wavelet_music::cover_image(cover);
                card.has_logo = true;
                model.set_row_data(row, card);
            }
        });
    }));
}

// --- favourites on disk -----------------------------------------------------------

const FAVORITES_FILE: &str = "radio_favorites.toml";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Favorites {
    #[serde(default)]
    stations: Vec<Station>,
}

fn load_favorites() -> Vec<Station> {
    if let Some(favorites) = wavelet_config::load::<Favorites>(FAVORITES_FILE) {
        return favorites.stations;
    }
    // Earlier versions wrote JSON.
    wavelet_config::config_dir()
        .and_then(|folder| std::fs::read_to_string(folder.join("radio_favorites.json")).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_favorites(favorites: &[Station]) {
    let favorites = Favorites { stations: favorites.to_vec() };
    if let Err(error) = wavelet_config::save(FAVORITES_FILE, &favorites) {
        tracing::warn!("couldn't save the favourite stations: {error}");
    }
}
