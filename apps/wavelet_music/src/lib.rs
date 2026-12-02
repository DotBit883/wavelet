//! What the music apps (Navidrome, Jellyfin) share: the library, album, playlist
//! and artist screens' logic, playback, and the two services' clients.
//!
//! The screens are in `ui/` and use one global, `MusicState`. Each app crate
//! provides its own sign-in screen and, once the user is signed in, hands the
//! session over with [`Signin::succeed`]. Only one service is signed in at a
//! time: signing in to the other replaces it.

pub mod jellyfin;
mod model;
pub mod navidrome;
mod player;
mod source;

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
    LibraryFilter, LibraryItem, LibraryKind, MainWindow, MusicState, MusicView, NowPlaying, TrackRow,
};

pub use model::{Item, Kind};
pub use source::Source;

use model::{Cover, Detail, Track};
use player::{Player, Snapshot};

/// Cover sizes (pixels): library cards, song rows, album rows, the mini player.
const CARD_COVER_SIZE: i32 = 200;
const ROW_COVER_SIZE: i32 = 96;
const ALBUM_ROW_COVER_SIZE: i32 = 128;
const NOW_PLAYING_COVER_SIZE: i32 = 128;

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
/// The songs of the screen that is open (what Play and a tapped row queue).
static SCREEN_TRACKS: Mutex<Vec<Track>> = Mutex::new(Vec::new());

thread_local! {
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
    /// Screens to come back to (an album opened from an artist).
    static HISTORY: RefCell<Vec<Screen>> = const { RefCell::new(Vec::new()) };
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

    state.on_sign_out({
        let ui = ui.as_weak();
        let player = player.clone();

        move || {
            SESSION.fetch_add(1, Ordering::SeqCst);
            *SOURCE.lock().unwrap() = None;
            HISTORY.with(|history| history.borrow_mut().clear());
            player.stop();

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

    // TODO: search.
    state.on_search(|| {});

    state.on_open({
        let ui = ui.as_weak();

        move |kind, id| {
            let Some(window) = ui.upgrade() else { return };
            let state = window.global::<MusicState>();
            let Some(item) = find_item(&state, &id) else { return };

            // Remember the screen we are leaving (artist -> album -> back).
            if state.get_view() == MusicView::Detail {
                let tracks = SCREEN_TRACKS.lock().unwrap().clone();
                HISTORY.with(|history| history.borrow_mut().push(Screen::capture(&state, tracks)));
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
                Link { ui: ui.clone(), session },
                source,
                request,
                match kind {
                    LibraryKind::Album => Kind::Album,
                    LibraryKind::Artist => Kind::Artist,
                    LibraryKind::Playlist => Kind::Playlist,
                },
                id.to_string(),
                item.subtitle.to_string(),
            ));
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
                Some(screen) => {
                    screen.restore(&state);
                    *SCREEN_TRACKS.lock().unwrap() = screen.tracks;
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
    now_playing.on_next(move || player.next());
}

// --- signing in -------------------------------------------------------------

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
    pub async fn succeed(self, source: Source, items: Vec<Item>) {
        if !self.is_current() {
            return;
        }

        // A different service replaces the one that was signed in.
        let previous = SOURCE.lock().unwrap().replace(source.clone());
        let replaced = previous.is_some_and(|previous| previous.name() != source.name());
        if replaced {
            if let Some(player) = PLAYER.get() {
                player.stop();
            }
        }

        let shown = items.clone();
        let name = source.name();
        self.link.post(move |state| {
            if replaced {
                HISTORY.with(|history| history.borrow_mut().clear());
                clear_detail(state);
            }
            state.set_source(name.into());
            state.set_all_items(item_model(shown));
            state.set_filter(LibraryFilter::All);
            apply_filter(state);
            state.set_busy(false);
            state.set_quick_code("".into());
            state.set_view(MusicView::Library);
        });

        let covers = self.link.clone();
        let ids = items.iter().map(|item| item.cover_id.clone()).collect();
        source::load_cover_ids(source, ids, CARD_COVER_SIZE, move |index, cover| {
            covers.post(move |state| set_cover(state, index, cover));
        })
        .await;
    }
}

impl Signin {
    /// Signs in to Navidrome and shows the library (or the error).
    pub async fn navidrome(self, server: String, username: String, password: String) {
        match navidrome::connect(&server, &username, &password).await {
            Ok((client, items)) => self.succeed(Source::Navidrome(client), items).await,
            Err(message) => self.fail(message),
        }
    }

    /// Signs in to Jellyfin with a password.
    pub async fn jellyfin(self, server: String, username: String, password: String) {
        match jellyfin::connect_password(&server, &username, &password).await {
            Ok((api, items)) => self.succeed(Source::Jellyfin(api), items).await,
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
                Ok(Some((api, items))) => return self.succeed(Source::Jellyfin(api), items).await,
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
        let track = snapshot.track.clone();
        let playing = snapshot.playing;

        let window = ui.clone();
        let _ = window.upgrade_in_event_loop(move |window| {
            let now_playing = window.global::<NowPlaying>();
            now_playing.set_active(track.is_some());
            now_playing.set_playing(playing);
            now_playing.set_title(track.as_ref().map(|t| t.title.as_str()).unwrap_or("").into());
            now_playing.set_artist(track.as_ref().map(|t| t.artist.as_str()).unwrap_or("").into());

            let state = window.global::<MusicState>();
            state.set_playing_track_id(track.as_ref().map(|t| t.id.as_str()).unwrap_or("").into());
            if track.is_none() {
                now_playing.set_artwork(Image::default());
            }
        });

        // Artwork: fetch when the song's cover differs from the one shown.
        let cover_id = snapshot.track.and_then(|track| track.cover_id);
        let mut shown = shown_cover.lock().unwrap();
        if *shown != cover_id {
            *shown = cover_id.clone();

            let (Some(cover_id), Some(source)) = (cover_id, source()) else { return };
            let ui = ui.clone();
            handle().spawn(source::load_cover_ids(
                source,
                vec![Some(cover_id)],
                NOW_PLAYING_COVER_SIZE,
                move |_, cover| {
                    // Slint images are not Send: build the image on the UI thread.
                    let _ = ui.upgrade_in_event_loop(move |window| {
                        window.global::<NowPlaying>().set_artwork(to_image(cover));
                    });
                },
            ));
        }
    };

    Player::start(handle(), source, on_change)
}

/// Starts `queue` from the top, shuffled if asked.
fn play_queue(player: &Player, mut queue: Vec<Track>, shuffle: bool) {
    if shuffle {
        player::shuffle(&mut queue);
    }
    player.play(queue, 0);
}

// --- screens ------------------------------------------------------------------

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
    let rows = source::load_cover_ids(source.clone(), row_covers, ROW_COVER_SIZE, move |index, cover| {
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
    let albums = source::load_cover_ids(source, album_covers, ALBUM_ROW_COVER_SIZE, move |index, cover| {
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
        LibraryFilter::All => true,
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
