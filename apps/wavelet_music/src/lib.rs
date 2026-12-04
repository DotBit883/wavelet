//! What the music apps (Navidrome, Jellyfin) share: the library, album, playlist
//! and artist screens' logic, playback, and the two services' clients.
//!
//! The screens are in `ui/` and use one global, `MusicState`. Each app crate
//! provides its own sign-in screen and, once the user is signed in, hands the
//! session over with [`Signin::succeed`]. Only one service is signed in at a
//! time: signing in to the other replaces it.

mod account;
mod equalizer;
pub mod jellyfin;
mod model;
pub mod mpd;
pub mod navidrome;
mod player;
mod source;
mod stream;
pub mod youtube;

use tracing::{info, warn};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use slint::{
    ComponentHandle, Image, Model, ModelExt, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel, Weak,
};
use tokio::runtime::{Handle, Runtime};
use wavelet_ui::{
    LibraryFilter, LibraryItem, LibraryKind, MainWindow, MusicState, MusicView, NowPlaying, SearchRow, TrackRow,
};

pub use model::{Cover, Item, Kind, Live, Track};
pub use source::Source;

use account::Account;
use model::{Detail, Hit, HitKind};
use player::{Player, Snapshot};

/// Cover sizes (pixels): library cards, song rows, album rows, the mini player.
const CARD_COVER_SIZE: i32 = 200;
const ROW_COVER_SIZE: i32 = 96;
const ALBUM_ROW_COVER_SIZE: i32 = 128;
const NOW_PLAYING_COVER_SIZE: i32 = 256;

// Network work and playback are shared by both apps.
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static PLAYER: OnceLock<Player> = OnceLock::new();

/// Bumped on every sign-in, cancel and sign-out. Results from an older attempt
/// arrive late and are dropped instead of overwriting the new state.
static SESSION: AtomicU64 = AtomicU64::new(0);
/// Bumped whenever a different album/playlist/artist screen is opened.
static SCREEN_REQUEST: AtomicU64 = AtomicU64::new(0);
/// The signed-in service.
static SOURCE: Mutex<Option<Source>> = Mutex::new(None);
/// The one the play queue came from, which may no longer be the one on screen.
static PLAYING_SOURCE: Mutex<Option<Source>> = Mutex::new(None);
/// Bumped on every keystroke in the search field.
static SEARCH_REQUEST: AtomicU64 = AtomicU64::new(0);
/// What the search screen is showing (to find a tapped row's song or item).
static SEARCH_HITS: Mutex<Vec<Hit>> = Mutex::new(Vec::new());
/// How long typing must pause before a search is sent.
const SEARCH_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
/// The songs of the screen that is open (what Play and a tapped row queue).
static SCREEN_TRACKS: Mutex<Vec<Track>> = Mutex::new(Vec::new());

thread_local! {
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
    /// Screens to come back to (an album opened from an artist).
    static HISTORY: RefCell<Vec<Back>> = const { RefCell::new(Vec::new()) };
}

/// The runtime the music apps run their network tasks on.
pub fn handle() -> Handle {
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("failed to start the music runtime")
        })
        .handle()
        .clone()
}

fn source() -> Option<Source> {
    SOURCE.lock().unwrap().clone()
}

