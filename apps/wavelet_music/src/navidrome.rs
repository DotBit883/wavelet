//! Talking to the Navidrome server. No UI types in here.

use opensubsonic::{
    AlbumListType, Auth, Client, Error, Search3Options, StreamOptions, SubsonicErrorCode,
    api::lists::AlbumListOptions, data::AlbumId3, data::Child,
};

use crate::model::{Detail, Hit, HitKind, Item, Kind, SEARCH_ALBUMS, SEARCH_ARTISTS, SEARCH_SONGS, Track};

// Each cover is kept in memory as RGBA, so these limits (and the cover size the
// library asks for) keep the library small enough for a modest device.
const ALBUM_LIMIT: i32 = 100;
const ARTIST_LIMIT: usize = 100;
const PLAYLIST_LIMIT: usize = 50;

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

/// Loads the songs of an album or playlist, or the albums of an artist.
/// `subtitle` is what the library already showed for it.
pub async fn load_detail(
    client: &Client,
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
            let album = client.get_album(id).await.map_err(|error| describe(&error))?;
            detail.tracks = album.song.iter().map(track_from).collect();
        }
        Kind::Playlist => {
            let playlist = client.get_playlist(id).await.map_err(|error| describe(&error))?;
            detail.tracks = playlist.entry.iter().map(track_from).collect();
            let count = detail.tracks.len();
            detail.subtitle =
                format!("Playlist • {count} {}", if count == 1 { "song" } else { "songs" });
        }
        Kind::Artist => {
            let artist = client.get_artist(id).await.map_err(|error| describe(&error))?;
            detail.albums = artist
                .album
                .into_iter()
                .map(|album| Item {
                    subtitle: match album.year {
                        Some(year) => format!("{} • {year}", release_of(&album)),
                        None => release_of(&album),
                    },
                    id: album.id,
                    kind: Kind::Album,
                    title: album.name,
                    cover_id: album.cover_art,
                })
                .collect();
        }
    }

    Ok(detail)
}

/// Every song on the given albums, in album order (for "Play" on an artist).
pub async fn album_tracks(client: &Client, album_ids: &[String]) -> Vec<Track> {
    let mut tracks = Vec::new();
    for id in album_ids {
        if let Ok(album) = client.get_album(id).await {
            tracks.extend(album.song.iter().map(track_from));
        }
    }
    tracks
}

fn release_of(album: &AlbumId3) -> String {
    album
        .release_types
        .as_ref()
        .and_then(|types| types.first())
        .map(|release| release_label(release))
        .unwrap_or_else(|| "Album".to_owned())
}

fn track_from(song: &Child) -> Track {
    Track {
        id: song.id.clone(),
        title: song.title.clone(),
        artist: song.artist.clone().unwrap_or_default(),
        cover_id: song.cover_art.clone(),
        seconds: song.duration.unwrap_or(0).max(0) as u32,
        suffix: song.suffix.clone(),
        stream: None,
        live: None,
    }
}

/// Formats that the audio decoder can play as they are. Anything else (opus,
/// wma, ...) is transcoded to MP3 by the server.
const PLAYABLE: [&str; 6] = ["mp3", "flac", "ogg", "wav", "m4a", "aac"];

/// Downloads a whole song into memory, ready to decode.
pub async fn fetch_audio(client: &Client, track: &Track) -> Result<Vec<u8>, String> {
    let playable = track
        .suffix
        .as_deref()
        .is_some_and(|suffix| PLAYABLE.contains(&suffix.to_ascii_lowercase().as_str()));

    let options = if playable {
        StreamOptions::new().format("raw")
    } else {
        StreamOptions::new().format("mp3").max_bit_rate(320)
    };

    let bytes = client.stream(&track.id, &options).await.map_err(|error| describe(&error))?;
    Ok(bytes.to_vec())
}

/// Searches songs, albums and artists.
pub async fn search(client: &Client, query: &str) -> Result<Vec<Hit>, String> {
    let options = Search3Options::new()
        .song_count(SEARCH_SONGS as i32)
        .album_count(SEARCH_ALBUMS as i32)
        .artist_count(SEARCH_ARTISTS as i32);
    let found = client.search3(query, &options).await.map_err(|error| describe(&error))?;

    let mut hits = Vec::new();

    hits.extend(found.song.iter().map(|song| {
        let track = track_from(song);
        Hit {
            id: track.id.clone(),
            kind: HitKind::Song,
            title: track.title.clone(),
            subtitle: if track.artist.is_empty() { "Song".into() } else { format!("Song • {}", track.artist) },
            cover_id: track.cover_id.clone(),
            track: Some(track),
        }
    }));

    hits.extend(found.album.iter().map(|album| Hit {
        id: album.id.clone(),
        kind: HitKind::Album,
        title: album.name.clone(),
        subtitle: album_subtitle(album),
        cover_id: album.cover_art.clone(),
        track: None,
    }));

    hits.extend(found.artist.iter().map(|artist| Hit {
        id: artist.id.clone(),
        kind: HitKind::Artist,
        title: artist.name.clone(),
        subtitle: "Artist".into(),
        cover_id: artist.cover_art.clone(),
        track: None,
    }));

    Ok(hits)
}

/// Cover art bytes (JPEG/PNG/...), or `None` if the server has none.
pub async fn cover(client: &Client, id: &str, size: i32) -> Option<Vec<u8>> {
    client.get_cover_art(id, Some(size)).await.ok().map(|bytes| bytes.to_vec())
}

