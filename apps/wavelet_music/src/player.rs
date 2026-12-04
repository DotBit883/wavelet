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
use tracing::{info, warn};

use crate::equalizer::Equalized;
use crate::model::Track;
use crate::source::Source;
use crate::stream::{StreamReader, http};

/// A song ready to decode: downloaded whole, or a live stream.
enum Audio {
    Bytes(Vec<u8>),
    Stream(StreamReader),
}

/// "Previous" later than this into a song restarts it instead.
const RESTART_AFTER: Duration = Duration::from_secs(3);

/// A decoder for a downloaded song. The length is what makes it seekable.
fn decode(bytes: Vec<u8>) -> Result<rodio::Decoder<Cursor<Vec<u8>>>, rodio::decoder::DecoderError> {
    let length = bytes.len() as u64;
    rodio::Decoder::builder().with_data(Cursor::new(bytes)).with_byte_len(length).build()
}

/// What the rest of the app needs to know about playback.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The current song; `None` when nothing has been started.
    pub track: Option<Track>,
    pub playing: bool,
    /// How far into the song playback is.
    pub position: Duration,
    /// Where `track` is in the queue, and how long the queue is.
    pub index: usize,
    pub queue_length: usize,
}

enum Command {
    Play { queue: Vec<Track>, start: usize },
    Toggle,
    Next,
    Previous,
    /// Pauses or continues; unlike `Toggle`, says which.
    Pause(bool),
    /// Plays, also bringing back what `Stop` put away.
    Resume,
    /// Drops what `Resume` would bring back (signing out).
    Forget,
    /// To a fraction (0..1) of the current song.
    Seek(f32),
    Stop,
    SetVolume(f32),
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
    /// Starts the playback thread. `source` supplies the connection a new queue
    /// plays from; downloads run on `runtime`.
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

    /// Back to the start of the song, or to the one before it when the song
    /// has only just begun.
    pub fn previous(&self) {
        let _ = self.commands.send(Command::Previous);
    }

    /// Jumps to `fraction` (0..1) of the current song. Live streams ignore it.
    pub fn seek(&self, fraction: f32) {
        let _ = self.commands.send(Command::Seek(fraction));
    }

    pub fn pause(&self, paused: bool) {
        let _ = self.commands.send(Command::Pause(paused));
    }

    pub fn resume(&self) {
        let _ = self.commands.send(Command::Resume);
    }

    pub fn forget(&self) {
        let _ = self.commands.send(Command::Forget);
    }

    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }

    /// 0.0 (silent) to 1.0 (full). Kept for the songs that follow.
    pub fn set_volume(&self, volume: f32) {
        let _ = self.commands.send(Command::SetVolume(volume));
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
    /// The connection the queue came from, taken when it was started.
    connection: Option<Source>,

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
    volume: f32,
    /// The queue and position `Stop` put away.
    stopped: Option<(Vec<Track>, usize)>,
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
            connection: None,
            device: None,
            player: None,
            queue: Vec::new(),
            index: 0,
            generation: 0,
            prefetched: None,
            loading: false,
            volume: 1.0,
            stopped: None,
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
                self.connection = (self.source)();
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
            Command::Previous => {
                if self.queue.is_empty() {
                    return;
                }
                let position = self.player.as_ref().map(|player| player.get_pos()).unwrap_or_default();
                if self.index > 0 && position < RESTART_AFTER {
                    self.start_track(self.index - 1);
                } else if self.seek_to(Duration::ZERO) {
                    self.publish();
                } else {
                    self.start_track(self.index);
                }
            }
            Command::Seek(fraction) => {
                let seconds = self.queue.get(self.index).map_or(0, |track| track.seconds);
                if seconds > 0 && self.seek_to(Duration::from_secs_f32(seconds as f32 * fraction.clamp(0.0, 1.0))) {
                    self.publish();
                }
            }
            Command::Pause(paused) => match &self.player {
                Some(player) => {
                    if paused {
                        player.pause();
                    } else {
                        player.play();
                    }
                    self.publish();
                }
                None => {}
            },
            Command::Resume => match &self.player {
                Some(player) => {
                    player.play();
                    self.publish();
                }
                None if self.loading => {}
                None if !self.queue.is_empty() => self.start_track(self.index),
                None => {
                    if let Some((queue, index)) = self.stopped.take() {
                        self.queue = queue;
                        self.start_track(index);
                    }
                }
            },
            Command::Forget => self.stopped = None,
            Command::Stop => {
                self.generation += 1;
                if !self.queue.is_empty() {
                    self.stopped = Some((std::mem::take(&mut self.queue), self.index));
                }
                self.prefetched = None;
                self.player = None;
                self.loading = false;
                (self.on_change)(Snapshot::default());
            }
            Command::SetVolume(volume) => {
                self.volume = volume.clamp(0.0, 1.0);
                if let Some(player) = &self.player {
                    player.set_volume(self.volume);
                }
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

    /// False when nothing is loaded or it cannot seek.
    fn seek_to(&self, position: Duration) -> bool {
        self.player.as_ref().is_some_and(|player| player.try_seek(position).is_ok())
    }

    /// Runs a few times a second: reports progress, and moves on when the current song has ended.
    fn tick(&mut self) {
        let ended = self.player.as_ref().is_some_and(|player| player.empty());
        if ended {
            if self.index + 1 < self.queue.len() {
                self.start_track(self.index + 1);
            } else {
                self.finish();
            }
        } else if self.player.as_ref().is_some_and(|player| !player.is_paused()) {
            self.publish();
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
        if let Some(track) = self.queue.get(index) {
            info!("playing \"{}\"", track.title);
        }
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

        let Some(source) = self.connection.clone() else { return };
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
        player.set_volume(self.volume);
        let appended = match audio {
            Audio::Bytes(bytes) => decode(bytes).map(|source| player.append(Equalized::new(source))).is_ok(),
            Audio::Stream(stream) => {
                let hint = self.queue.get(self.index).and_then(|track| track.suffix.clone());
                let mut builder = rodio::Decoder::builder().with_data(stream).with_seekable(false);
                if let Some(hint) = hint {
                    builder = builder.with_hint(&hint);
                }
                builder.build().map(|source| player.append(Equalized::new(source))).is_ok()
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
        if let Some(track) = self.queue.get(self.index) {
            warn!("couldn't play \"{}\"", track.title);
        }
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
            position: self.player.as_ref().map(|player| player.get_pos()).unwrap_or_default(),
            index: self.index,
            queue_length: self.queue.len(),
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
                live: None,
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
                live: None,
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
                    live: None,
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
    fn downloaded_songs_can_seek_both_ways() {
        use rodio::Source as _;

        // Two seconds of silence: 8 kHz, mono, 16-bit WAV.
        let data = 32_000u32;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
        wav.extend([8_000u32, 16_000].iter().flat_map(|v| v.to_le_bytes()));
        wav.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
        wav.extend(b"data");
        wav.extend(data.to_le_bytes());
        wav.resize(wav.len() + data as usize, 0);

        let mut song = decode(wav).unwrap();
        song.try_seek(Duration::from_millis(1500)).unwrap();
        song.try_seek(Duration::from_millis(200)).unwrap();
        // 1.8 s left after seeking back.
        assert_eq!(song.count(), 14_400);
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
