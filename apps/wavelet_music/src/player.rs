//! Audio playback: a queue of tracks played through rodio on its own thread.
//!
//! Songs are downloaded whole into memory and decoded from there; the next
//! song is fetched while the current one plays so there is no gap. The thread
//! reports what is playing through `on_change`; no UI types in here.

use std::{
    io::Cursor,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    time::Duration,
};

use tokio::runtime::Handle;

use crate::model::Track;
use crate::source::Source;
use crate::stream::{StreamReader, http};

/// A song ready to decode: downloaded whole, or a live stream.
enum Audio {
    Bytes(Vec<u8>),
    Stream(StreamReader),
}

/// What the rest of the app needs to know about playback.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The current song; `None` when nothing has been started.
    pub track: Option<Track>,
    pub playing: bool,
}

enum Command {
    Play { queue: Vec<Track>, start: usize },
    Toggle,
    Next,
    Stop,
    /// A download finished. `generation` is the request it answers.
    Downloaded { generation: u64, index: usize, audio: Result<Audio, String> },
}

/// Handle to the playback thread. Cheap to clone; the thread ends when the
/// last handle is dropped.
#[derive(Clone)]
pub struct Player {
    commands: Sender<Command>,
}

impl Player {
    /// Starts the playback thread. `source` supplies the current connection
    /// (it changes when the user signs in again); downloads run on `runtime`.
    pub fn start(
        runtime: Handle,
        source: impl Fn() -> Option<Source> + Send + 'static,
        on_change: impl Fn(Snapshot) + Send + 'static,
    ) -> Self {
        let (commands, inbox) = mpsc::channel();
        let sender = commands.clone();

        std::thread::Builder::new()
            .name("wavelet-audio".into())
            .spawn(move || {
                Engine::new(runtime, Box::new(source), Box::new(on_change), sender).run(inbox)
            })
            .expect("failed to start the audio thread");

        Self { commands }
    }

    /// Plays `queue` from `start`. Passing an already shuffled queue shuffles.
    pub fn play(&self, queue: Vec<Track>, start: usize) {
        let _ = self.commands.send(Command::Play { queue, start });
    }

    pub fn toggle(&self) {
        let _ = self.commands.send(Command::Toggle);
    }

    pub fn next(&self) {
        let _ = self.commands.send(Command::Next);
    }

    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }
}

/// Shuffles in place (Fisher-Yates), seeded from the clock. Good enough for a
/// play queue; keeps the `rand` crate out.
pub fn shuffle<T>(items: &mut [T]) {
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9)
        | 1;

    for i in (1..items.len()).rev() {
        // xorshift64
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        items.swap(i, (state % (i as u64 + 1)) as usize);
    }
}

struct Engine {
    runtime: Handle,
    source: Box<dyn Fn() -> Option<Source> + Send>,
    on_change: Box<dyn Fn(Snapshot) + Send>,
    commands: Sender<Command>,

    /// Opened on first use, so an app that never plays does not touch audio.
    device: Option<rodio::MixerDeviceSink>,
    player: Option<rodio::Player>,

    queue: Vec<Track>,
    index: usize,
    /// Bumped whenever the queue position changes; late downloads for an older
    /// generation are dropped.
    generation: u64,
    /// The song after the current one, once downloaded: (queue index, audio).
    prefetched: Option<(usize, Vec<u8>)>,
    loading: bool,
}

impl Engine {
    fn new(
        runtime: Handle,
        source: Box<dyn Fn() -> Option<Source> + Send>,
        on_change: Box<dyn Fn(Snapshot) + Send>,
        commands: Sender<Command>,
    ) -> Self {
        Self {
            runtime,
            source,
            on_change,
            commands,
            device: None,
            player: None,
            queue: Vec::new(),
            index: 0,
            generation: 0,
            prefetched: None,
            loading: false,
        }
    }

