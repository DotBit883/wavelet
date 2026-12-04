//! Remote control: enough of the MPD protocol for Home Assistant's MPD
//! integration (and clients like `mpc`) to see and control playback. There is
//! no MPD library behind it: the "playlist" is Wavelet's own play queue.
//!
//! Off unless switched on in Settings → Remote Control.

use std::{net::SocketAddr, sync::Mutex, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};
use tracing::{info, warn};

pub const PORT: u16 = 6600;
const VERSION: &str = "0.23.5";
const MAX_CLIENTS: usize = 16;
/// Longest request line accepted.
const MAX_LINE: u64 = 4096;

/// What the server reports; the player keeps it current.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playback {
    pub title: String,
    pub artist: String,
    /// Seconds; 0 for a live station.
    pub length: u32,
    pub position: f32,
    pub playing: bool,
    pub loaded: bool,
    pub index: usize,
    pub queue_length: usize,
    /// 0..100
    pub volume: u32,
    /// Counts changes of song, so clients notice.
    pub version: u32,
}

#[derive(Debug, PartialEq)]
pub enum Control {
    Play,
    Pause(bool),
    Toggle,
    Stop,
    Next,
    Previous,
    /// Seconds into the song.
    Seek(f32),
    /// 0..100
    Volume(u32),
}

pub trait Remote: Send + Sync + 'static {
    fn playback(&self) -> Playback;
    fn control(&self, control: Control);
}

static SERVER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Starts, restarts or (with `None`) stops the server. `Some("")` as the
/// password means one is required but not set yet: everything is refused.
pub(crate) fn serve(runtime: &tokio::runtime::Handle, remote: Option<(std::sync::Arc<dyn Remote>, Option<String>)>) {
    let mut server = SERVER.lock().unwrap();
    let previous = server.take();
    if let Some(previous) = &previous {
        previous.abort();
    }

    let Some((remote, password)) = remote else {
        if previous.is_some() {
            info!("remote control off");
        }
        return;
    };

    *server = Some(runtime.spawn(async move {
        // The old server needs a moment to let go of the port.
        if let Some(previous) = previous {
            let _ = previous.await;
        }
        let address = SocketAddr::from(([0, 0, 0, 0], PORT));
        match TcpListener::bind(address).await {
            Ok(listener) => {
                info!("remote control listening on port {PORT}");
                accept(listener, remote, password).await;
            }
            Err(error) => warn!("remote control can't use port {PORT}: {error}"),
        }
    }));
}

async fn accept(listener: TcpListener, remote: std::sync::Arc<dyn Remote>, password: Option<String>) {
    // Dropping the set (when this task is aborted) disconnects every client.
    let mut clients = JoinSet::new();
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        while clients.try_join_next().is_some() {}
        if clients.len() >= MAX_CLIENTS {
            continue;
        }
        info!("client connected ({})", peer.ip());
        let (remote, password) = (remote.clone(), password.clone());
        clients.spawn(async move {
            let _ = client(stream, &*remote, password.as_deref()).await;
        });
    }
}

/// One line without its newline; `None` at the end or when it is too long.
async fn read_line<R: AsyncBufReadExt + Unpin>(reader: &mut R, buffer: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    // `buffer` keeps a partial line when this future is dropped (during `idle`).
    let room = MAX_LINE.saturating_sub(buffer.len() as u64);
    reader.take(room).read_until(b'\n', buffer).await?;
    if buffer.last() != Some(&b'\n') {
        return Ok(None);
    }
    let line = String::from_utf8_lossy(buffer).trim_end().to_owned();
    buffer.clear();
    Ok(Some(line))
}