/// Connects the shared screens to their logic. Every music app calls this when
/// it is attached; only the first call does anything.
pub fn install(ui: &MainWindow) {
    if INSTALLED.with(|installed| installed.replace(true)) {
        return;
    }

    let player = start_player(ui.as_weak());
    let _ = PLAYER.set(player.clone());
    let state = ui.global::<MusicState>();

    state.on_opened({
        let ui = ui.as_weak();

        move |service| {
            if let Some(window) = ui.upgrade() {
                open_service(&window, &service);
            }
        }
    });

    state.on_sign_out({
        let ui = ui.as_weak();
        let player = player.clone();

        move || {
            SESSION.fetch_add(1, Ordering::SeqCst);
            Account::forget();
            *SOURCE.lock().unwrap() = None;
            HISTORY.with(|history| history.borrow_mut().clear());
            player.stop();
            player.forget();
            info!("signed out");

            if let Some(window) = ui.upgrade() {
                reset(&window.global::<MusicState>());
            }
        }
    });

    state.on_filter_changed({
        let ui = ui.as_weak();

        move |_filter| {
            if let Some(window) = ui.upgrade() {
                apply_filter(&window.global::<MusicState>());
            }
        }
    });

    state.on_open({
        let ui = ui.as_weak();

        move |kind, id| {
            let Some(window) = ui.upgrade() else { return };
            let state = window.global::<MusicState>();
            // A library song plays, followed by the ones after it.
            if kind == LibraryKind::Song {
                if let (Some(Source::Youtube(api)), Some(player)) = (source(), PLAYER.get()) {
                    let songs = api.songs();
                    if let Some(index) = songs.iter().position(|track| track.id == id.as_str()) {
                        player.play(songs.to_vec(), index);
                    }
                }
                return;
            }
            let Some(item) = find_item(&state, &id) else { return };
            open_item(&window, kind, item);
        }
    });

    state.on_search({
        let ui = ui.as_weak();

        move || {
            let Some(window) = ui.upgrade() else { return };
            let state = window.global::<MusicState>();
            SEARCH_REQUEST.fetch_add(1, Ordering::SeqCst);
            SEARCH_HITS.lock().unwrap().clear();
            state.set_search_results(ModelRc::default());
            state.set_search_busy(false);
            state.set_view(MusicView::Search);
        }
    });

    state.on_search_edited({
        let ui = ui.as_weak();

        move |query| {
            let Some(window) = ui.upgrade() else { return };
            let request = SEARCH_REQUEST.fetch_add(1, Ordering::SeqCst) + 1;
            let query = query.trim().to_owned();
            let state = window.global::<MusicState>();

            if query.is_empty() {
                SEARCH_HITS.lock().unwrap().clear();
                state.set_search_results(ModelRc::default());
                state.set_search_busy(false);
                return;
            }
            let Some(source) = source() else { return };

            state.set_search_busy(true);
            let link = Link { ui: ui.clone(), session: SESSION.load(Ordering::SeqCst) };
            handle().spawn(run_search(link, source, query, request));
        }
    });

    state.on_search_chosen({
        let ui = ui.as_weak();
        let player = player.clone();

        move |id| {
            let Some(window) = ui.upgrade() else { return };
            let hit = SEARCH_HITS.lock().unwrap().iter().find(|hit| hit.id == id.as_str()).cloned();
            let Some(hit) = hit else { return };

            match (hit.kind, hit.track) {
                (HitKind::Song, Some(track)) => player.play(vec![track], 0),
                (kind, _) => {
                    let state = window.global::<MusicState>();
                    let cover = state
                        .get_search_results()
                        .iter()
                        .find(|row| row.id == id.as_str())
                        .filter(|row| row.has_art)
                        .map(|row| row.art)
                        .unwrap_or_default();
                    let item = LibraryItem {
                        id: hit.id.as_str().into(),
                        kind: if kind == HitKind::Artist { LibraryKind::Artist } else { LibraryKind::Album },
                        title: hit.title.as_str().into(),
                        subtitle: hit.subtitle.as_str().into(),
                        cover,
                    };
                    open_item(&window, item.kind, item);
                }
            }
        }
    });

    state.on_search_cancel({
        let ui = ui.as_weak();

        move || {
            SEARCH_REQUEST.fetch_add(1, Ordering::SeqCst);
            SEARCH_HITS.lock().unwrap().clear();
            if let Some(window) = ui.upgrade() {
                let state = window.global::<MusicState>();
                state.set_search_results(ModelRc::default());
                state.set_search_busy(false);
                state.set_view(MusicView::Library);
            }
        }
    });

    state.on_close_detail({
        let ui = ui.as_weak();

        move || {
            // Anything still loading for the screen we leave is dropped.
            SCREEN_REQUEST.fetch_add(1, Ordering::SeqCst);
            let Some(window) = ui.upgrade() else { return };
            let state = window.global::<MusicState>();

            match HISTORY.with(|history| history.borrow_mut().pop()) {
                Some(Back::Detail(screen)) => {
                    screen.restore(&state);
                    *SCREEN_TRACKS.lock().unwrap() = screen.tracks;
                }
                Some(Back::Search) => {
                    clear_detail(&state);
                    SCREEN_TRACKS.lock().unwrap().clear();
                    state.set_view(MusicView::Search);
                }
                None => {
                    // Back to the library: free the screen's songs and covers.
                    clear_detail(&state);
                    SCREEN_TRACKS.lock().unwrap().clear();
                    state.set_view(MusicView::Library);
                }
            }
        }
    });

    state.on_play_all({
        let ui = ui.as_weak();
        let player = player.clone();

        move |shuffle| {
            let queue = SCREEN_TRACKS.lock().unwrap().clone();
            if !queue.is_empty() {
                play_queue(&player, queue, shuffle);
                return;
            }

            // An artist has no songs of its own: queue every song on its albums.
            let Some(window) = ui.upgrade() else { return };
            let state = window.global::<MusicState>();
            if state.get_detail_kind() != LibraryKind::Artist {
                return;
            }
            let album_ids: Vec<String> =
                state.get_detail_albums().iter().map(|album| album.id.to_string()).collect();
            let Some(source) = source() else { return };
            let player = player.clone();

            handle().spawn(async move {
                let queue = source.album_tracks(&album_ids).await;
                if !queue.is_empty() {
                    play_queue(&player, queue, shuffle);
                }
            });
        }
    });

    state.on_play_track({
        let player = player.clone();

        move |index| {
            let queue = SCREEN_TRACKS.lock().unwrap().clone();
            if (index as usize) < queue.len() {
                player.play(queue, index as usize);
            }
        }
    });

    // The mini player's buttons.
    let now_playing = ui.global::<NowPlaying>();
    now_playing.on_play_pause({
        let player = player.clone();
        move || player.toggle()
    });
    now_playing.on_next({
        let player = player.clone();
        move || player.next()
    });
    now_playing.on_previous({
        let player = player.clone();
        move || player.previous()
    });
    now_playing.on_seek({
        let player = player.clone();
        move |fraction| player.seek(fraction)
    });
    now_playing.on_stop({
        let player = player.clone();
        move || player.stop()
    });
    now_playing.on_set_volume(|volume| {
        wavelet_config::update(|settings| settings.volume = volume);
        apply_sound_settings();
    });

    // Pick up where the last run left off.
    now_playing.set_volume(wavelet_config::settings().volume);
    apply_sound_settings();
    apply_remote_settings(ui);
    if let Some(account) = Account::load() {
        handle().spawn(resume(begin_signin(ui), account));
    }
}

