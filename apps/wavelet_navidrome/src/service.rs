//! Talking to the Navidrome server. No UI types in here.

use std::sync::Arc;

use opensubsonic::{
    AlbumListType, Auth, Client, Error, SubsonicErrorCode, api::lists::AlbumListOptions,
    data::AlbumId3,
};
use tokio::sync::Semaphore;

// Each cover is kept in memory as RGBA, so these limits (and COVER_SIZE) keep
// the library small enough for a modest device.
const ALBUM_LIMIT: i32 = 100;
const ARTIST_LIMIT: usize = 100;
const PLAYLIST_LIMIT: usize = 50;
/// Cover art size to request, in pixels (cards show them at 158px).
const COVER_SIZE: i32 = 200;
/// How many covers to download at once.
const COVER_DOWNLOADS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Album,
    Artist,
    Playlist,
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

/// A decoded cover, ready to be turned into a Slint image on the UI thread.
pub struct Cover {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Connects, checks the credentials, and fetches the library: playlists first,
/// then albums, then artists.
pub async fn connect(
    server: &str,
    username: &str,
    password: &str,
) -> Result<(Client, Vec<Item>), String> {
    let server = server.trim();
    if server.is_empty() || username.trim().is_empty() {
        return Err("Enter the server address and your username.".into());
    }

    let client = Client::new(&normalize_address(server), Auth::token(username.trim(), password))
        .map_err(|error| describe(&error))?
        .with_client_name("wavelet");

    client.ping().await.map_err(|error| describe(&error))?;

    let album_options = AlbumListOptions::new().size(ALBUM_LIMIT);
    let (albums, artists, playlists) = tokio::join!(
        client.get_album_list2(AlbumListType::AlphabeticalByName, &album_options),
        client.get_artists(None),
        client.get_playlists(None),
    );

    // Albums are the core of the library, so failing to load them is an error.
    // Artists and playlists are optional (a user may not be allowed to see them).
    let albums = albums.map_err(|error| describe(&error))?;
    let artists = artists.map(|artists| artists.index).unwrap_or_default();
    let playlists = playlists.unwrap_or_default();

    let mut items = Vec::new();

    items.extend(playlists.into_iter().take(PLAYLIST_LIMIT).map(|playlist| Item {
        id: playlist.id,
        kind: Kind::Playlist,
        title: playlist.name,
        subtitle: "Playlist".into(),
        cover_id: playlist.cover_art,
    }));

    items.extend(albums.into_iter().map(|album| Item {
        subtitle: album_subtitle(&album),
        id: album.id,
        kind: Kind::Album,
        title: album.name,
        cover_id: album.cover_art,
    }));

    items.extend(
        artists
            .into_iter()
            .flat_map(|index| index.artist)
            .take(ARTIST_LIMIT)
            .map(|artist| Item {
                id: artist.id,
                kind: Kind::Artist,
                title: artist.name,
                subtitle: "Artist".into(),
                cover_id: artist.cover_art,
            }),
    );

    Ok((client, items))
}

/// "Album • Maroon 5", "Single • Drake", or just "Album" without an artist.
fn album_subtitle(album: &AlbumId3) -> String {
    let release = album
        .release_types
        .as_ref()
        .and_then(|types| types.first())
        .map(|release| release_label(release))
        .unwrap_or_else(|| "Album".to_owned());

    match album.artist.as_deref() {
        Some(artist) if !artist.is_empty() => format!("{release} • {artist}"),
        _ => release,
    }
}

/// "single" -> "Single", "ep" -> "EP".
fn release_label(release: &str) -> String {
    if release.eq_ignore_ascii_case("ep") {
        return "EP".to_owned();
    }

    let mut chars = release.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Album".to_owned(),
    }
}

/// Downloads and decodes covers a few at a time, calling `on_cover(index, cover)`
/// for each one as it finishes. `index` is the item's position in `items`.
pub async fn load_covers(
    client: Client,
    items: &[Item],
    on_cover: impl Fn(usize, Cover) + Send + Sync + 'static,
) {
    let limit = Arc::new(Semaphore::new(COVER_DOWNLOADS));
    let on_cover = Arc::new(on_cover);
    let mut tasks = Vec::new();

    for (index, item) in items.iter().enumerate() {
        let Some(cover_id) = item.cover_id.clone() else { continue };
        let (client, limit, on_cover) = (client.clone(), limit.clone(), on_cover.clone());

        tasks.push(tokio::spawn(async move {
            let Ok(_permit) = limit.acquire_owned().await else { return };
            let Ok(bytes) = client.get_cover_art(&cover_id, Some(COVER_SIZE)).await else { return };

            // Decoding is CPU work, so keep it off the async threads.
            let decoded = tokio::task::spawn_blocking(move || decode(&bytes)).await;
            if let Ok(Some(cover)) = decoded {
                on_cover(index, cover);
            }
        }));
    }

    for task in tasks {
        let _ = task.await;
    }
}

