//! A live HTTP audio stream (internet radio) as a `Read` for the decoder.
//!
//! The download runs as a task on the async runtime and feeds a bounded
//! channel; the audio thread reads from it, blocking while it is empty. When
//! the channel is full the task waits, which holds the connection back instead
//! of buffering a live stream without end.

use std::io::{self, Read, Seek, SeekFrom};

use std::time::Duration;

use tokio::sync::mpsc;

/// How many chunks may wait for the decoder.
const BUFFERED_CHUNKS: usize = 64;

pub struct StreamReader {
    chunks: mpsc::Receiver<Vec<u8>>,
    current: Vec<u8>,
    taken: usize,
    /// Bytes handed out so far (the decoder asks for the position).
    position: u64,
}

impl StreamReader {
    /// Connects to `url` and returns once the server has answered, so a dead
    /// address fails here instead of inside the decoder.
    pub async fn open(http: &reqwest::Client, url: &str) -> Result<Self, String> {
        let response = http
            .get(url)
            .send()
            .await
            .map_err(|_| "Couldn't reach the station.".to_owned())?;

        if !response.status().is_success() {
            return Err(format!("The station answered with HTTP {}.", response.status().as_u16()));
        }

        let (sender, chunks) = mpsc::channel(BUFFERED_CHUNKS);
        tokio::spawn(async move {
            let mut response = response;
            while let Ok(Some(chunk)) = response.chunk().await {
                // The reader (and so the player) is gone: stop downloading.
                if sender.send(chunk.to_vec()).await.is_err() {
                    break;
                }
            }
        });

        Ok(Self { chunks, current: Vec::new(), taken: 0, position: 0 })
    }
}

impl Read for StreamReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.taken >= self.current.len() {
            match self.chunks.blocking_recv() {
                Some(chunk) => {
                    self.current = chunk;
                    self.taken = 0;
                }
                // The connection ended: end of stream.
                None => return Ok(0),
            }
        }

        let available = &self.current[self.taken..];
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        self.taken += count;
        self.position += count as u64;
        Ok(count)
    }
}

/// A live stream cannot seek; the decoder only asks where it is.
impl Seek for StreamReader {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        match target {
            SeekFrom::Current(0) => Ok(self.position),
            SeekFrom::Start(position) if position == self.position => Ok(position),
            _ => Err(io::Error::new(io::ErrorKind::Unsupported, "live streams cannot seek")),
        }
    }
}

/// One HTTP client for station streams and pictures fetched by URL.
pub fn http() -> reqwest::Client {
    use std::sync::OnceLock;
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(concat!("wavelet/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .build()
                .expect("failed to build the HTTP client")
        })
        .clone()
}
