//! Talking to a Jellyfin server. No UI types in here.
//!
//! Sign-in by Quick Connect goes through the `jellyfin-client` crate. That
//! crate was written for a video player: it has no password sign-in, its item
//! type has no artist or album fields, and its image call has no size, so the
//! music calls below are plain requests with the session it hands back.

use std::collections::HashMap;
use std::time::Duration;

use jellyfin_client::{
    ClientIdentity, Error as ClientError, JellyfinClient, QuickConnectPoll, StoredSession,
    authorization_header,
};
use reqwest::StatusCode;
use serde::Deserialize;

use crate::account::Account;
use crate::model::{Detail, Hit, HitKind, Item, Kind, SEARCH_ALBUMS, SEARCH_ARTISTS, SEARCH_SONGS, Track};
use crate::navidrome::normalize_address;

const ALBUM_LIMIT: u32 = 100;
const ARTIST_LIMIT: u32 = 100;
const PLAYLIST_LIMIT: u32 = 50;
/// Jellyfin reports durations in ticks of 100 ns.
const TICKS_PER_SECOND: i64 = 10_000_000;

/// Formats the audio decoder can play as they are; the server converts the rest.
const CONTAINERS: &str = "mp3,flac,ogg,wav,m4a,aac";

fn identity() -> Result<ClientIdentity, String> {
    ClientIdentity::new("Wavelet", "Wavelet", "wavelet-device", env!("CARGO_PKG_VERSION"))
        .map_err(|error| error.to_string())
}

/// A signed-in Jellyfin session. Cheap to clone.
#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
    /// The `Authorization` header, token included.
    authorization: String,
    user_id: String,
    token: String,
}

impl Api {
    fn new(session: &StoredSession) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| error.to_string())?;

        Ok(Self {
            http,
            base: session.server_url.trim_end_matches('/').to_owned(),
            authorization: authorization_header(&identity()?, Some(&session.access_token)),
            user_id: session.user_id.clone(),
            token: session.access_token.clone(),
        })
    }

    /// What to remember to sign in again without the password.
    pub(crate) fn account(&self) -> Account {
        Account::Jellyfin {
            server: self.base.clone(),
            access_token: self.token.clone(),
            user_id: self.user_id.clone(),
        }
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> reqwest::RequestBuilder {
        self.http
            .get(format!("{}{path}", self.base))
            .header("Authorization", &self.authorization)
            .query(query)
    }

    async fn get_page(&self, path: &str, mut query: Vec<(&str, String)>) -> Result<Vec<Dto>, String> {
        query.push(("userId", self.user_id.clone()));
        let response = self.get(path, &query).send().await.map_err(transport)?;
        let response = check(response)?;
        let page: Page = response.json().await.map_err(|_| not_jellyfin())?;
        Ok(page.items)
    }
}

// --- sign-in --------------------------------------------------------------

/// Signs in with a user name and password, then loads the library.
pub async fn connect_password(
    server: &str,
    username: &str,
    password: &str,
) -> Result<(Api, Vec<Item>), String> {
    let server = server.trim();
    if server.is_empty() || username.trim().is_empty() {
        return Err("Enter the server address and your username.".into());
    }

    let base = normalize_address(server).trim_end_matches('/').to_owned();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| error.to_string())?;

    let response = http
        .post(format!("{base}/Users/AuthenticateByName"))
        .header("Authorization", authorization_header(&identity()?, None))
        .json(&serde_json::json!({ "Username": username.trim(), "Pw": password }))
        .send()
        .await
        .map_err(transport)?;

    if response.status() == StatusCode::UNAUTHORIZED {
        return Err("Wrong username or password.".into());
    }
    let result: AuthResult = check(response)?.json().await.map_err(|_| not_jellyfin())?;

    let session = StoredSession {
        server_url: base,
        access_token: result.access_token,
        user_id: result.user.id,
        user_name: result.user.name,
        server_id: result.server_id,
        device_id: "wavelet-device".into(),
    };
    let api = Api::new(&session)?;
    let items = library(&api).await?;
    Ok((api, items))
}

/// Signs in again with a remembered token, then loads the library.
pub async fn resume(server: &str, access_token: &str, user_id: &str) -> Result<(Api, Vec<Item>), String> {
    let api = Api::new(&StoredSession {
        server_url: server.to_owned(),
        access_token: access_token.to_owned(),
        user_id: user_id.to_owned(),
        user_name: String::new(),
        server_id: String::new(),
        device_id: "wavelet-device".into(),
    })?;
    let items = library(&api).await?;
    Ok((api, items))
}