    fn run(mut self, inbox: mpsc::Receiver<Command>) {
        loop {
            match inbox.recv_timeout(Duration::from_millis(250)) {
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => self.tick(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Play { queue, start } => {
                if queue.is_empty() {
                    return;
                }
                self.queue = queue;
                self.start_track(start.min(self.queue.len() - 1));
            }
            Command::Toggle => match &self.player {
                Some(player) if player.is_paused() => {
                    player.play();
                    self.publish();
                }
                Some(player) => {
                    player.pause();
                    self.publish();
                }
                // Finished the queue (or still loading): start the current song again.
                None if !self.loading && !self.queue.is_empty() => self.start_track(self.index),
                None => {}
            },
            Command::Next => {
                if self.index + 1 < self.queue.len() {
                    self.start_track(self.index + 1);
                } else if !self.queue.is_empty() {
                    self.finish();
                }
            }
            Command::Stop => {
                self.generation += 1;
                self.queue.clear();
                self.prefetched = None;
                self.player = None;
                self.loading = false;
                (self.on_change)(Snapshot::default());
            }
            Command::Downloaded { generation, index, audio } => {
                if generation != self.generation {
                    return;
                }
                if index == self.index && self.loading {
                    self.loading = false;
                    match audio {
                        Ok(audio) => self.begin(audio),
                        Err(_) => self.skip_failed(),
                    }
                } else if index == self.index + 1 {
                    if let Ok(Audio::Bytes(audio)) = audio {
                        self.prefetched = Some((index, audio));
                    }
                }
            }
        }
    }

    /// Runs a few times a second: moves on when the current song has ended.
    fn tick(&mut self) {
        let ended = self.player.as_ref().is_some_and(|player| player.empty());
        if ended {
            if self.index + 1 < self.queue.len() {
                self.start_track(self.index + 1);
            } else {
                self.finish();
            }
        }
    }

    /// The queue ran out: keep the last song shown, but stopped.
    fn finish(&mut self) {
        self.generation += 1;
        self.player = None;
        self.loading = false;
        self.publish();
    }

    fn start_track(&mut self, index: usize) {
        self.generation += 1;
        self.index = index;
        self.player = None;

        // Use the prefetched audio when it is for this song.
        match self.prefetched.take() {
            Some((prefetched, audio)) if prefetched == index => {
                self.loading = false;
                self.begin(Audio::Bytes(audio));
            }
            _ => {
                self.loading = true;
                self.request(index);
                self.publish();
            }
        }
    }

    fn request(&self, index: usize) {
        let Some(track) = self.queue.get(index).cloned() else { return };
        let (commands, generation) = (self.commands.clone(), self.generation);

        // A live station: open the stream. Everything else: download the song.
        if let Some(url) = track.stream.clone() {
            self.runtime.spawn(async move {
                let audio = StreamReader::open(&http(), &url).await.map(Audio::Stream);
                let _ = commands.send(Command::Downloaded { generation, index, audio });
            });
            return;
        }

        let Some(source) = (self.source)() else { return };
        self.runtime.spawn(async move {
            let audio = source.audio(&track).await.map(Audio::Bytes);
            let _ = commands.send(Command::Downloaded { generation, index, audio });
        });
    }

    fn begin(&mut self, audio: Audio) {
        if self.device.is_none() {
            match rodio::DeviceSinkBuilder::open_default_sink() {
                Ok(device) => self.device = Some(device),
                Err(_) => return self.skip_failed(),
            }
        }
        let Some(device) = &self.device else { return };

        let player = rodio::Player::connect_new(device.mixer());
        let appended = match audio {
            Audio::Bytes(bytes) => rodio::Decoder::try_from(Cursor::new(bytes))
                .map(|source| player.append(source))
                .is_ok(),
            Audio::Stream(stream) => {
                let hint = self.queue.get(self.index).and_then(|track| track.suffix.clone());
                let mut builder = rodio::Decoder::builder().with_data(stream).with_seekable(false);
                if let Some(hint) = hint {
                    builder = builder.with_hint(&hint);
                }
                builder.build().map(|source| player.append(source)).is_ok()
            }
        };
        if !appended {
            return self.skip_failed();
        }

        self.player = Some(player);
        self.publish();

        // Fetch the next song while this one plays (a station is not fetched ahead).
        let next_is_download = self.queue.get(self.index + 1).is_some_and(|track| track.stream.is_none());
        if next_is_download {
            self.request(self.index + 1);
        }
    }

    /// A song could not be fetched or decoded: move on to the next one, or stop.
    fn skip_failed(&mut self) {
        if self.index + 1 < self.queue.len() {
            self.start_track(self.index + 1);
        } else {
            self.finish();
        }
    }

    fn publish(&self) {
        (self.on_change)(Snapshot {
            track: self.queue.get(self.index).cloned(),
            playing: self.player.as_ref().is_some_and(|player| !player.is_paused())
                || self.loading,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a working audio output and plays a real (quiet, short) tone:
    /// `cargo test -p wavelet_navidrome -- --ignored plays`
    #[test]
    #[ignore = "needs an audio device"]
    fn plays_two_tracks_through_the_default_device() {
        use std::sync::{Arc, Mutex};
        use opensubsonic::{Auth, Client};

        let server = crate::navidrome::tests::serve();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let client = Source::Navidrome(
            Client::new(&format!("http://{server}"), Auth::token("me", "secret")).unwrap(),
        );

        let seen: Arc<Mutex<Vec<Snapshot>>> = Arc::default();
        let sink = seen.clone();
        let player = Player::start(
            runtime.handle().clone(),
            move || Some(client.clone()),
            move |snapshot| sink.lock().unwrap().push(snapshot),
        );

        let track = |id: &str, title: &str| Track {
            id: id.into(),
            title: title.into(),
            artist: "Someone".into(),
            cover_id: None,
            seconds: 1,
            suffix: Some("wav".into()),
                stream: None,
        };
        player.play(vec![track("s1", "One"), track("s1", "Two")], 0);

        std::thread::sleep(Duration::from_millis(2500));
        let seen = seen.lock().unwrap().clone();
        let titles: Vec<_> = seen
            .iter()
            .filter(|s| s.playing)
            .filter_map(|s| s.track.as_ref().map(|t| t.title.clone()))
            .collect();

        assert!(titles.contains(&"One".to_owned()), "{seen:?}");
        assert!(titles.contains(&"Two".to_owned()), "second song should follow: {seen:?}");
        let last = seen.last().unwrap();
        assert!(!last.playing, "stops after the queue ends: {seen:?}");
    }

    /// A radio-style stream: no sign-in, played while it downloads.
    #[test]
    #[ignore = "needs an audio device"]
    fn streams_a_live_station_through_the_default_device() {
        use std::sync::{Arc, Mutex};

        let server = crate::navidrome::tests::serve();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();

        let seen: Arc<Mutex<Vec<Snapshot>>> = Arc::default();
        let sink = seen.clone();
        let player = Player::start(
            runtime.handle().clone(),
            || None,
            move |snapshot| sink.lock().unwrap().push(snapshot),
        );

        player.play(
            vec![Track {
                id: "station".into(),
                title: "Test FM".into(),
                artist: "Nowhere".into(),
                cover_id: None,
                seconds: 0,
                suffix: Some("wav".into()),
                stream: Some(format!("http://{server}/live")),
            }],
            0,
        );

        std::thread::sleep(Duration::from_millis(1500));
        let seen = seen.lock().unwrap().clone();
        assert!(
            seen.iter().any(|s| s.playing && s.track.as_ref().is_some_and(|t| t.title == "Test FM")),
            "{seen:?}"
        );
        assert!(!seen.last().unwrap().playing, "the stream ended, so playback stops: {seen:?}");
    }

    /// Real MP3 and AAC radio streams (SomaFM): `cargo test -p wavelet_music -- --ignored real_radio`
    #[test]
    #[ignore = "needs the internet and an audio device"]
    fn real_radio_streams_play_as_mp3_and_aac() {
        use std::sync::{Arc, Mutex};

        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();

        for (url, hint) in [
            ("https://ice1.somafm.com/groovesalad-128-mp3", "mp3"),
            ("https://ice1.somafm.com/groovesalad-64-aac", "aac"),
        ] {
            let seen: Arc<Mutex<Vec<Snapshot>>> = Arc::default();
            let sink = seen.clone();
            let player = Player::start(runtime.handle().clone(), || None, move |s| sink.lock().unwrap().push(s));

            player.play(
                vec![Track {
                    id: hint.into(),
                    title: hint.into(),
                    artist: String::new(),
                    cover_id: None,
                    seconds: 0,
                    suffix: Some(hint.into()),
                    stream: Some(url.into()),
                }],
                0,
            );

            std::thread::sleep(Duration::from_secs(6));
            let seen = seen.lock().unwrap().clone();
            let last = seen.last().expect("some state");
            assert!(last.playing, "{hint} should still be playing after 6 s: {seen:?}");
            player.stop();
        }
    }

    #[test]
    fn shuffle_keeps_every_item() {
        let mut items: Vec<u32> = (0..50).collect();
        shuffle(&mut items);
        let mut sorted = items.clone();
        sorted.sort();
        assert_eq!(sorted, (0..50).collect::<Vec<_>>());
        assert_ne!(items, sorted, "50 items should not stay in order");
    }
}
