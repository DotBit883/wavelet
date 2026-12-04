//! Turning stations into what the screens and the player show.

use slint::Image;
use wavelet_ui::StationCard;

use crate::api::Station;

/// "smooth jazz" -> "Smooth Jazz".
pub fn title_case(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 3100 -> "3.1K", 4812000 -> "4.8M", 950 -> "950".
pub fn votes_short(votes: i64) -> String {
    match votes {
        v if v >= 1_000_000 => format!("{:.1}M", v as f64 / 1_000_000.0),
        v if v >= 1_000 => format!("{:.1}K", v as f64 / 1_000.0),
        v => v.to_string(),
    }
}

/// 4812 -> "4,812".
pub fn thousands(number: i64) -> String {
    let digits = number.abs().to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if number < 0 { format!("-{out}") } else { out }
}

/// 2314 -> "2,314 stations".
pub fn count(stations: u32) -> String {
    format!("{} {}", thousands(stations as i64), if stations == 1 { "station" } else { "stations" })
}

/// "Harbor Jazz FM" -> "HJ"; a single word gives its first two letters.
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).collect();
    let letters: String = match words.as_slice() {
        [] => "FM".to_owned(),
        [only] => only.chars().filter(|c| c.is_alphanumeric()).take(2).collect(),
        [first, second, ..] => {
            let initial = |word: &str| word.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
            [initial(first), initial(second)].iter().collect()
        }
    };
    letters.to_uppercase()
}

/// A colour index for a station, stable from run to run.
pub fn hue(uuid: &str) -> i32 {
    (uuid.bytes().fold(0u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte as u32)) % 8) as i32
}

/// "AAC • 128 kbps"
pub fn format_of(station: &Station) -> String {
    match (station.codec.is_empty(), station.bitrate) {
        (true, 0) => "Unknown".into(),
        (true, bitrate) => format!("{bitrate} kbps"),
        (false, 0) => station.codec.to_uppercase(),
        (false, bitrate) => format!("{} • {bitrate} kbps", station.codec.to_uppercase()),
    }
}

/// "France • AAC 128k"
fn meta(station: &Station) -> String {
    let codec = match (station.codec.is_empty(), station.bitrate) {
        (true, _) => String::new(),
        (false, 0) => station.codec.to_uppercase(),
        (false, bitrate) => format!("{} {bitrate}k", station.codec.to_uppercase()),
    };
    match (station.country.is_empty(), codec.is_empty()) {
        (false, false) => format!("{} • {codec}", station.country),
        (false, true) => station.country.clone(),
        (true, false) => codec,
        (true, true) => "Radio".into(),
    }
}

/// The first tag, or the country when there is none.
fn genre(station: &Station) -> String {
    match station.tags.first() {
        Some(tag) => title_case(tag),
        None if !station.country.is_empty() => station.country.clone(),
        None => "Radio".into(),
    }
}

/// "Jazz • France"
fn subtitle(station: &Station) -> String {
    let genre = station.tags.first().map(|tag| title_case(tag));
    match (genre, station.country.is_empty()) {
        (Some(genre), false) => format!("{genre} • {}", station.country),
        (Some(genre), true) => genre,
        (None, false) => station.country.clone(),
        (None, true) => "Radio".into(),
    }
}

pub fn card(station: &Station) -> StationCard {
    StationCard {
        id: station.uuid.as_str().into(),
        name: station.name.as_str().into(),
        subtitle: subtitle(station).into(),
        meta: meta(station).into(),
        votes: votes_short(station.votes).into(),
        initials: initials(&station.name).into(),
        hue: hue(&station.uuid),
        logo: Image::default(),
        has_logo: false,
    }
}

/// What the player needs to play the station and show it in the mini player.
pub fn track(station: &Station) -> wavelet_music::Track {
    let favicon = station.favicon.trim();

    wavelet_music::Track {
        id: station.uuid.clone(),
        title: station.name.clone(),
        artist: subtitle(station),
        cover_id: (favicon.starts_with("http://") || favicon.starts_with("https://")).then(|| favicon.to_owned()),
        seconds: 0,
        suffix: decoder_hint(&station.codec),
        stream: Some(station.stream.clone()),
        live: Some(wavelet_music::Live {
            genre: genre(station),
            format: format_of(station),
            initials: initials(&station.name),
            hue: hue(&station.uuid),
        }),
    }
}

/// The file type the decoder should expect for a Radio Browser codec name.
fn decoder_hint(codec: &str) -> Option<String> {
    let codec = codec.to_ascii_lowercase();
    let hint = if codec.contains("mp3") || codec.contains("mpeg") {
        "mp3"
    } else if codec.contains("aac") {
        "aac"
    } else if codec.contains("ogg") || codec.contains("vorbis") {
        "ogg"
    } else if codec.contains("flac") {
        "flac"
    } else {
        return None;
    };
    Some(hint.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station() -> Station {
        Station {
            uuid: "abc".into(),
            name: "Harbor Jazz FM".into(),
            stream: "http://x/stream".into(),
            tags: vec!["jazz".into(), "smooth jazz".into()],
            country: "France".into(),
            codec: "AAC".into(),
            bitrate: 128,
            votes: 4812,
            ..Station::default()
        }
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(votes_short(950), "950");
        assert_eq!(votes_short(3100), "3.1K");
        assert_eq!(votes_short(4_812_000), "4.8M");
        assert_eq!(thousands(4812), "4,812");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(count(2314), "2,314 stations");
        assert_eq!(count(1), "1 station");
    }

    #[test]
    fn makes_initials() {
        assert_eq!(initials("Harbor Jazz FM"), "HJ");
        assert_eq!(initials("Rewind"), "RE");
        assert_eq!(initials("  !!! "), "FM");
        assert_eq!(initials("#1 Hits"), "1H");
    }

    #[test]
    fn describes_stations_like_the_design() {
        let station = station();
        assert_eq!(subtitle(&station), "Jazz • France");
        assert_eq!(meta(&station), "France • AAC 128k");
        assert_eq!(format_of(&station), "AAC • 128 kbps");
        assert_eq!(title_case("smooth JAZZ"), "Smooth Jazz");
    }

    #[test]
    fn tracks_stream_with_a_decoder_hint() {
        let track = track(&station());
        assert_eq!(track.stream.as_deref(), Some("http://x/stream"));
        assert_eq!(track.suffix.as_deref(), Some("aac"));
        let live = track.live.unwrap();
        assert_eq!((live.genre.as_str(), live.format.as_str()), ("Jazz", "AAC • 128 kbps"));
        assert_eq!(decoder_hint("MP3").as_deref(), Some("mp3"));
        assert_eq!(decoder_hint("UNKNOWN"), None);
    }

    #[test]
    fn colour_is_stable() {
        assert_eq!(hue("abc"), hue("abc"));
        assert!((0..8).contains(&hue("some-uuid")));
    }
}