/// A pending Quick Connect request.
pub struct QuickConnect {
    client: JellyfinClient,
    secret: String,
    /// The six digits to approve on another device.
    pub code: String,
    /// The address, as the server should be shown to the user.
    pub server: String,
}

/// Asks the server for a Quick Connect code.
pub async fn start_quick_connect(server: &str) -> Result<QuickConnect, String> {
    let server = server.trim();
    if server.is_empty() {
        return Err("Enter the server address.".into());
    }

    let client = JellyfinClient::with_memory_store(&normalize_address(server), identity()?)
        .map_err(|error| describe(&error))?;
    let challenge = client.initiate_quick_connect().await.map_err(|error| describe(&error))?;

    Ok(QuickConnect {
        client,
        secret: challenge.secret,
        code: challenge.code,
        server: server.to_owned(),
    })
}

impl QuickConnect {
    /// Checks once whether the code was approved. When it was, signs in and
    /// loads the library.
    pub async fn poll(&self) -> Result<Option<(Api, Vec<Item>)>, String> {
        match self.client.poll_quick_connect(&self.secret).await {
            Ok(QuickConnectPoll::Pending { .. }) => Ok(None),
            Ok(QuickConnectPoll::Authorized(session)) => {
                let api = Api::new(&session)?;
                let items = library(&api).await?;
                Ok(Some((api, items)))
            }
            Err(ClientError::UnknownSecret) => Err("The code expired. Get a new one.".into()),
            Err(error) => Err(describe(&error)),
        }
    }
}

// --- library --------------------------------------------------------------

/// Playlists first, then albums, then artists (the same order as Navidrome).
pub async fn library(api: &Api) -> Result<Vec<Item>, String> {
    let albums_query = vec![
        ("IncludeItemTypes", "MusicAlbum".to_owned()),
        ("Recursive", "true".to_owned()),
        ("SortBy", "SortName".to_owned()),
        ("SortOrder", "Ascending".to_owned()),
        ("Limit", ALBUM_LIMIT.to_string()),
    ];
    let playlists_query = vec![
        ("IncludeItemTypes", "Playlist".to_owned()),
        ("MediaTypes", "Audio".to_owned()),
        ("Recursive", "true".to_owned()),
        ("SortBy", "SortName".to_owned()),
        ("Limit", PLAYLIST_LIMIT.to_string()),
    ];
    let artists_query = vec![
        ("SortBy", "SortName".to_owned()),
        ("Limit", ARTIST_LIMIT.to_string()),
    ];

    let (albums, artists, playlists) = tokio::join!(
        api.get_page("/Items", albums_query),
        api.get_page("/Artists/AlbumArtists", artists_query),
        api.get_page("/Items", playlists_query),
    );

    // Albums are the core of the library. Artists and playlists are optional.
    let albums = albums?;
    let artists = artists.unwrap_or_default();
    let playlists = playlists.unwrap_or_default();

    let mut items = Vec::new();

    items.extend(playlists.iter().map(|playlist| Item {
        id: playlist.id.clone(),
        kind: Kind::Playlist,
        title: playlist.name.clone(),
        subtitle: "Playlist".into(),
        cover_id: playlist.own_cover(),
    }));

    items.extend(albums.iter().map(|album| Item {
        id: album.id.clone(),
        kind: Kind::Album,
        title: album.name.clone(),
        subtitle: match album.album_artist.as_deref() {
            Some(artist) if !artist.is_empty() => format!("Album • {artist}"),
            _ => "Album".into(),
        },
        cover_id: album.own_cover(),
    }));

    items.extend(artists.iter().map(|artist| Item {
        id: artist.id.clone(),
        kind: Kind::Artist,
        title: artist.name.clone(),
        subtitle: "Artist".into(),
        cover_id: artist.own_cover(),
    }));

    Ok(items)
}