/// What the remote control server reports.
static PLAYBACK: Mutex<Option<mpd::Playback>> = Mutex::new(None);

struct Remote {
    ui: Weak<MainWindow>,
    player: Player,
}

impl mpd::Remote for Remote {
    fn playback(&self) -> mpd::Playback {
        let mut playback = PLAYBACK.lock().unwrap().clone().unwrap_or_default();
        playback.volume = (wavelet_config::settings().volume * 100.0).round() as u32;
        playback
    }

    fn control(&self, control: mpd::Control) {
        use mpd::Control;
        match control {
            Control::Play | Control::Pause(false) => self.player.resume(),
            Control::Pause(true) => self.player.pause(true),
            Control::Toggle => self.player.toggle(),
            Control::Stop => self.player.stop(),
            Control::Next => self.player.next(),
            Control::Previous => self.player.previous(),
            Control::Seek(seconds) => {
                let length = self.playback().length;
                if length > 0 {
                    self.player.seek(seconds / length as f32);
                }
            }
            Control::Volume(percent) => {
                let volume = percent as f32 / 100.0;
                wavelet_config::update(|settings| settings.volume = volume);
                apply_sound_settings();
                let _ = self.ui.upgrade_in_event_loop(move |window| {
                    window.global::<NowPlaying>().set_volume(volume);
                });
            }
        }
    }
}

/// Starts or stops the remote control server to match the settings.
pub fn apply_remote_settings(ui: &MainWindow) {
    let settings = wavelet_config::settings();
    let remote = PLAYER.get().filter(|_| settings.remote_enabled).map(|player| {
        let remote: std::sync::Arc<dyn mpd::Remote> =
            std::sync::Arc::new(Remote { ui: ui.as_weak(), player: player.clone() });
        let password = settings.remote_password_required.then(|| settings.remote_password.clone());
        (remote, password)
    });
    mpd::serve(&handle(), remote);
}

/// Hands the saved volume, limit and tone to the player. Call after changing them.
pub fn apply_sound_settings() {
    let settings = wavelet_config::settings();
    equalizer::set(settings.bass, settings.treble);
    if let Some(player) = PLAYER.get() {
        player.set_volume(settings.volume * settings.max_volume);
    }
}

// --- signing in -------------------------------------------------------------

/// A music app came on screen: bring its library back if another one has the
/// screens. YouTube Music loads anonymously; the others use the saved sign-in.
fn open_service(window: &MainWindow, service: &str) {
    if source().is_some_and(|source| source.name() == service) {
        // Abandon whatever another app started loading meanwhile.
        cancel_signin(window);
        return;
    }
    window.global::<MusicState>().set_error("".into());
    if service == "youtube" {
        handle().spawn(begin_signin(window).youtube());
        return;
    }
    match Account::load().filter(|account| account.service() == service) {
        Some(account) => {
            handle().spawn(resume(begin_signin(window), account));
        }
        None => cancel_signin(window),
    }
}

