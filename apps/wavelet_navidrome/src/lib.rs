mod service;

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
    LibraryFilter, LibraryItem, LibraryKind, MainWindow, NavidromeState, NavidromeView,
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
        CardStyle::gradient(240.0, rgb(0x3DA9FC), rgb(0x0B5FD1), rgb(0xFFFFFF))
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

        // TODO: search, and opening an item (album tracks, artist, playlist), then playback.
        state.on_search(|| {});
        state.on_open(|_kind, _id| {});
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