/// Searches songs, albums and artists.
pub async fn search(api: &Api, query: &str) -> Result<Vec<Hit>, String> {
    let found = api
        .get_page(
            "/Items",
            vec![
                ("SearchTerm", query.to_owned()),
                ("IncludeItemTypes", "Audio,MusicAlbum,MusicArtist".to_owned()),
                ("Recursive", "true".to_owned()),
                ("Limit", (SEARCH_SONGS + SEARCH_ALBUMS + SEARCH_ARTISTS + 12).to_string()),
            ],
        )
        .await?;

    let of = |kind: &str, limit: u32| -> Vec<&Dto> {
        found.iter().filter(|item| item.kind.as_deref() == Some(kind)).take(limit as usize).collect()
    };

    let mut hits = Vec::new();

    hits.extend(of("Audio", SEARCH_SONGS).into_iter().map(|song| {
        let track = song.to_track();
        Hit {
            id: track.id.clone(),
            kind: HitKind::Song,
            title: track.title.clone(),
            subtitle: if track.artist.is_empty() { "Song".into() } else { format!("Song • {}", track.artist) },
            cover_id: track.cover_id.clone(),
            track: Some(track),
        }
    }));

    hits.extend(of("MusicAlbum", SEARCH_ALBUMS).into_iter().map(|album| Hit {
        id: album.id.clone(),
        kind: HitKind::Album,
        title: album.name.clone(),
        subtitle: match album.album_artist.as_deref() {
            Some(artist) if !artist.is_empty() => format!("Album • {artist}"),
            _ => "Album".into(),
        },
        cover_id: album.own_cover(),
        track: None,
    }));

    hits.extend(of("MusicArtist", SEARCH_ARTISTS).into_iter().map(|artist| Hit {
        id: artist.id.clone(),
        kind: HitKind::Artist,
        title: artist.name.clone(),
        subtitle: "Artist".into(),
        cover_id: artist.own_cover(),
        track: None,
    }));

    Ok(hits)
}

/// Loads the songs of an album or playlist, or the albums of an artist.
pub async fn load_detail(
    api: &Api,
    kind: Kind,
    id: &str,
    subtitle: &str,
) -> Result<Detail, String> {
    let mut detail = Detail {
        subtitle: subtitle.to_owned(),
        tracks: Vec::new(),
        albums: Vec::new(),
    };

    match kind {
        // Songs play straight from the library; they have no screen.
        Kind::Song => {}
        Kind::Album => {
            detail.tracks = album_songs(api, id).await?;
        }
        Kind::Playlist => {
            let songs = api.get_page(&format!("/Playlists/{id}/Items"), Vec::new()).await?;
            detail.tracks = songs.iter().map(Dto::to_track).collect();
            let count = detail.tracks.len();
            detail.subtitle =
                format!("Playlist • {count} {}", if count == 1 { "song" } else { "songs" });
        }
        Kind::Artist => {
            let albums = api
                .get_page(
                    "/Items",
                    vec![
                        ("IncludeItemTypes", "MusicAlbum".to_owned()),
                        ("Recursive", "true".to_owned()),
                        ("AlbumArtistIds", id.to_owned()),
                        ("SortBy", "ProductionYear,SortName".to_owned()),
                        ("SortOrder", "Descending".to_owned()),
                    ],
                )
                .await?;
            detail.albums = albums
                .iter()
                .map(|album| Item {
                    id: album.id.clone(),
                    kind: Kind::Album,
                    title: album.name.clone(),
                    subtitle: match album.production_year {
                        Some(year) => format!("Album • {year}"),
                        None => "Album".into(),
                    },
                    cover_id: album.own_cover(),
                })
                .collect();
        }
    }

    Ok(detail)
}

async fn album_songs(api: &Api, album_id: &str) -> Result<Vec<Track>, String> {
    let songs = api
        .get_page(
            "/Items",
            vec![
                ("ParentId", album_id.to_owned()),
                ("IncludeItemTypes", "Audio".to_owned()),
                ("SortBy", "ParentIndexNumber,IndexNumber,SortName".to_owned()),
            ],
        )
        .await?;
    Ok(songs.iter().map(Dto::to_track).collect())
}

/// Every song on the given albums, in album order.
pub async fn album_tracks(api: &Api, album_ids: &[String]) -> Vec<Track> {
    let mut tracks = Vec::new();
    for id in album_ids {
        if let Ok(songs) = album_songs(api, id).await {
            tracks.extend(songs);
        }
    }
    tracks
}

/// Cover art bytes at about `size` pixels wide, or `None` if there is none.
pub async fn cover(api: &Api, id: &str, size: i32) -> Option<Vec<u8>> {
    let response = api
        .get(
            &format!("/Items/{id}/Images/Primary"),
            &[("maxWidth", size.to_string()), ("maxHeight", size.to_string()), ("quality", "90".into())],
        )
        .send()
        .await
        .ok()?;
    let response = check(response).ok()?;
    response.bytes().await.ok().map(|bytes| bytes.to_vec())
}

