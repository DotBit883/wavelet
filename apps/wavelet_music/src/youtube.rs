//! Talking to YouTube Music. No UI types in here.
//!
//! Anonymous: there are no accounts. Browsing and search come from
//! `ytmapi-rs`, and the audio is found and downloaded by `yt-dlp` (through the
//! `yt-dlp` crate). Without an account there is no personal library, so the
//! library tabs show what public searches return.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde_json::Value;
use tracing::warn;
use yt_dlp::{Downloader, client::deps::Libraries};
use ytmapi_rs::{
    YtMusic,
    auth::noauth::NoAuthToken,
    common::{AlbumID, ArtistChannelID, PlaylistID, Thumbnail, YoutubeID},
    query::playlist::GetPlaylistTracksQuery,
};

use crate::model::{Detail, Hit, HitKind, Item, Kind, SEARCH_ALBUMS, SEARCH_ARTISTS, SEARCH_SONGS, Track};

/// What fills the Playlists tab: a few of the best matches for each.
const PLAYLIST_TOPICS: [&str; 5] = ["road trip", "focus", "late night drive", "workout", "chill"];
const PLAYLISTS_PER_TOPIC: usize = 4;
/// The Songs tab is the first of YouTube Music's own playlists found for this,
/// and the Artists tab is who performs on it.
const HITS_QUERY: &str = "today's hits";
const ALBUMS_QUERY: &str = "new albums";
const ARTISTS: usize = 16;

/// An anonymous session. Cheap to clone.
#[derive(Clone)]
pub struct Api {
    yt: Arc<YtMusic<NoAuthToken>>,
    /// The Songs tab, so tapping one can queue the rest.
    songs: Arc<Vec<Track>>,
}

impl Api {
    pub fn songs(&self) -> Arc<Vec<Track>> {
        self.songs.clone()
    }
}

/// Connects and fills the library tabs.
pub async fn connect() -> Result<(Api, Vec<Item>), String> {
    let yt = Arc::new(YtMusic::new_unauthenticated().await.map_err(|error| describe(&error))?);

    // All the playlist searches at once.
    let searches: Vec<_> = PLAYLIST_TOPICS
        .iter()
        .map(|&topic| {
            let yt = yt.clone();
            tokio::spawn(async move { yt.search_featured_playlists(topic).await })
        })
        .collect();
    let (hits, albums) = tokio::join!(yt.search_featured_playlists(HITS_QUERY), yt.search_albums(ALBUMS_QUERY));
    // The one request that must work: it shows YouTube is reachable.
    let hits = hits.map_err(|error| describe(&error))?;
    let songs = match hits.first() {
        Some(playlist) => read_playlist(&yt, playlist.playlist_id.get_raw()).await?,
        None => Vec::new(),
    };
    let artists = find_artists(&yt, &songs).await;

    let mut items: Vec<Item> = Vec::new();
    for search in searches {
        let Ok(Ok(playlists)) = search.await else { continue };
        for playlist in playlists.into_iter().take(PLAYLISTS_PER_TOPIC) {
            let id = playlist.playlist_id.get_raw().to_owned();
            if items.iter().any(|item| item.id == id) {
                continue;
            }
            items.push(Item {
                id,
                kind: Kind::Playlist,
                title: playlist.title,
                subtitle: song_count(&playlist.songs),
                cover_id: picture(&playlist.thumbnails),
            });
        }
    }

    let optional = |what: &str, error: ytmapi_rs::Error| warn!("couldn't load {what}: {error}");
    items.extend(songs.iter().map(|track| Item {
        id: track.id.clone(),
        kind: Kind::Song,
        title: track.title.clone(),
        subtitle: track.artist.clone(),
        cover_id: track.cover_id.clone(),
    }));

    items.extend(albums.map_err(|e| optional("albums", e)).unwrap_or_default().into_iter().map(|album| Item {
        id: album.album_id.get_raw().to_owned(),
        kind: Kind::Album,
        subtitle: album.artist,
        title: album.title,
        cover_id: picture(&album.thumbnails),
    }));
    items.extend(artists);

    Ok((Api { yt, songs: Arc::new(songs) }, items))
}

