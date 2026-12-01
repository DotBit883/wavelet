mod service;

use std::{cell::RefCell, rc::Rc};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

use slint::{
    ComponentHandle, Image, Model, ModelExt, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel, Weak,
};
use tokio::runtime::Runtime;
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};
use wavelet_ui::{
    LibraryFilter, LibraryItem, LibraryKind, MainWindow, NavidromeState, NavidromeView, NowPlaying,
};

use service::{Cover, Item, Kind};

#[derive(Default)]
pub struct NavidromeApp {
    /// Network work runs here; created the first time the app is attached.
    runtime: OnceLock<Runtime>,
}

impl App for NavidromeApp {
    fn id(&self) -> &'static str {
        "navidrome"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "Navidrome".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0x4FB4FF), rgb(0x1459D9), rgb(0xFFFFFF)).with_icon_size(76.0)
    }

    fn attach(&self, ui: &MainWindow) {
        let runtime = self.runtime.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("failed to start the Navidrome runtime")
        });
        let handle = runtime.handle().clone();

        // Bumped on every sign-in and sign-out. Results from an older session
        // arrive late and are dropped instead of overwriting the new state.
        let session = Arc::new(AtomicU64::new(0));
        let state = ui.global::<NavidromeState>();

        state.on_sign_in({
            let ui = ui.as_weak();
            let session = session.clone();

            move |server, username, password| {
                let id = session.fetch_add(1, Ordering::SeqCst) + 1;

                if let Some(window) = ui.upgrade() {
                    let state = window.global::<NavidromeState>();
                    state.set_busy(true);
                    state.set_error("".into());
                }

                handle.spawn(sign_in(
                    Connection { ui: ui.clone(), session: session.clone(), id },
                    server.to_string(),
                    username.to_string(),
                    password.to_string(),
                ));
            }
        });

        state.on_sign_out({
            let ui = ui.as_weak();

            move || {
                session.fetch_add(1, Ordering::SeqCst);

                if let Some(window) = ui.upgrade() {
                    let state = window.global::<NavidromeState>();
                    state.set_all_items(ModelRc::default());
                    state.set_items(ModelRc::default());
                    state.set_filter(LibraryFilter::All);
                    state.set_busy(false);
                    state.set_view(NavidromeView::Login);
                }
            }
        });

        state.on_filter_changed({
            let ui = ui.as_weak();

            move |_filter| {
                if let Some(window) = ui.upgrade() {
                    apply_filter(&window.global::<NavidromeState>());
                }
            }
        });

        // TODO: search, album/artist/playlist screens, and real audio output.
        // Until playback exists, opening an item loads it into the mini player
        // as the current "track"; Next moves to the following item in the list.
        state.on_search(|| {});

        let current = Rc::new(RefCell::new(String::new()));

        state.on_open({
            let ui = ui.as_weak();
            let current = current.clone();

            move |_kind, id| {
                let Some(window) = ui.upgrade() else { return };
                let items = window.global::<NavidromeState>().get_all_items();

                if let Some(item) = items.iter().find(|item| item.id == id) {
                    *current.borrow_mut() = id.to_string();
                    show_now_playing(&window.global::<NowPlaying>(), &item);
                }
            }
        });

        let now_playing = ui.global::<NowPlaying>();

        now_playing.on_play_pause({
            let ui = ui.as_weak();

            move || {
                if let Some(window) = ui.upgrade() {
                    let now_playing = window.global::<NowPlaying>();
                    now_playing.set_playing(!now_playing.get_playing());
                }
            }
        });

        now_playing.on_next({
            let ui = ui.as_weak();

            move || {
                let Some(window) = ui.upgrade() else { return };
                let items = window.global::<NavidromeState>().get_items();
                let count = items.row_count();
                if count == 0 {
                    return;
                }

                let position = items.iter().position(|item| item.id.as_str() == current.borrow().as_str());
                let following = position.map_or(0, |i| (i + 1) % count);

                if let Some(item) = items.row_data(following) {
                    *current.borrow_mut() = item.id.to_string();
                    show_now_playing(&window.global::<NowPlaying>(), &item);
                }
            }
        });
    }
}

/// Handle for sending results back to the UI from a background task.
#[derive(Clone)]
struct Connection {
    ui: Weak<MainWindow>,
    session: Arc<AtomicU64>,
    id: u64,
}

impl Connection {
    /// Runs `update` on the UI thread, unless the session has been replaced.
    fn post(&self, update: impl FnOnce(&NavidromeState) + Send + 'static) {
        let (session, id) = (self.session.clone(), self.id);

        let _ = self.ui.upgrade_in_event_loop(move |window| {
            if session.load(Ordering::SeqCst) == id {
                update(&window.global::<NavidromeState>());
            }
        });
    }
}

async fn sign_in(connection: Connection, server: String, username: String, password: String) {
    let (client, items) = match service::connect(&server, &username, &password).await {
        Ok(connected) => connected,
        Err(message) => {
            connection.post(move |state| {
                state.set_busy(false);
                state.set_error(message.into());
            });
            return;
        }
    };

    // Show the library right away; covers fill in as they download.
    let shown = items.clone();
    connection.post(move |state| {
        state.set_all_items(item_model(shown));
        apply_filter(state);
        state.set_busy(false);
        state.set_view(NavidromeView::Library);
    });

    let covers = connection.clone();
    service::load_covers(client, &items, move |index, cover| {
        covers.post(move |state| set_cover(state, index, cover));
    })
    .await;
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
fn apply_filter(state: &NavidromeState) {
    let filter = state.get_filter();

    let shown = state.get_all_items().filter(move |item| match filter {
        LibraryFilter::All => true,
        LibraryFilter::Albums => item.kind == LibraryKind::Album,
        LibraryFilter::Artists => item.kind == LibraryKind::Artist,
        LibraryFilter::Playlists => item.kind == LibraryKind::Playlist,
    });

    state.set_items(ModelRc::new(shown));
}

/// `index` is the position in `all-items`.
fn set_cover(state: &NavidromeState, index: usize, cover: Cover) {
    let items = state.get_all_items();
    let Some(mut item) = items.row_data(index) else { return };

    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(cover.width, cover.height);
    pixels.make_mut_bytes().copy_from_slice(&cover.rgba);

    item.cover = Image::from_rgba8(pixels);
    items.set_row_data(index, item);
}

/// Loads `item` into the mini player. The artist line is the part of the
/// subtitle after the bullet ("Album • Maroon 5"), or the whole subtitle.
fn show_now_playing(now_playing: &NowPlaying, item: &LibraryItem) {
    let artist = item.subtitle.rsplit('•').next().unwrap_or("").trim();

    now_playing.set_title(item.title.clone());
    now_playing.set_artist(artist.into());
    now_playing.set_artwork(item.cover.clone());
    now_playing.set_playing(true);
    now_playing.set_active(true);
}