/// Downloads a whole song into memory, ready to decode. The server sends the
/// file as it is when the player can decode it, and converts it to MP3 if not.
pub async fn fetch_audio(api: &Api, track: &Track) -> Result<Vec<u8>, String> {
    let response = api
        .get(
            &format!("/Audio/{}/universal", track.id),
            &[
                ("UserId", api.user_id.clone()),
                ("DeviceId", "wavelet-device".into()),
                ("Container", CONTAINERS.into()),
                ("TranscodingContainer", "mp3".into()),
                ("AudioCodec", "mp3".into()),
                ("MaxStreamingBitrate", "320000".into()),
            ],
        )
        .send()
        .await
        .map_err(transport)?;
    let bytes = check(response)?.bytes().await.map_err(transport)?;
    Ok(bytes.to_vec())
}

// --- wire types and errors ------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct Page {
    #[serde(default)]
    items: Vec<Dto>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Dto {
    id: String,
    name: String,
    album_artist: Option<String>,
    artists: Option<Vec<String>>,
    production_year: Option<i32>,
    image_tags: Option<HashMap<String, String>>,
    album_id: Option<String>,
    album_primary_image_tag: Option<String>,
    run_time_ticks: Option<i64>,
    container: Option<String>,
    /// "Audio", "MusicAlbum", "MusicArtist", ...
    #[serde(rename = "Type")]
    kind: Option<String>,
}

impl Dto {
    /// The item's own cover: its id, when it has a primary image.
    fn own_cover(&self) -> Option<String> {
        let has_image = self.image_tags.as_ref().is_some_and(|tags| tags.contains_key("Primary"));
        has_image.then(|| self.id.clone())
    }

    fn to_track(&self) -> Track {
        // Songs rarely have their own picture; use the album's.
        let cover_id = self
            .own_cover()
            .or_else(|| self.album_primary_image_tag.as_ref().and(self.album_id.clone()));

        let artist = self
            .artists
            .as_ref()
            .and_then(|artists| artists.first().cloned())
            .or_else(|| self.album_artist.clone())
            .unwrap_or_default();

        Track {
            id: self.id.clone(),
            title: self.name.clone(),
            artist,
            cover_id,
            seconds: (self.run_time_ticks.unwrap_or(0).max(0) / TICKS_PER_SECOND) as u32,
            suffix: self.container.clone(),
            stream: None,
            live: None,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct AuthResult {
    access_token: String,
    server_id: String,
    user: AuthUser,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct AuthUser {
    id: String,
    name: String,
}

fn check(response: reqwest::Response) -> Result<reqwest::Response, String> {
    let status = response.status();
    if status.is_success() {
        Ok(response)
    } else if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        Err("This user isn't allowed to do that.".into())
    } else {
        Err(format!("The server refused the request (HTTP {}).", status.as_u16()))
    }
}

fn transport(error: reqwest::Error) -> String {
    if error.is_connect() || error.is_timeout() || error.is_request() {
        "Couldn't reach the server. Check the address and your network.".into()
    } else {
        error.to_string()
    }
}

fn not_jellyfin() -> String {
    "That doesn't look like a Jellyfin server.".into()
}

/// A short message for the login screen.
fn describe(error: &ClientError) -> String {
    match error {
        ClientError::QuickConnectDisabled => "Quick Connect is turned off on this server.".into(),
        ClientError::InvalidBaseUrl(_) => "That server address doesn't look right.".into(),
        ClientError::Transport(_) => "Couldn't reach the server. Check the address and your network.".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Cursor, Read, Write},
        net::{TcpListener, TcpStream},
        sync::Arc,
        thread,
    };

    use super::*;

    /// A tiny in-process stand-in for a Jellyfin server. Password "secret"
    /// signs in; Quick Connect is approved on the second poll.
    fn mock_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([30, 30, 200, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = Arc::new(png.into_inner());
        let wav = Arc::new(crate::navidrome::tests::wav_tone(0.2));
        let polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (png, wav, polls) = (png.clone(), wav.clone(), polls.clone());
                thread::spawn(move || respond(stream, &png, &wav, &polls));
            }
        });

        format!("127.0.0.1:{}", address.port())
    }