/// The artist pages of the first performers of `songs`, where the search finds
/// one of exactly that name.
async fn find_artists(yt: &Arc<YtMusic<NoAuthToken>>, songs: &[Track]) -> Vec<Item> {
    let mut names: Vec<String> = Vec::new();
    for song in songs {
        let name = first_performer(&song.artist);
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }

    let searches: Vec<_> = names
        .into_iter()
        .take(ARTISTS)
        .map(|name| {
            let yt = yt.clone();
            tokio::spawn(async move {
                let found = yt.search_artists(name.as_str()).await.ok()?;
                found.into_iter().find(|artist| artist.artist.eq_ignore_ascii_case(&name))
            })
        })
        .collect();

    let mut artists = Vec::new();
    for search in searches {
        if let Ok(Some(artist)) = search.await {
            artists.push(Item {
                id: artist.browse_id.get_raw().to_owned(),
                kind: Kind::Artist,
                cover_id: picture(&artist.thumbnails),
                title: artist.artist,
                subtitle: "Artist".into(),
            });
        }
    }
    artists
}

/// "A, B & C" -> "A".
fn first_performer(artists: &str) -> &str {
    artists.split([',', '&', '•']).next().unwrap_or("").trim()
}

/// A playlist's songs. Read here rather than by the library's parser, which
/// rejects the whole playlist when one song's artist has no page of their own.
async fn read_playlist(yt: &YtMusic<NoAuthToken>, id: &str) -> Result<Vec<Track>, String> {
    let query = GetPlaylistTracksQuery::new(PlaylistID::from_raw(id.to_owned()));
    let response = yt.raw_json_query(query).await.map_err(|error| describe(&error))?;
    let response = serde_json::from_str(&response).map_err(|_| "YouTube sent something unexpected.")?;
    Ok(playlist_tracks(&response))
}

pub async fn load_detail(api: &Api, kind: Kind, id: &str, subtitle: &str) -> Result<Detail, String> {
    let mut detail = Detail { subtitle: subtitle.to_owned(), tracks: Vec::new(), albums: Vec::new() };

    match kind {
        Kind::Playlist => {
            detail.tracks = read_playlist(&api.yt, id).await?;
            let count = detail.tracks.len();
            detail.subtitle = format!("Playlist • {count} {}", if count == 1 { "song" } else { "songs" });
        }
        Kind::Album => {
            let album = api.yt.get_album(AlbumID::from_raw(id.to_owned())).await.map_err(|error| describe(&error))?;
            let artist = names(album.artists.iter().map(|a| a.name.as_str()));
            let cover = picture(&album.thumbnails);
            detail.tracks = album
                .tracks
                .iter()
                .map(|song| track(song.video_id.get_raw(), &song.title, &artist, cover.clone(), &song.duration))
                .collect();
        }
        Kind::Artist => {
            let artist = api
                .yt
                .get_artist(ArtistChannelID::from_raw(id.to_owned()))
                .await
                .map_err(|error| describe(&error))?;
            let releases = artist.top_releases.albums.into_iter().chain(artist.top_releases.singles);
            detail.albums = releases
                .flat_map(|group| group.results)
                .map(|album| Item {
                    id: album.album_id.get_raw().to_owned(),
                    kind: Kind::Album,
                    subtitle: album.year,
                    title: album.title,
                    cover_id: picture(&album.thumbnails),
                })
                .collect();
        }
        Kind::Song => {}
    }

    Ok(detail)
}

pub async fn album_tracks(api: &Api, album_ids: &[String]) -> Vec<Track> {
    let mut tracks = Vec::new();
    for id in album_ids {
        if let Ok(album) = load_detail(api, Kind::Album, id, "").await {
            tracks.extend(album.tracks);
        }
    }
    tracks
}

pub async fn search(api: &Api, query: &str) -> Result<Vec<Hit>, String> {
    let (songs, albums, artists) = tokio::join!(
        api.yt.search_songs(query),
        api.yt.search_albums(query),
        api.yt.search_artists(query),
    );
    let mut hits: Vec<Hit> = songs
        .map_err(|error| describe(&error))?
        .into_iter()
        .take(SEARCH_SONGS as usize)
        .map(|song| {
            let cover = picture(&song.thumbnails);
            let track = track(song.video_id.get_raw(), &song.title, &song.artist, cover.clone(), &song.duration);
            Hit {
                id: track.id.clone(),
                kind: HitKind::Song,
                title: song.title,
                subtitle: format!("Song • {}", song.artist),
                cover_id: cover,
                track: Some(track),
            }
        })
        .collect();

    hits.extend(albums.unwrap_or_default().into_iter().take(SEARCH_ALBUMS as usize).map(|album| Hit {
        id: album.album_id.get_raw().to_owned(),
        kind: HitKind::Album,
        subtitle: format!("Album • {}", album.artist),
        title: album.title,
        cover_id: picture(&album.thumbnails),
        track: None,
    }));
    hits.extend(artists.unwrap_or_default().into_iter().take(SEARCH_ARTISTS as usize).map(|artist| Hit {
        id: artist.browse_id.get_raw().to_owned(),
        kind: HitKind::Artist,
        title: artist.artist,
        subtitle: "Artist".into(),
        cover_id: picture(&artist.thumbnails),
        track: None,
    }));
    Ok(hits)
}