/// Signs in with the remembered account. The server may not be reachable yet
/// (the network is still coming up), so it tries a few more times. Signing in
/// by hand in the meantime ends this.
async fn resume(signin: Signin, account: Account) {
    for wait in [5, 10, 20, 40, 80, 0] {
        let result = match &account {
            Account::Navidrome { server, username, password } => navidrome::connect(server, username, password)
                .await
                .map(|(client, items)| (Source::Navidrome(client), items)),
            Account::Jellyfin { server, access_token, user_id } => jellyfin::resume(server, access_token, user_id)
                .await
                .map(|(api, items)| (Source::Jellyfin(api), items)),
        };
        if !signin.is_current() {
            return;
        }
        match result {
            Ok((source, items)) => return signin.succeed(source, Some(account), items).await,
            Err(message) => signin.fail(message),
        }
        if wait == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        if !signin.is_current() {
            return;
        }
    }
}

/// The outcome of one sign-in attempt, reported from a background task.
pub struct Signin {
    link: Link,
}

/// Starts a sign-in attempt: shows "busy", clears the last error, and
/// invalidates any attempt still running.
pub fn begin_signin(ui: &MainWindow) -> Signin {
    let id = SESSION.fetch_add(1, Ordering::SeqCst) + 1;

    let state = ui.global::<MusicState>();
    state.set_busy(true);
    state.set_error("".into());
    state.set_quick_code("".into());

    Signin { link: Link { ui: ui.as_weak(), session: id } }
}

/// Abandons the sign-in attempt in progress (Quick Connect, usually).
pub fn cancel_signin(ui: &MainWindow) {
    SESSION.fetch_add(1, Ordering::SeqCst);

    let state = ui.global::<MusicState>();
    state.set_busy(false);
    state.set_quick_code("".into());
}

impl Signin {
    /// False once the attempt was cancelled or replaced.
    pub fn is_current(&self) -> bool {
        SESSION.load(Ordering::SeqCst) == self.link.session
    }

    pub fn fail(&self, message: String) {
        warn!("sign-in failed: {message}");
        self.link.post(move |state| {
            state.set_busy(false);
            state.set_quick_code("".into());
            state.set_error(message.into());
        });
    }

    /// Quick Connect: show the code to approve on another device.
    pub fn show_code(&self, code: String, server: String) {
        self.link.post(move |state| {
            state.set_busy(false);
            state.set_quick_server(server.into());
            let digits: Vec<slint::SharedString> =
                code.chars().map(|digit| digit.to_string().into()).collect();
            state.set_quick_digits(ModelRc::new(VecModel::from(digits)));
            state.set_quick_code(code.into());
        });
    }

    /// Signed in: shows the library, then fills in its covers.
    async fn succeed(self, source: Source, account: Option<Account>, items: Vec<Item>) {
        if !self.is_current() {
            return;
        }

        // Anonymous YouTube Music leaves the saved sign-in alone.
        if let Some(account) = &account {
            account.save();
        }
        info!("{} library loaded", source.name());

        // A different service takes over the screens. Music that is playing
        // carries on: the player keeps the connection it started with.
        let previous = SOURCE.lock().unwrap().replace(source.clone());
        let replaced = previous.is_some_and(|previous| previous.name() != source.name());

        let shown = items.clone();
        let name = source.name();
        self.link.post(move |state| {
            if replaced {
                HISTORY.with(|history| history.borrow_mut().clear());
                clear_detail(state);
            }
            state.set_source(name.into());
            state.set_all_items(item_model(shown));
            // YouTube Music has no "All" tab.
            state.set_filter(if name == "youtube" { LibraryFilter::Playlists } else { LibraryFilter::All });
            apply_filter(state);
            state.set_busy(false);
            state.set_quick_code("".into());
            state.set_view(MusicView::Library);
        });

        let covers = self.link.clone();
        let ids = items.iter().map(|item| item.cover_id.clone()).collect();
        source::load_cover_ids(Some(source), ids, CARD_COVER_SIZE, move |index, cover| {
            covers.post(move |state| set_cover(state, index, cover));
        })
        .await;
    }
}

impl Signin {
    /// Signs in to Navidrome and shows the library (or the error).
    pub async fn navidrome(self, server: String, username: String, password: String) {
        match navidrome::connect(&server, &username, &password).await {
            Ok((client, items)) => {
                let account = Account::Navidrome {
                    server: server.trim().to_owned(),
                    username: username.trim().to_owned(),
                    password,
                };
                self.succeed(Source::Navidrome(client), Some(account), items).await
            }
            Err(message) => self.fail(message),
        }
    }