    fn respond(mut stream: TcpStream, png: &[u8], wav: &[u8], polls: &std::sync::atomic::AtomicUsize) {
        let mut buffer = [0u8; 8192];
        let n = stream.read(&mut buffer).unwrap_or(0);
        let request = String::from_utf8_lossy(&buffer[..n]).to_string();
        let target = request.split_whitespace().nth(1).unwrap_or("").to_owned();
        let has_token = request.contains("Token=");

        let auth = r#"{"AccessToken":"tok","ServerId":"srv","User":{"Id":"u1","Name":"me"}}"#;
        let (status, content_type, body): (&str, &str, Vec<u8>) =
            if target.starts_with("/Users/AuthenticateByName") {
                if request.contains(r#""Pw":"secret""#) {
                    ("200 OK", "application/json", auth.as_bytes().to_vec())
                } else {
                    ("401 Unauthorized", "application/json", b"{}".to_vec())
                }
            } else if target.starts_with("/QuickConnect/Initiate") {
                ("200 OK", "application/json", br#"{"Secret":"sec","Code":"483291","Authenticated":false}"#.to_vec())
            } else if target.starts_with("/QuickConnect/Connect") {
                let ok = polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1;
                let body = format!(r#"{{"Secret":"sec","Code":"483291","Authenticated":{ok}}}"#);
                ("200 OK", "application/json", body.into_bytes())
            } else if target.starts_with("/Users/AuthenticateWithQuickConnect") {
                ("200 OK", "application/json", auth.as_bytes().to_vec())
            } else if !has_token {
                ("401 Unauthorized", "application/json", b"{}".to_vec())
            } else if target.starts_with("/Artists/AlbumArtists") {
                json(r#"{"Items":[{"Id":"r1","Name":"Alpha","ImageTags":{"Primary":"t"}},{"Id":"r2","Name":"Beta"}]}"#)
            } else if target.starts_with("/Playlists/p1/Items") {
                json(r#"{"Items":[{"Id":"s1","Name":"One","Artists":["Someone"],"RunTimeTicks":600000000,"Container":"flac"}]}"#)
            } else if target.contains("SearchTerm=sha") {
                json(
                    r#"{"Items":[
                        {"Id":"a1","Name":"Shallow Water","Type":"MusicAlbum","AlbumArtist":"Nova Ridge","ImageTags":{"Primary":"t"}},
                        {"Id":"s1","Name":"Sharks","Type":"Audio","Artists":["Imagine Dragons"],"RunTimeTicks":1910000000,"Container":"mp3"},
                        {"Id":"r1","Name":"Sharkey","Type":"MusicArtist"}
                    ]}"#,
                )
            } else if target.contains("IncludeItemTypes=Playlist") {
                json(r#"{"Items":[{"Id":"p1","Name":"Road trip","ImageTags":{"Primary":"t"}}]}"#)
            } else if target.contains("AlbumArtistIds=r1") {
                json(r#"{"Items":[{"Id":"a1","Name":"First","ProductionYear":2025,"ImageTags":{"Primary":"t"}},{"Id":"a2","Name":"Second"}]}"#)
            } else if target.contains("ParentId=a1") {
                json(
                    r#"{"Items":[
                        {"Id":"s1","Name":"One","Artists":["Someone"],"AlbumId":"a1","AlbumPrimaryImageTag":"t","RunTimeTicks":2280000000,"Container":"wav"},
                        {"Id":"s2","Name":"Two","AlbumArtist":"Someone","RunTimeTicks":37250000000,"Container":"opus"}
                    ]}"#,
                )
            } else if target.contains("IncludeItemTypes=MusicAlbum") {
                json(
                    r#"{"Items":[
                        {"Id":"a1","Name":"First","AlbumArtist":"Someone","ImageTags":{"Primary":"t"}},
                        {"Id":"a2","Name":"No Artist"}
                    ]}"#,
                )
            } else if target.starts_with("/Items/") && target.contains("/Images/Primary") {
                ("200 OK", "image/png", png.to_vec())
            } else if target.starts_with("/Audio/") {
                ("200 OK", "audio/wav", wav.to_vec())
            } else {
                ("404 Not Found", "text/plain", Vec::new())
            };

        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&body);

