//! Plain data shared by the music services and the UI glue. No UI types.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Album,
    Artist,
    Playlist,
    /// A single song in the library (YouTube Music).
    Song,
}

/// One entry in the library: an album, an artist or a playlist.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    /// e.g. "Album • Maroon 5", "Playlist", "Artist".
    pub subtitle: String,
    pub cover_id: Option<String>,
}

/// A song, as needed to list it and to play it.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub cover_id: Option<String>,
    pub seconds: u32,
    /// File extension on the server ("flac", "mp3", ...), if it said.
    pub suffix: Option<String>,
    /// A live stream (internet radio). Streamed as it arrives instead of being
    /// downloaded first, and `cover_id` may then be a picture URL.
    pub stream: Option<String>,
    /// Set for live stations: what the player and Now Playing show about them.
    pub live: Option<Live>,
}

/// The extra details of a live station.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    /// "Jazz"
    pub genre: String,
    /// "AAC • 128 kbps"
    pub format: String,
    /// Shown on the placeholder logo.
    pub initials: String,
    /// Colour of the placeholder logo (0..7).
    pub hue: i32,
}

/// What an album, playlist or artist screen shows.
#[derive(Clone, Debug)]
pub struct Detail {
    pub subtitle: String,
    /// Albums and playlists.
    pub tracks: Vec<Track>,
    /// Artists: their albums.
    pub albums: Vec<Item>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitKind {
    Song,
    Album,
    Artist,
}

/// One search result.
#[derive(Clone, Debug)]
pub struct Hit {
    pub id: String,
    pub kind: HitKind,
    pub title: String,
    /// "Song • Imagine Dragons", "Album • Nova Ridge", "Artist".
    pub subtitle: String,
    pub cover_id: Option<String>,
    /// Songs carry what is needed to play them.
    pub track: Option<Track>,
}

/// How many of each kind a search asks for.
pub const SEARCH_SONGS: u32 = 6;
pub const SEARCH_ALBUMS: u32 = 4;
pub const SEARCH_ARTISTS: u32 = 3;

/// A decoded cover, ready to be turned into a Slint image on the UI thread.
#[derive(Clone)]
pub struct Cover {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Formats seconds as "3:48" (or "1:02:03").
pub fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