/// "music.local:4533" -> "http://music.local:4533". Addresses that already
/// have a scheme are left alone.
pub(crate) fn normalize_address(address: &str) -> String {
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
pub(crate) mod tests {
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
        let wav = Arc::new(wav_tone(0.4));

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (png, wav) = (png.clone(), wav.clone());
                thread::spawn(move || respond(stream, &png, &wav));
            }
        });

        format!("127.0.0.1:{}", address.port())
    }

    /// A short mono 16-bit WAV with a 440 Hz tone.
    pub(crate) fn wav_tone(seconds: f32) -> Vec<u8> {
        let rate = 22_050u32;
        let samples = (rate as f32 * seconds) as u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(samples * 2).to_le_bytes());
        for i in 0..samples {
            let t = i as f32 / rate as f32;
            let value = ((t * 440.0 * std::f32::consts::TAU).sin() * 0.2 * i16::MAX as f32) as i16;
            wav.extend_from_slice(&value.to_le_bytes());
        }
        wav
    }

    fn respond(mut stream: TcpStream, png: &[u8], wav: &[u8]) {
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
        } else if target.starts_with("/rest/stream") || target.starts_with("/live") {
            ("audio/wav", wav.to_vec())
        } else if target.starts_with("/rest/search3") {
            json(
                r#""searchResult3":{
                    "song":[{"id":"s1","isDir":false,"title":"Sharks","artist":"Imagine Dragons","coverArt":"c1","duration":191,"suffix":"flac"}],
                    "album":[{"id":"a1","name":"Shallow Water","artist":"Nova Ridge","coverArt":"c2"}],
                    "artist":[{"id":"r1","name":"Sharkey"}]
                }"#,
            )
        } else if target.starts_with("/rest/getAlbum?") || target.starts_with("/rest/getAlbum&") {
            json(
                r#""album":{"id":"a1","name":"First","coverArt":"c1","song":[
                    {"id":"s1","isDir":false,"title":"One","artist":"Someone","coverArt":"c1","duration":228,"suffix":"wav"},
                    {"id":"s2","isDir":false,"title":"Two","artist":"Someone","duration":3725,"suffix":"opus"}
                ]}"#,
            )
        } else if target.starts_with("/rest/getPlaylist?") {
            json(
                r#""playlist":{"id":"p1","name":"Road trip","entry":[
                    {"id":"s1","isDir":false,"title":"One","artist":"Someone","duration":60,"suffix":"wav"}
                ]}"#,
            )
        } else if target.starts_with("/rest/getArtist?") {
            json(
                r#""artist":{"id":"r1","name":"Alpha","album":[
                    {"id":"a1","name":"First","year":2025,"coverArt":"c1"},
                    {"id":"a2","name":"Second","releaseTypes":["single"]}
                ]}"#,
            )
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

    /// Starts a mock server and returns its address (for other modules' tests).
    pub(crate) fn serve() -> String {
        mock_server()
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
            let ids = items.iter().map(|item| item.cover_id.clone()).collect();
            crate::source::load_cover_ids(Some(crate::source::Source::Navidrome(client)), ids, 200, move |index, cover| {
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
    fn loads_an_albums_songs() {
        let server = mock_server();
        let detail = block_on(async {
            let (client, _) = connect(&server, "me", "secret").await.ok().unwrap();
            load_detail(&client, Kind::Album, "a1", "Album • Someone").await.unwrap()
        });

        assert_eq!(detail.subtitle, "Album • Someone");
        let titles: Vec<_> = detail.tracks.iter().map(|t| (t.title.as_str(), t.seconds)).collect();
        assert_eq!(titles, vec![("One", 228), ("Two", 3725)]);
        assert_eq!(crate::model::clock(228), "3:48");
        assert_eq!(crate::model::clock(3725), "1:02:05");
    }

    #[test]
    fn loads_a_playlist_with_a_song_count() {
        let server = mock_server();
        let detail = block_on(async {
            let (client, _) = connect(&server, "me", "secret").await.ok().unwrap();
            load_detail(&client, Kind::Playlist, "p1", "Playlist").await.unwrap()
        });

        assert_eq!(detail.subtitle, "Playlist • 1 song");
        assert_eq!(detail.tracks.len(), 1);
    }

    #[test]
    fn loads_an_artists_albums() {
        let server = mock_server();
        let detail = block_on(async {
            let (client, _) = connect(&server, "me", "secret").await.ok().unwrap();
            load_detail(&client, Kind::Artist, "r1", "Artist").await.unwrap()
        });

        let albums: Vec<_> = detail.albums.iter().map(|a| (a.title.as_str(), a.subtitle.as_str())).collect();
        assert_eq!(albums, vec![("First", "Album • 2025"), ("Second", "Single")]);
        assert!(detail.tracks.is_empty());
    }

    #[test]
    fn downloads_song_audio() {
        let server = mock_server();
        let audio = block_on(async {
            let (client, _) = connect(&server, "me", "secret").await.ok().unwrap();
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
            fetch_audio(&client, &track).await.unwrap()
        });

        assert_eq!(&audio[..4], b"RIFF");
    }

    #[test]
    fn searches_songs_albums_and_artists() {
        let server = mock_server();
        let hits = block_on(async {
            let (client, _) = connect(&server, "me", "secret").await.ok().unwrap();
            search(&client, "sha").await.unwrap()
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
        assert_eq!(hits[0].track.as_ref().unwrap().seconds, 191);
        assert!(hits[1].track.is_none());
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