fn decode(bytes: &[u8]) -> Option<Cover> {
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();

    Some(Cover {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

/// "music.local:4533" -> "http://music.local:4533". Addresses that already
/// have a scheme are left alone.
fn normalize_address(address: &str) -> String {
    if address.contains("://") {
        address.to_owned()
    } else {
        format!("http://{address}")
    }
}

/// A short message for the login screen.
fn describe(error: &Error) -> String {
    match error {
        Error::Api(api) => match api.error_code() {
            Some(SubsonicErrorCode::WrongCredentials) => "Wrong username or password.".into(),
            Some(SubsonicErrorCode::NotAuthorized) => "This user isn't allowed to do that.".into(),
            _ => format!("The server refused the request: {api}"),
        },
        Error::Http(_) => "Couldn't reach the server. Check the address and your network.".into(),
        Error::Url(_) => "That server address doesn't look right.".into(),
        Error::Parse(_) => "That doesn't look like a Navidrome server.".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Cursor, Read, Write},
        net::{TcpListener, TcpStream},
        sync::{Arc, Mutex},
        thread,
    };

    use super::*;

    /// A tiny in-process stand-in for a Subsonic server.
    /// `username=wrong` is rejected with error 40; everything else is accepted.
    fn mock_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 30, 30, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = Arc::new(png.into_inner());

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let png = png.clone();
                thread::spawn(move || respond(stream, &png));
            }
        });

        format!("127.0.0.1:{}", address.port())
    }

    fn respond(mut stream: TcpStream, png: &[u8]) {
        let mut request = [0u8; 4096];
        let n = stream.read(&mut request).unwrap_or(0);
        let request = String::from_utf8_lossy(&request[..n]);
        let target = request.split_whitespace().nth(1).unwrap_or("");

        let json = |body: &str| {
            (
                "application/json",
                format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1",{body}}}}}"#)
                    .into_bytes(),
            )
        };

        let (content_type, body) = if target.contains("u=wrong") {
            (
                "application/json",
                br#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":40,"message":"Wrong username or password"}}}"#.to_vec(),
            )
        } else if target.starts_with("/rest/getCoverArt") {
            ("image/png", png.to_vec())
        } else if target.starts_with("/rest/getAlbumList2") {
            json(
                r#""albumList2":{"album":[
                    {"id":"a1","name":"First","artist":"Someone","coverArt":"c1"},
                    {"id":"a2","name":"Second","coverArt":"c2","releaseTypes":["single"]},
                    {"id":"a3","name":"No Cover","artist":"Nobody","releaseTypes":["ep"]}
                ]}"#,
            )
        } else if target.starts_with("/rest/getArtists") {
            json(
                r#""artists":{"index":[
                    {"name":"A","artist":[{"id":"r1","name":"Alpha","coverArt":"c3"}]},
                    {"name":"B","artist":[{"id":"r2","name":"Beta"}]}
                ]}"#,
            )
        } else if target.starts_with("/rest/getPlaylists") {
            json(r#""playlists":{"playlist":[{"id":"p1","name":"Road trip","coverArt":"c4"}]}"#)
        } else {
            json(r#""openSubsonic":true"#) // ping
        };

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&body);
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn loads_playlists_then_albums_then_artists() {
        let server = mock_server();
        let (_client, items) = block_on(connect(&server, "me", "secret")).ok().unwrap();

        let summary: Vec<_> = items
            .iter()
            .map(|item| (item.kind, item.title.as_str(), item.subtitle.as_str()))
            .collect();

        assert_eq!(
            summary,
            vec![
                (Kind::Playlist, "Road trip", "Playlist"),
                (Kind::Album, "First", "Album • Someone"),
                (Kind::Album, "Second", "Single"), // no artist
                (Kind::Album, "No Cover", "EP • Nobody"),
                (Kind::Artist, "Alpha", "Artist"),
                (Kind::Artist, "Beta", "Artist"),
            ]
        );
        assert_eq!(items[3].cover_id, None);
    }

    #[test]
    fn downloads_and_decodes_covers() {
        let server = mock_server();
        let covers = Arc::new(Mutex::new(Vec::new()));

        block_on(async {
            let (client, items) = connect(&server, "me", "secret").await.ok().unwrap();
            let sink = covers.clone();
            load_covers(client, &items, move |index, cover| {
                sink.lock().unwrap().push((index, cover.width, cover.height, cover.rgba.len()));
            })
            .await;
        });

        let mut covers = covers.lock().unwrap().clone();
        covers.sort();
        // Items 0 (playlist), 1, 2 (albums) and 4 (Alpha) have covers; 3 and 5 don't.
        let size = (8, 8, 8 * 8 * 4);
        assert_eq!(
            covers,
            vec![(0, size.0, size.1, size.2), (1, size.0, size.1, size.2),
                 (2, size.0, size.1, size.2), (4, size.0, size.1, size.2)]
        );
    }

    #[test]
    fn rejects_wrong_credentials() {
        let server = mock_server();
        let error = block_on(connect(&server, "wrong", "nope")).err().unwrap();
        assert_eq!(error, "Wrong username or password.");
    }

    #[test]
    fn reports_unreachable_server() {
        let error = block_on(connect("127.0.0.1:1", "me", "secret")).err().unwrap();
        assert!(error.starts_with("Couldn't reach the server"), "{error}");
    }

    #[test]
    fn rejects_empty_input() {
        let error = block_on(connect("", "", "")).err().unwrap();
        assert!(error.starts_with("Enter the server address"));
    }

    #[test]
    fn adds_a_scheme_only_when_missing() {
        assert_eq!(normalize_address("music.local:4533"), "http://music.local:4533");
        assert_eq!(normalize_address("https://music.example.com"), "https://music.example.com");
    }

    #[test]
    fn labels_release_types() {
        assert_eq!(release_label("single"), "Single");
        assert_eq!(release_label("ep"), "EP");
        assert_eq!(release_label("album"), "Album");
    }
}