// --- audio ----------------------------------------------------------------

/// A program on the `PATH`.
fn program(name: &str) -> Result<PathBuf, String> {
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|folder| folder.join(name)).find(|file| file.is_file()))
        .ok_or_else(|| format!("{name} isn't installed."))
}

/// Downloads a song's audio. YouTube now and then refuses a download, so a
/// failure is tried once more with a fresh address.
pub async fn fetch_audio(video_id: &str) -> Result<Vec<u8>, String> {
    match download(video_id).await {
        Ok(audio) => Ok(audio),
        Err(error) => {
            // (Without the address, which carries this device's IP.)
            warn!("youtube: {}; trying again", error.split("http").next().unwrap_or_default().trim());
            download(video_id).await.map_err(|_| "The song couldn't be downloaded.".to_owned())
        }
    }
}

/// Only AAC is taken: the player can't decode the Opus that YouTube also offers.
async fn download(video_id: &str) -> Result<Vec<u8>, String> {
    // Ids come from the server; this one goes into a web address.
    if video_id.is_empty() || !video_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("That isn't a video id.".into());
    }
    let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
    let libraries = Libraries::new(program("yt-dlp")?, program("ffmpeg")?);
    let downloader = Downloader::builder(libraries, folder.path())
        .with_timeout(Duration::from_secs(90))
        .build()
        .await
        .map_err(|error| error.to_string())?;

    let video = downloader
        .fetch_video_infos(format!("https://www.youtube.com/watch?v={video_id}"))
        .await
        .map_err(|error| format!("yt-dlp couldn't read the song: {error}"))?;

    let format = video
        .formats
        .iter()
        .filter(|format| format.is_audio() && format.download_info.url.is_some())
        .filter(|format| format.codec_info.audio_codec.as_deref().is_some_and(|codec| codec.starts_with("mp4a")))
        .max_by(|a, b| {
            let rate = |f: &yt_dlp::model::format::Format| f.rates_info.audio_rate.map_or(0.0, |r| r.into_inner());
            rate(a).total_cmp(&rate(b))
        })
        .ok_or("There's no audio the player can use.")?;

    let file: &Path = &folder.path().join("song.m4a");
    downloader
        .download_format_to_path(format, file)
        .await
        .map_err(|error| format!("The download failed: {error}"))?;
    tokio::fs::read(file).await.map_err(|error| error.to_string())
}

// --- small things -----------------------------------------------------------

/// Every playable song row in a playlist page.
fn playlist_tracks(response: &Value) -> Vec<Track> {
    let mut rows = Vec::new();
    find_rows(response, &mut rows);
    rows.into_iter().filter_map(row_track).collect()
}

/// The rows of the playlist's own shelf (not of any "related" ones).
fn find_rows<'a>(value: &'a Value, rows: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => match map.get("musicPlaylistShelfRenderer") {
            Some(shelf) => rows.extend(
                shelf["contents"].as_array().into_iter().flatten().map(|row| &row["musicResponsiveListItemRenderer"]),
            ),
            None => map.values().for_each(|value| find_rows(value, rows)),
        },
        Value::Array(values) => values.iter().for_each(|value| find_rows(value, rows)),
        _ => {}
    }
}