async fn client(stream: TcpStream, remote: &dyn Remote, password: Option<&str>) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut buffer = Vec::new();
    let mut allowed = password.is_none();
    // Inside command_list_begin ... command_list_end: (commands, wants list_OK).
    let mut list: Option<(Vec<String>, bool)> = None;

    write.write_all(format!("OK MPD {VERSION}\n").as_bytes()).await?;

    while let Some(line) = read_line(&mut reader, &mut buffer).await? {
        let name = line.split_whitespace().next().unwrap_or("").to_owned();
        match name.as_str() {
            "close" => break,
            "command_list_begin" => list = Some((Vec::new(), false)),
            "command_list_ok_begin" => list = Some((Vec::new(), true)),
            "command_list_end" => {
                let (commands, list_ok) = list.take().unwrap_or_default();
                let mut reply = String::new();
                let mut failed = false;
                for (index, command) in commands.iter().enumerate() {
                    match run(command, remote, password, &mut allowed) {
                        Ok(text) => {
                            reply.push_str(&text);
                            if list_ok {
                                reply.push_str("list_OK\n");
                            }
                        }
                        Err(error) => {
                            reply.push_str(&error.line(index));
                            failed = true;
                            break;
                        }
                    }
                }
                if !failed {
                    reply.push_str("OK\n");
                }
                write.write_all(reply.as_bytes()).await?;
            }
            _ if list.is_some() => {
                let commands = &mut list.as_mut().expect("checked").0;
                if commands.len() >= 64 {
                    break;
                }
                commands.push(line);
            }
            "idle" if allowed => {
                let before = remote.playback();
                let changed = loop {
                    tokio::select! {
                        next = read_line(&mut reader, &mut buffer) => match next? {
                            Some(line) if line == "noidle" => break Vec::new(),
                            _ => return Ok(()),
                        },
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {
                            let changed = differences(&before, &remote.playback());
                            if !changed.is_empty() {
                                break changed;
                            }
                        }
                    }
                };
                let mut reply: String = changed.iter().map(|name| format!("changed: {name}\n")).collect();
                reply.push_str("OK\n");
                write.write_all(reply.as_bytes()).await?;
            }
            "noidle" => {}
            _ => {
                let reply = match run(&line, remote, password, &mut allowed) {
                    Ok(text) => format!("{text}OK\n"),
                    Err(error) => error.line(0),
                };
                write.write_all(reply.as_bytes()).await?;
            }
        }
    }
    Ok(())
}

fn differences(before: &Playback, after: &Playback) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if (before.playing, before.loaded, before.version) != (after.playing, after.loaded, after.version) {
        changed.push("player");
    }
    if before.version != after.version {
        changed.push("playlist");
    }
    if before.volume != after.volume {
        changed.push("mixer");
    }
    changed
}

/// MPD's error codes: 2 argument, 3 password, 4 permission, 5 unknown.
struct Failure(u8, String, &'static str);

impl Failure {
    fn line(&self, index: usize) -> String {
        format!("ACK [{}@{index}] {{{}}} {}\n", self.0, self.1, self.2)
    }
}

/// Splits a request into words; arguments may be quoted, with `\` escapes.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&first) = chars.peek() {
        if first.is_whitespace() {
            chars.next();
            continue;
        }
        let quoted = first == '"';
        if quoted {
            chars.next();
        }
        let mut word = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' if quoted => break,
                '\\' if quoted => word.extend(chars.next()),
                c if !quoted && c.is_whitespace() => break,
                c => word.push(c),
            }
        }
        words.push(word);
    }
    words
}

fn run(line: &str, remote: &dyn Remote, password: Option<&str>, allowed: &mut bool) -> Result<String, Failure> {
    let words = words(line);
    let name = words.first().cloned().unwrap_or_default();
    let argument = words.get(1).map(String::as_str);
    let fail = |code, message| Failure(code, name.clone(), message);
    let number = |text: Option<&str>| {
        text.and_then(|text| text.parse::<f32>().ok())
            .filter(|number| number.is_finite())
            .ok_or_else(|| fail(2, "Number expected"))
    };

    if name == "password" {
        return match (password, argument) {
            (Some(expected), Some(given)) if !expected.is_empty() && expected == given => {
                *allowed = true;
                Ok(String::new())
            }
            _ => {
                warn!("remote control: wrong password");
                Err(fail(3, "incorrect password"))
            }
        };
    }
    if name == "ping" {
        return Ok(String::new());
    }
    if !*allowed {
        return Err(fail(4, "you don't have permission"));
    }

    let now = remote.playback();
    let control = |control| {
        remote.control(control);
        Ok(String::new())
    };

    match name.as_str() {
        "status" => Ok(status(&now)),
        "currentsong" | "playlistinfo" | "playlistid" | "plchanges" => Ok(song(&now)),
        "stats" => Ok("artists: 0\nalbums: 0\nsongs: 0\nuptime: 0\ndb_playtime: 0\ndb_update: 0\nplaytime: 0\n".into()),
        "outputs" => Ok("outputid: 0\noutputname: Wavelet\nplugin: wavelet\noutputenabled: 1\n".into()),
        "getvol" => Ok(format!("volume: {}\n", now.volume)),
        "commands" => Ok([
            "close", "currentsong", "getvol", "idle", "listplaylists", "next", "outputs", "password", "pause", "ping",
            "play", "playid", "playlistinfo", "previous", "seekcur", "setvol", "stats", "status", "stop", "volume",
        ]
        .iter()
        .map(|command| format!("command: {command}\n"))
        .collect()),
        "listplaylists" | "notcommands" | "tagtypes" | "urlhandlers" | "decoders" => Ok(String::new()),
        // These modes don't exist here; accepting them keeps clients happy.
        "random" | "repeat" | "single" | "consume" => Ok(String::new()),
        "play" | "playid" => control(Control::Play),
        "pause" => match argument {
            Some("1") => control(Control::Pause(true)),
            Some("0") => control(Control::Pause(false)),
            _ => control(Control::Toggle),
        },
        "stop" => control(Control::Stop),
        "next" => control(Control::Next),
        "previous" => control(Control::Previous),
        "seekcur" => {
            let to = number(argument)?;
            let relative = argument.is_some_and(|text| text.starts_with(['+', '-']));
            control(Control::Seek(if relative { now.position + to } else { to }.max(0.0)))
        }
        "setvol" => control(Control::Volume(number(argument)?.clamp(0.0, 100.0) as u32)),
        "volume" => {
            let change = number(argument)?;
            control(Control::Volume((now.volume as f32 + change).clamp(0.0, 100.0) as u32))
        }
        _ => Err(fail(5, "unknown command")),
    }
}