        fn json(body: &str) -> (&'static str, &'static str, Vec<u8>) {
            ("200 OK", "application/json", body.as_bytes().to_vec())
        }
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn password_sign_in_loads_playlists_then_albums_then_artists() {
        let server = mock_server();
        let (_api, items) = block_on(connect_password(&server, "me", "secret")).ok().unwrap();

        let summary: Vec<_> = items
            .iter()
            .map(|item| (item.kind, item.title.as_str(), item.subtitle.as_str(), item.cover_id.is_some()))
            .collect();

        assert_eq!(
            summary,
            vec![
                (Kind::Playlist, "Road trip", "Playlist", true),
                (Kind::Album, "First", "Album • Someone", true),
                (Kind::Album, "No Artist", "Album", false),
                (Kind::Artist, "Alpha", "Artist", true),
                (Kind::Artist, "Beta", "Artist", false),
            ]
        );
    }

    #[test]
    fn searches_and_orders_songs_albums_artists() {
        let server = mock_server();
        let hits = block_on(async {
            let (api, _) = connect_password(&server, "me", "secret").await.ok().unwrap();
            search(&api, "sha").await.unwrap()
        });

        let summary: Vec<_> = hits.iter().map(|h| (h.kind, h.title.as_str(), h.subtitle.as_str())).collect();
        assert_eq!(
            summary,
            vec![
                (HitKind::Song, "Sharks", "Song • Imagine Dragons"),
                (HitKind::Album, "Shallow Water", "Album • Nova Ridge"),
                (HitKind::Artist, "Sharkey", "Artist"),
            ]
        );
    }

    #[test]
    fn wrong_password_is_reported() {
        let server = mock_server();
        let error = block_on(connect_password(&server, "me", "nope")).err().unwrap();
        assert_eq!(error, "Wrong username or password.");
    }

    #[test]
    fn unreachable_server_and_empty_input() {
        let error = block_on(connect_password("127.0.0.1:1", "me", "x")).err().unwrap();
        assert!(error.starts_with("Couldn't reach the server"), "{error}");
        let error = block_on(connect_password("", "", "")).err().unwrap();
        assert!(error.starts_with("Enter the server address"));
    }

    #[test]
    fn quick_connect_gives_a_code_then_signs_in() {
        let server = mock_server();
        let items = block_on(async {
            let pending = start_quick_connect(&server).await.unwrap();
            assert_eq!(pending.code, "483291");
            assert!(pending.poll().await.unwrap().is_none(), "first poll is still pending");
            pending.poll().await.unwrap().expect("second poll is approved").1
        });
        assert_eq!(items.len(), 5);
    }

    #[test]
    fn loads_an_albums_songs_with_artist_and_album_cover() {
        let server = mock_server();
        let detail = block_on(async {
            let (api, _) = connect_password(&server, "me", "secret").await.ok().unwrap();
            load_detail(&api, Kind::Album, "a1", "Album • Someone").await.unwrap()
        });

        let rows: Vec<_> = detail
            .tracks
            .iter()
            .map(|t| (t.title.as_str(), t.artist.as_str(), t.seconds, t.cover_id.as_deref()))
            .collect();
        assert_eq!(rows, vec![("One", "Someone", 228, Some("a1")), ("Two", "Someone", 3725, None)]);
    }

    #[test]
    fn loads_playlists_and_artists() {
        let server = mock_server();
        block_on(async {
            let (api, _) = connect_password(&server, "me", "secret").await.ok().unwrap();

            let playlist = load_detail(&api, Kind::Playlist, "p1", "Playlist").await.unwrap();
            assert_eq!(playlist.subtitle, "Playlist • 1 song");
            assert_eq!(playlist.tracks[0].suffix.as_deref(), Some("flac"));

            let artist = load_detail(&api, Kind::Artist, "r1", "Artist").await.unwrap();
            let albums: Vec<_> = artist.albums.iter().map(|a| (a.title.as_str(), a.subtitle.as_str())).collect();
            assert_eq!(albums, vec![("First", "Album • 2025"), ("Second", "Album")]);
        });
    }

    #[test]
    fn downloads_covers_and_audio() {
        let server = mock_server();
        block_on(async {
            let (api, _) = connect_password(&server, "me", "secret").await.ok().unwrap();

            let cover = cover(&api, "a1", 200).await.expect("cover");
            assert_eq!(&cover[1..4], b"PNG");

            let track = Track {
                id: "s1".into(),
                title: "One".into(),
                artist: "".into(),
                cover_id: None,
                seconds: 1,
                suffix: Some("wav".into()),
                stream: None,
                live: None,
            };
            let audio = fetch_audio(&api, &track).await.unwrap();
            assert_eq!(&audio[..4], b"RIFF");
        });
    }
}