fn row_track(row: &Value) -> Option<Track> {
    // Songs that are gone or blocked are shown greyed out.
    if row["musicItemRendererDisplayPolicy"].as_str().is_some_and(|policy| policy.ends_with("GREY_OUT")) {
        return None;
    }
    let id = row["playlistItemData"]["videoId"].as_str()?;
    let text = |column: &Value| -> String {
        column["text"]["runs"].as_array().into_iter().flatten().filter_map(|run| run["text"].as_str()).collect()
    };
    let column = |index: usize| text(&row["flexColumns"][index]["musicResponsiveListItemFlexColumnRenderer"]);
    let duration = text(&row["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]);
    let thumbnails: Vec<Thumbnail> = row["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| serde_json::from_value(t.clone()).ok())
        .collect();
    let title = column(0);
    (!title.is_empty()).then(|| track(id, &title, &column(1), picture(&thumbnails), &duration))
}

fn track(id: &str, title: &str, artist: &str, cover: Option<String>, duration: &str) -> Track {
    Track {
        id: id.to_owned(),
        title: title.to_owned(),
        artist: artist.to_owned(),
        cover_id: cover,
        seconds: seconds(duration),
        suffix: Some("m4a".into()),
        stream: None,
        live: None,
    }
}

/// "1:02:03" -> 3723.
fn seconds(duration: &str) -> u32 {
    duration.split(':').try_fold(0u32, |total, part| Some(total * 60 + part.trim().parse::<u32>().ok()?)).unwrap_or(0)
}

fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.collect::<Vec<_>>().join(", ")
}

/// "42" -> "42 songs".
fn song_count(tracks: &str) -> String {
    if !tracks.is_empty() && tracks.chars().all(|c| c.is_ascii_digit() || c == ',') {
        format!("{tracks} {}", if tracks == "1" { "song" } else { "songs" })
    } else {
        tracks.to_owned()
    }
}

/// The smallest picture that is still sharp at 256px, else the largest.
fn picture(thumbnails: &[Thumbnail]) -> Option<String> {
    thumbnails
        .iter()
        .filter(|t| t.width >= 256)
        .min_by_key(|t| t.width)
        .or_else(|| thumbnails.iter().max_by_key(|t| t.width))
        .map(|t| if t.url.starts_with("//") { format!("https:{}", t.url) } else { t.url.clone() })
}

fn describe(error: &ytmapi_rs::Error) -> String {
    warn!("youtube: {error}");
    "Couldn't load from YouTube Music. Check your network.".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_playlist_rows_without_artist_links() {
        let column = |text: &str| serde_json::json!({"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": text}]}}});
        let row = |id: &str, policy: &str| serde_json::json!({"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": id},
            "musicItemRendererDisplayPolicy": policy,
            "flexColumns": [column("Song"), column("Nobody")],
            "fixedColumns": [{"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "2:05"}]}}}],
        }});
        let page = serde_json::json!({"contents": [{"musicPlaylistShelfRenderer": {"contents": [
            row("a", ""), row("b", "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT"), {"continuationItemRenderer": {}}
        ]}}]});
        let tracks = playlist_tracks(&page);
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].artist.as_str(), tracks[0].seconds), ("Nobody", 125));
    }

    #[test]
    fn reads_durations_and_counts() {
        assert_eq!((first_performer("A, B & C"), first_performer("Solo")), ("A", "Solo"));
        assert_eq!((seconds("3:48"), seconds("1:02:03"), seconds("?")), (228, 3723, 0));
        assert_eq!((song_count("42"), song_count("1"), song_count("5 songs")), ("42 songs".into(), "1 song".into(), "5 songs".into()));
    }

    /// Everything the screens load, against the real service:
    /// `cargo test -p wavelet_music -- --ignored real_youtube`
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn real_youtube_browses_anonymously() {
        let (api, items) = connect().await.unwrap();
        for kind in [Kind::Playlist, Kind::Song, Kind::Album, Kind::Artist] {
            let of_kind: Vec<_> = items.iter().filter(|item| item.kind == kind).collect();
            println!("{kind:?}: {} items, first {:?}", of_kind.len(), of_kind.first());
            assert!(!of_kind.is_empty(), "{kind:?}");
            if kind == Kind::Song {
                continue;
            }
            let mut failed = Vec::new();
            for item in &of_kind {
                match load_detail(&api, kind, &item.id, "").await {
                    Ok(detail) if !detail.tracks.is_empty() || !detail.albums.is_empty() => {}
                    _ => failed.push(item.title.as_str()),
                }
            }
            println!("  could not open {}: {failed:?}", failed.len());
            assert!(failed.len() * 4 < of_kind.len(), "{kind:?}");
        }
        assert!(!search(&api, "daft punk").await.unwrap().is_empty());
    }

    /// Real search and a real download, without an account:
    /// `cargo test -p wavelet_music -- --ignored real_youtube`
    #[tokio::test]
    #[ignore = "needs the internet, yt-dlp and ffmpeg"]
    async fn real_youtube_search_and_download() {
        let yt = YtMusic::new_unauthenticated().await.unwrap();
        let songs = yt.search_songs("Kevin MacLeod Sneaky Snitch").await.unwrap();
        let song = &songs[0];
        assert!(seconds(&song.duration) > 0, "{song:?}");

        let audio = fetch_audio(song.video_id.get_raw()).await.unwrap();
        assert!(audio.len() > 100_000);
        let length = audio.len() as u64;
        let mut decoder = rodio::Decoder::builder()
            .with_data(std::io::Cursor::new(audio))
            .with_byte_len(length)
            .build()
            .unwrap();
        use rodio::Source as _;
        decoder.try_seek(Duration::from_secs(60)).expect("seek forward");
        assert!(decoder.by_ref().take(50_000).count() == 50_000);
        decoder.try_seek(Duration::from_secs(10)).expect("seek back");
        assert!(decoder.take(100_000).count() == 100_000, "it decodes");
    }
}