fn status(now: &Playback) -> String {
    let state = match (now.loaded, now.playing) {
        (false, _) => "stop",
        (true, true) => "play",
        (true, false) => "pause",
    };
    let mut text = format!(
        "volume: {}\nrepeat: 0\nrandom: 0\nsingle: 0\nconsume: 0\nplaylist: {}\nplaylistlength: {}\nstate: {state}\n",
        now.volume, now.version, now.queue_length
    );
    if now.loaded {
        text.push_str(&format!("song: {0}\nsongid: {0}\nelapsed: {1:.3}\n", now.index, now.position));
        text.push_str(&format!("time: {}:{}\n", now.position as u32, now.length));
        if now.length > 0 {
            text.push_str(&format!("duration: {}\n", now.length));
        }
    }
    text
}

fn song(now: &Playback) -> String {
    if !now.loaded {
        return String::new();
    }
    // A line break in a name would let it forge protocol lines.
    let clean = |text: &str| text.replace(['\r', '\n'], " ");
    let mut text = format!(
        "file: wavelet/{}\nTitle: {}\nArtist: {}\nPos: {}\nId: {}\n",
        now.index,
        clean(&now.title),
        clean(&now.artist),
        now.index,
        now.index
    );
    if now.length > 0 {
        text.push_str(&format!("Time: {0}\nduration: {0}\n", now.length));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct Fake(Mutex<Vec<Control>>);

    impl Remote for Fake {
        fn playback(&self) -> Playback {
            Playback { title: "Sharks\nOK".into(), loaded: true, playing: true, length: 200, volume: 62, ..Default::default() }
        }
        fn control(&self, control: Control) {
            self.0.lock().unwrap().push(control);
        }
    }

    #[test]
    fn splits_quoted_arguments() {
        assert_eq!(words(r#"password "a \"b\" c""#), ["password", r#"a "b" c"#]);
        assert_eq!(words("setvol  40"), ["setvol", "40"]);
    }

    #[tokio::test]
    async fn needs_the_password_then_controls_playback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let fake = Arc::new(Fake::default());
        let server = tokio::spawn(accept(listener, fake.clone(), Some("secret".into())));

        let stream = TcpStream::connect(address).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write
            .write_all(b"status\npassword wrong\npassword secret\ncommand_list_ok_begin\nsetvol 40\nstatus\ncommand_list_end\ncurrentsong\nbogus\nclose\n")
            .await
            .unwrap();

        let mut reply = String::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            reply.push_str(&line);
            reply.push('\n');
        }
        assert!(reply.starts_with("OK MPD "), "{reply}");
        assert!(reply.contains("ACK [4@0] {status}"), "{reply}");
        assert!(reply.contains("ACK [3@0] {password}"), "{reply}");
        assert!(reply.contains("list_OK\n") && reply.contains("state: play"), "{reply}");
        assert!(reply.contains("Title: Sharks OK\n"), "names can't add lines: {reply}");
        assert!(reply.contains("ACK [5@0] {bogus}"), "{reply}");
        assert_eq!(*fake.0.lock().unwrap(), [Control::Volume(40)]);
        server.abort();
    }
}