    /// YouTube Music needs no sign-in: just loads what it shows.
    async fn youtube(self) {
        match youtube::connect().await {
            Ok((api, items)) => self.succeed(Source::Youtube(api), None, items).await,
            Err(message) => self.fail(message),
        }
    }

    /// Signs in to Jellyfin with a password.
    pub async fn jellyfin(self, server: String, username: String, password: String) {
        match jellyfin::connect_password(&server, &username, &password).await {
            Ok((api, items)) => {
                let account = api.account();
                self.succeed(Source::Jellyfin(api), Some(account), items).await
            }
            Err(message) => self.fail(message),
        }
    }

    /// Jellyfin Quick Connect: shows a code, then waits (up to five minutes)
    /// for it to be approved on another device.
    pub async fn jellyfin_quick_connect(self, server: String) {
        let pending = match jellyfin::start_quick_connect(&server).await {
            Ok(pending) => pending,
            Err(message) => return self.fail(message),
        };
        self.show_code(pending.code.clone(), pending.server.clone());

        for _ in 0..100 {
            if !self.is_current() {
                return;
            }
            match pending.poll().await {
                Ok(Some((api, items))) => {
                    let account = api.account();
                    return self.succeed(Source::Jellyfin(api), Some(account), items).await;
                }
                Ok(None) => {}
                Err(message) => return self.fail(message),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
        self.fail("The code wasn't approved in time. Get a new one.".into());
    }
}

/// Back to the signed-out state.
fn reset(state: &MusicState) {
    clear_detail(state);
    state.set_all_items(ModelRc::default());
    state.set_items(ModelRc::default());
    state.set_filter(LibraryFilter::All);
    state.set_busy(false);
    state.set_quick_code("".into());
    state.set_source("".into());
    state.set_view(MusicView::Login);
}

// --- playback -----------------------------------------------------------------

/// Starts the playback thread and routes what it reports into the UI: the
/// mini player, and which row is marked as playing.
fn start_player(ui: Weak<MainWindow>) -> Player {
    // The cover id of the last song shown, so one album's songs fetch it once.
    let shown_cover: std::sync::Arc<Mutex<Option<String>>> = Default::default();

    let on_change = move |snapshot: Snapshot| {
        {
            let mut playback = PLAYBACK.lock().unwrap();
            let previous = playback.clone().unwrap_or_default();
            let track = snapshot.track.as_ref();
            let mut now = mpd::Playback {
                title: track.map(|t| t.title.clone()).unwrap_or_default(),
                artist: track.map(|t| t.artist.clone()).unwrap_or_default(),
                length: track.map_or(0, |t| t.seconds),
                position: snapshot.position.as_secs_f32(),
                playing: snapshot.playing,
                loaded: track.is_some(),
                index: snapshot.index,
                queue_length: snapshot.queue_length,
                volume: 0,
                version: previous.version,
            };
            if (&now.title, now.index, now.queue_length) != (&previous.title, previous.index, previous.queue_length) {
                now.version += 1;
            }
            *playback = Some(now);
        }
        let track = snapshot.track.clone();
        let playing = snapshot.playing;
        let position = snapshot.position.as_secs_f32();

        let window = ui.clone();
        let _ = window.upgrade_in_event_loop(move |window| {
            let now_playing = window.global::<NowPlaying>();
            now_playing.set_active(track.is_some());
            now_playing.set_playing(playing);
            now_playing.set_title(track.as_ref().map(|t| t.title.as_str()).unwrap_or("").into());
            now_playing.set_artist(track.as_ref().map(|t| t.artist.as_str()).unwrap_or("").into());

            let live = track.as_ref().and_then(|t| t.live.as_ref());
            now_playing.set_live(live.is_some());
            now_playing.set_genre(live.map(|l| l.genre.as_str()).unwrap_or("").into());
            now_playing.set_format(live.map(|l| l.format.as_str()).unwrap_or("").into());
            now_playing.set_initials(live.map(|l| l.initials.as_str()).unwrap_or("").into());
            now_playing.set_hue(live.map(|l| l.hue).unwrap_or(0));
            now_playing.set_station_id(live.and(track.as_ref()).map(|t| t.id.as_str()).unwrap_or("").into());
            let length = track.as_ref().map_or(0, |t| t.seconds);
            let elapsed = (position as u32).min(if length > 0 { length } else { u32::MAX });
            now_playing.set_progress(if length > 0 { (position / length as f32).min(1.0) } else { 0.0 });
            now_playing.set_elapsed(model::clock(elapsed).into());
            now_playing.set_remaining(match length {
                0 => "".into(),
                length => format!("-{}", model::clock(length - elapsed)).into(),
            });
            if track.is_none() {
                now_playing.set_expanded(false);
            }

            let state = window.global::<MusicState>();
            state.set_playing_track_id(track.as_ref().map(|t| t.id.as_str()).unwrap_or("").into());
        });

        // Artwork: fetch when the song's cover differs from the one shown.
        let cover_id = snapshot.track.and_then(|track| track.cover_id);
        let mut shown = shown_cover.lock().unwrap();
        if *shown != cover_id {
            *shown = cover_id.clone();

            // The old picture must not stay under a song or station without one.
            let _ = ui.upgrade_in_event_loop(|window| {
                window.global::<NowPlaying>().set_artwork(Image::default());
            });

            let Some(cover_id) = cover_id else { return };
            let ui = ui.clone();
            let current = shown_cover.clone();
            let wanted = cover_id.clone();
            handle().spawn(source::load_cover_ids(
                PLAYING_SOURCE.lock().unwrap().clone(),
                vec![Some(cover_id)],
                NOW_PLAYING_COVER_SIZE,
                move |_, cover| {
                    // A slow download for something no longer playing.
                    if current.lock().unwrap().as_ref() != Some(&wanted) {
                        return;
                    }
                    // Slint images are not Send: build the image on the UI thread.
                    let _ = ui.upgrade_in_event_loop(move |window| {
                        window.global::<NowPlaying>().set_artwork(to_image(cover));
                    });
                },
            ));
        }
    };

    let take_source = || {
        let source = source();
        *PLAYING_SOURCE.lock().unwrap() = source.clone();
        source
    };
    Player::start(handle(), take_source, on_change)
}

/// Plays `queue` from `start` through the shared player (the mini player and
/// everything else follow). For apps without a sign-in, like internet radio.
pub fn play(queue: Vec<Track>, start: usize) {
    if let Some(player) = PLAYER.get() {
        player.play(queue, start);
    }
}

/// Downloads pictures by web address (radio logos), a few at a time, calling
/// `on_cover(index, cover)` as each arrives. `None` entries are skipped.
pub async fn load_pictures(
    urls: Vec<Option<String>>,
    size: i32,
    on_cover: impl Fn(usize, Cover) + Send + Sync + 'static,
) {
    source::load_cover_ids(None, urls, size, on_cover).await;
}

/// Builds a Slint image from a decoded cover. Slint images are not `Send`, so
/// call this on the UI thread.
pub fn cover_image(cover: Cover) -> Image {
    to_image(cover)
}

/// Starts `queue` from the top, shuffled if asked.
fn play_queue(player: &Player, mut queue: Vec<Track>, shuffle: bool) {
    if shuffle {
        player::shuffle(&mut queue);
    }
    player.play(queue, 0);
}

// --- screens ------------------------------------------------------------------

/// Where Back goes from an album/playlist/artist screen.
enum Back {
    /// The screen we came from (an artist, when an album was opened from it).
    Detail(Screen),
    /// The search results.
    Search,
}

/// Opens an album, playlist or artist screen for `item` and loads its content.
fn open_item(window: &MainWindow, kind: LibraryKind, item: LibraryItem) {
    let state = window.global::<MusicState>();
    let ui = window.as_weak();

    // Remember where we came from (library -> artist -> album -> back, or search).
    match state.get_view() {
        MusicView::Detail => {
            let tracks = SCREEN_TRACKS.lock().unwrap().clone();
            HISTORY.with(|history| history.borrow_mut().push(Back::Detail(Screen::capture(&state, tracks))));
        }
        MusicView::Search => HISTORY.with(|history| history.borrow_mut().push(Back::Search)),
        _ => {}
    }

    let request = SCREEN_REQUEST.fetch_add(1, Ordering::SeqCst) + 1;
    SCREEN_TRACKS.lock().unwrap().clear();

    state.set_detail_kind(kind);
    state.set_detail_title(item.title.clone());
    state.set_detail_subtitle(item.subtitle.clone());
    state.set_detail_cover(item.cover.clone());
    state.set_tracks(ModelRc::default());
    state.set_detail_albums(ModelRc::default());
    state.set_detail_loading(true);
    state.set_view(MusicView::Detail);

    let Some(source) = source() else { return };
    let session = SESSION.load(Ordering::SeqCst);

    handle().spawn(open_detail(
        Link { ui, session },
        source,
        request,
        match kind {
            LibraryKind::Album => Kind::Album,
            LibraryKind::Artist => Kind::Artist,
            LibraryKind::Playlist => Kind::Playlist,
            LibraryKind::Song => Kind::Song,
        },
        item.id.to_string(),
        item.subtitle.to_string(),
    ));
}

/// Runs a search once typing has paused, and shows the results and their pictures.
async fn run_search(link: Link, source: Source, query: String, request: u64) {
    tokio::time::sleep(SEARCH_PAUSE).await;
    // Typed more (or left the screen) in the meantime.
    if SEARCH_REQUEST.load(Ordering::SeqCst) != request {
        return;
    }

    let hits = match source.search(&query).await {
        Ok(hits) => hits,
        Err(_) => Vec::new(),
    };
    if SEARCH_REQUEST.load(Ordering::SeqCst) != request {
        return;
    }

    *SEARCH_HITS.lock().unwrap() = hits.clone();
    let ids: Vec<Option<String>> = hits.iter().map(|hit| hit.cover_id.clone()).collect();

    link.post(move |state| {
        if SEARCH_REQUEST.load(Ordering::SeqCst) != request {
            return;
        }
        let rows: Vec<SearchRow> = hits
            .iter()
            .map(|hit| SearchRow {
                id: hit.id.as_str().into(),
                title: hit.title.as_str().into(),
                subtitle: hit.subtitle.as_str().into(),
                art: Image::default(),
                has_art: false,
                // Red for songs, blue for albums, green for artists.
                hue: match hit.kind {
                    HitKind::Song => 4,
                    HitKind::Album => 0,
                    HitKind::Artist => 2,
                },
                initials: "".into(),
            })
            .collect();
        state.set_search_results(ModelRc::new(VecModel::from(rows)));
        state.set_search_busy(false);
    });

    let covers = link.clone();
    source::load_cover_ids(Some(source), ids, ROW_COVER_SIZE, move |index, cover| {
        covers.post(move |state| {
            if SEARCH_REQUEST.load(Ordering::SeqCst) != request {
                return;
            }
            let model = state.get_search_results();
            if let Some(mut row) = model.row_data(index) {
                row.art = to_image(cover);
                row.has_art = true;
                model.set_row_data(index, row);
            }
        });
    })
    .await;
}

/// A screen's worth of state, kept so that Back can return to it.
struct Screen {
    kind: LibraryKind,
    title: slint::SharedString,
    subtitle: slint::SharedString,
    cover: Image,
    tracks_model: ModelRc<TrackRow>,
    albums_model: ModelRc<LibraryItem>,
    tracks: Vec<Track>,
}

impl Screen {
    fn capture(state: &MusicState, tracks: Vec<Track>) -> Self {
        Self {
            kind: state.get_detail_kind(),
            title: state.get_detail_title(),
            subtitle: state.get_detail_subtitle(),
            cover: state.get_detail_cover(),
            tracks_model: state.get_tracks(),
            albums_model: state.get_detail_albums(),
            tracks,
        }
    }

    fn restore(&self, state: &MusicState) {
        state.set_detail_kind(self.kind);
        state.set_detail_title(self.title.clone());
        state.set_detail_subtitle(self.subtitle.clone());
        state.set_detail_cover(self.cover.clone());
        state.set_tracks(self.tracks_model.clone());
        state.set_detail_albums(self.albums_model.clone());
        state.set_detail_loading(false);
    }
}

fn clear_detail(state: &MusicState) {
    state.set_tracks(ModelRc::default());
    state.set_detail_albums(ModelRc::default());
    state.set_detail_cover(Image::default());
    state.set_detail_loading(false);
}

/// The library entry with this id, from the library or the open artist's albums.
fn find_item(state: &MusicState, id: &str) -> Option<LibraryItem> {
    state
        .get_all_items()
        .iter()
        .chain(state.get_detail_albums().iter())
        .find(|item| item.id == id)
}

/// Handle for sending results back to the UI from a background task.
#[derive(Clone)]
struct Link {
    ui: Weak<MainWindow>,
    session: u64,
}

impl Link {
    /// Runs `update` on the UI thread, unless the session has been replaced.
    fn post(&self, update: impl FnOnce(&MusicState) + Send + 'static) {
        let session = self.session;

        let _ = self.ui.upgrade_in_event_loop(move |window| {
            if SESSION.load(Ordering::SeqCst) == session {
                update(&window.global::<MusicState>());
            }
        });
    }
}

/// Loads the open album/playlist/artist screen's content and its covers.
async fn open_detail(
    link: Link,
    source: Source,
    request: u64,
    kind: Kind,
    id: String,
    subtitle: String,
) {
    let detail = match source.detail(kind, &id, &subtitle).await {
        Ok(detail) => detail,
        Err(_) => {
            link.post(move |state| state.set_detail_loading(false));
            return;
        }
    };

    // The user went back or opened something else in the meantime.
    if SCREEN_REQUEST.load(Ordering::SeqCst) != request {
        return;
    }

    let Detail { tracks, albums, subtitle } = detail;
    *SCREEN_TRACKS.lock().unwrap() = tracks.clone();

    let row_covers: Vec<Option<String>> = match kind {
        // Only playlists show a cover per song; an album's rows are numbered.
        Kind::Playlist => tracks.iter().map(|track| track.cover_id.clone()).collect(),
        _ => Vec::new(),
    };
    let album_covers: Vec<Option<String>> = albums.iter().map(|album| album.cover_id.clone()).collect();

    link.post(move |state| {
        if SCREEN_REQUEST.load(Ordering::SeqCst) != request {
            return;
        }
        state.set_detail_subtitle(subtitle.into());
        state.set_tracks(track_model(&tracks));
        state.set_detail_albums(item_model(albums));
        state.set_detail_loading(false);
    });

    let covers = link.clone();
    let rows = source::load_cover_ids(Some(source.clone()), row_covers, ROW_COVER_SIZE, move |index, cover| {
        covers.post(move |state| {
            if SCREEN_REQUEST.load(Ordering::SeqCst) != request {
                return;
            }
            let model = state.get_tracks();
            if let Some(mut row) = model.row_data(index) {
                row.cover = to_image(cover);
                model.set_row_data(index, row);
            }
        });
    });

    let covers = link.clone();
    let albums = source::load_cover_ids(Some(source), album_covers, ALBUM_ROW_COVER_SIZE, move |index, cover| {
        covers.post(move |state| {
            if SCREEN_REQUEST.load(Ordering::SeqCst) != request {
                return;
            }
            let model = state.get_detail_albums();
            if let Some(mut album) = model.row_data(index) {
                album.cover = to_image(cover);
                model.set_row_data(index, album);
            }
        });
    });

    tokio::join!(rows, albums);
}

fn track_model(tracks: &[Track]) -> ModelRc<TrackRow> {
    let rows: Vec<TrackRow> = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| TrackRow {
            id: track.id.as_str().into(),
            number: index as i32 + 1,
            title: track.title.as_str().into(),
            artist: track.artist.as_str().into(),
            duration: model::clock(track.seconds).into(),
            cover: Image::default(),
        })
        .collect();

    ModelRc::new(VecModel::from(rows))
}

fn item_model(items: Vec<Item>) -> ModelRc<LibraryItem> {
    let items: Vec<LibraryItem> = items
        .into_iter()
        .map(|item| LibraryItem {
            id: item.id.into(),
            kind: match item.kind {
                Kind::Album => LibraryKind::Album,
                Kind::Artist => LibraryKind::Artist,
                Kind::Playlist => LibraryKind::Playlist,
                Kind::Song => LibraryKind::Song,
            },
            title: item.title.into(),
            subtitle: item.subtitle.into(),
            cover: Image::default(),
        })
        .collect();

    ModelRc::new(VecModel::from(items))
}

/// Points `items` (what the carousel shows) at `all-items` narrowed by the
/// current filter. It's a live view, so covers that load later still show up.
fn apply_filter(state: &MusicState) {
    let filter = state.get_filter();

    let shown = state.get_all_items().filter(move |item| match filter {
        LibraryFilter::All => item.kind != LibraryKind::Song,
        LibraryFilter::Songs => item.kind == LibraryKind::Song,
        LibraryFilter::Albums => item.kind == LibraryKind::Album,
        LibraryFilter::Artists => item.kind == LibraryKind::Artist,
        LibraryFilter::Playlists => item.kind == LibraryKind::Playlist,
    });

    state.set_items(ModelRc::new(shown));
}

/// `index` is the position in `all-items`.
fn set_cover(state: &MusicState, index: usize, cover: Cover) {
    let items = state.get_all_items();
    let Some(mut item) = items.row_data(index) else { return };

    item.cover = to_image(cover);
    items.set_row_data(index, item);
}

fn to_image(cover: Cover) -> Image {
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(cover.width, cover.height);
    pixels.make_mut_bytes().copy_from_slice(&cover.rgba);
    Image::from_rgba8(pixels)
}
