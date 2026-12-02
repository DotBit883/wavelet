//! The signed-in music service, whichever it is, behind one type.

use std::sync::Arc;

use tokio::sync::Semaphore;

use crate::model::{Cover, Detail, Kind, Track};
use crate::{jellyfin, navidrome};

/// How many covers to download at once.
const COVER_DOWNLOADS: usize = 4;

/// A signed-in connection. Cheap to clone.
#[derive(Clone)]
pub enum Source {
    Navidrome(opensubsonic::Client),
    Jellyfin(jellyfin::Api),
}

impl Source {
    /// The id the UI uses for this service (`MusicState.source`).
    pub fn name(&self) -> &'static str {
        match self {
            Source::Navidrome(_) => "navidrome",
            Source::Jellyfin(_) => "jellyfin",
        }
    }

    /// Loads an album or playlist's songs, or an artist's albums.
    pub async fn detail(&self, kind: Kind, id: &str, subtitle: &str) -> Result<Detail, String> {
        match self {
            Source::Navidrome(client) => navidrome::load_detail(client, kind, id, subtitle).await,
            Source::Jellyfin(api) => jellyfin::load_detail(api, kind, id, subtitle).await,
        }
    }

    /// Every song on the given albums, in order.
    pub async fn album_tracks(&self, album_ids: &[String]) -> Vec<Track> {
        match self {
            Source::Navidrome(client) => navidrome::album_tracks(client, album_ids).await,
            Source::Jellyfin(api) => jellyfin::album_tracks(api, album_ids).await,
        }
    }

    /// A whole song, ready to decode.
    pub async fn audio(&self, track: &Track) -> Result<Vec<u8>, String> {
        match self {
            Source::Navidrome(client) => navidrome::fetch_audio(client, track).await,
            Source::Jellyfin(api) => jellyfin::fetch_audio(api, track).await,
        }
    }

    async fn cover_bytes(&self, id: &str, size: i32) -> Option<Vec<u8>> {
        match self {
            Source::Navidrome(client) => navidrome::cover(client, id, size).await,
            Source::Jellyfin(api) => jellyfin::cover(api, id, size).await,
        }
    }
}

/// Downloads and decodes covers a few at a time, calling `on_cover(index, cover)`
/// for each one as it finishes. `index` is the position in `ids`; entries that
/// are `None` are skipped, and ids that repeat are downloaded once.
pub async fn load_cover_ids(
    source: Source,
    ids: Vec<Option<String>>,
    size: i32,
    on_cover: impl Fn(usize, Cover) + Send + Sync + 'static,
) {
    let limit = Arc::new(Semaphore::new(COVER_DOWNLOADS));
    let on_cover = Arc::new(on_cover);

    // Tracks of one album share a cover: download each distinct id once and
    // hand the result to every position that uses it.
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, id) in ids.into_iter().enumerate() {
        let Some(id) = id else { continue };
        match groups.iter_mut().find(|(known, _)| *known == id) {
            Some((_, indices)) => indices.push(index),
            None => groups.push((id, vec![index])),
        }
    }

    let mut tasks = Vec::new();

    for (cover_id, indices) in groups {
        let (source, limit, on_cover) = (source.clone(), limit.clone(), on_cover.clone());

        tasks.push(tokio::spawn(async move {
            let Ok(_permit) = limit.acquire_owned().await else { return };
            let Some(bytes) = source.cover_bytes(&cover_id, size).await else { return };

            // Decoding is CPU work, so keep it off the async threads.
            let decoded = tokio::task::spawn_blocking(move || decode(&bytes)).await;
            if let Ok(Some(cover)) = decoded {
                for index in indices {
                    on_cover(index, cover.clone());
                }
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
