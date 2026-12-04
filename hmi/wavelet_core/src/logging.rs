//! Logging with `tracing`: to stderr (so journald keeps it) and into a small
//! in-memory buffer that Settings → System → Logs shows.

use std::{
    collections::VecDeque,
    fmt::{Debug, Write as _},
    sync::Mutex,
    time::SystemTime,
};

use tracing::{Event, Level, Subscriber, field::Field};
use tracing_subscriber::{Layer, filter::Targets, layer::Context, prelude::*};

/// How many lines the Logs page can look back over.
const KEPT: usize = 500;

#[derive(Clone, Debug)]
pub struct Line {
    pub time: SystemTime,
    pub level: Level,
    /// The module that logged it: "player", "mpd", "navidrome".
    pub source: String,
    pub message: String,
}

static LINES: Mutex<VecDeque<Line>> = Mutex::new(VecDeque::new());

/// The buffered lines, oldest first.
pub fn lines() -> Vec<Line> {
    LINES.lock().unwrap().iter().cloned().collect()
}

struct Buffer;

impl<S: Subscriber> Layer<S> for Buffer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut message = String::new();
        event.record(&mut |field: &Field, value: &dyn Debug| {
            if field.name() == "message" {
                let _ = write!(message, "{value:?}");
            } else {
                let _ = write!(message, " {}={value:?}", field.name());
            }
        });

        let target = event.metadata().target();
        let source = target.rsplit("::").next().unwrap_or(target).trim_start_matches("wavelet_").to_owned();

        let mut lines = LINES.lock().unwrap();
        if lines.len() == KEPT {
            lines.pop_front();
        }
        lines.push_back(Line { time: SystemTime::now(), level: *event.metadata().level(), source, message });
    }
}

/// Call once, first thing. Wavelet's own messages from `info` up, and
/// warnings from the libraries.
pub fn init() {
    let mut filter = Targets::new().with_default(Level::WARN);
    for target in [
        "wavelet",
        "wavelet_config",
        "wavelet_core",
        "wavelet_music",
        "wavelet_radiobrowser",
        "wavelet_settings",
    ] {
        filter = filter.with_target(target, Level::INFO);
    }

    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(Buffer)
        .with(filter)
        .try_init();
}
