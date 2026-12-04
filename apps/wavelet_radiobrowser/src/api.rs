//! The Radio Browser web API (https://api.radio-browser.info). No UI types.
//!
//! The service runs on several mirrors; the list of them is published at
//! `all.api.radio-browser.info`. One is picked at random, as the project asks
//! of clients, and requests carry a `User-Agent`.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Used when the list of mirrors cannot be fetched.
const FALLBACK_SERVER: &str = "de1.api.radio-browser.info";
const SERVER_LIST: &str = "https://all.api.radio-browser.info/json/servers";

/// How many entries to ask for on the Genres/Countries/Languages tabs.
const CATEGORY_LIMIT: u32 = 60;
/// How many stations a list holds.
const STATION_LIMIT: u32 = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Station {
    pub uuid: String,
    pub name: String,
    /// The address to play (the server's resolved one when it has one).
    pub stream: String,
    pub favicon: String,
    pub tags: Vec<String>,
    pub country: String,
    pub country_code: String,
    pub language: String,
    pub codec: String,
    pub bitrate: u32,
    pub votes: i64,
}

/// A genre, country or language with its number of stations.
#[derive(Clone, Debug, PartialEq)]
pub struct Category {
    /// What to ask for: a tag or language name, or a country code.
    pub id: String,
    pub name: String,
    pub stations: u32,
}

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
}

impl Api {
    /// Picks a mirror and returns a client for it.
    pub async fn connect() -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("wavelet/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("failed to build the HTTP client");

        let server = pick_server(&http).await.unwrap_or_else(|| FALLBACK_SERVER.to_owned());
        Self { http, base: format!("https://{server}/json") }
    }

    async fn get<T: for<'de> Deserialize<'de>>(&self, path: &str, query: &[(&str, String)]) -> Result<T, String> {
        let response = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .send()
            .await
            .map_err(|_| "Couldn't reach Radio Browser. Check your network.".to_owned())?;

        if !response.status().is_success() {
            return Err(format!("Radio Browser answered with HTTP {}.", response.status().as_u16()));
        }
        response.json().await.map_err(|_| "Radio Browser sent something unexpected.".to_owned())
    }

    fn station_query(limit: u32) -> Vec<(&'static str, String)> {
        vec![
            ("limit", limit.to_string()),
            ("hidebroken", "true".into()),
            ("order", "votes".into()),
            ("reverse", "true".into()),
        ]
    }

    /// The most popular stations right now.
    pub async fn popular(&self) -> Result<Vec<Station>, String> {
        let query = vec![("limit", STATION_LIMIT.min(40).to_string()), ("hidebroken", "true".into())];
        let stations: Vec<Dto> = self.get("/stations/topclick", &query).await?;
        Ok(usable(stations))
    }

    pub async fn genres(&self) -> Result<Vec<Category>, String> {
        let tags: Vec<CategoryDto> = self.get("/tags", &category_query()).await?;
        Ok(tags.into_iter().map(|tag| Category { id: tag.name.clone(), name: tag.name, stations: tag.stationcount }).collect())
    }

    pub async fn countries(&self) -> Result<Vec<Category>, String> {
        let countries: Vec<CategoryDto> = self.get("/countries", &category_query()).await?;
        Ok(countries
            .into_iter()
            .filter(|country| !country.iso_3166_1.is_empty())
            .map(|country| Category { id: country.iso_3166_1, name: country.name, stations: country.stationcount })
            .collect())
    }

    pub async fn languages(&self) -> Result<Vec<Category>, String> {
        let languages: Vec<CategoryDto> = self.get("/languages", &category_query()).await?;
        Ok(languages.into_iter().map(|l| Category { id: l.name.clone(), name: l.name, stations: l.stationcount }).collect())
    }

    pub async fn by_tag(&self, tag: &str) -> Result<Vec<Station>, String> {
        let stations: Vec<Dto> = self.get(&format!("/stations/bytagexact/{}", encode(tag)), &Self::station_query(STATION_LIMIT)).await?;
        Ok(usable(stations))
    }

    pub async fn by_country(&self, code: &str) -> Result<Vec<Station>, String> {
        let stations: Vec<Dto> =
            self.get(&format!("/stations/bycountrycodeexact/{}", encode(code)), &Self::station_query(STATION_LIMIT)).await?;
        Ok(usable(stations))
    }

    pub async fn by_language(&self, language: &str) -> Result<Vec<Station>, String> {
        let stations: Vec<Dto> =
            self.get(&format!("/stations/bylanguageexact/{}", encode(language)), &Self::station_query(STATION_LIMIT)).await?;
        Ok(usable(stations))
    }

    /// Stations whose name contains `name`, most voted first.
    pub async fn search(&self, name: &str) -> Result<Vec<Station>, String> {
        let mut query = Self::station_query(30);
        query.push(("name", name.to_owned()));
        let stations: Vec<Dto> = self.get("/stations/search", &query).await?;
        Ok(usable(stations))
    }

    /// Votes for a station. The service refuses a repeat vote for a while.
    pub async fn vote(&self, uuid: &str) -> Result<(), String> {
        #[derive(Deserialize)]
        struct Answer {
            ok: bool,
            #[serde(default)]
            message: String,
        }

        let answer: Answer = self.get(&format!("/vote/{}", encode(uuid)), &[]).await?;
        if answer.ok { Ok(()) } else { Err(answer.message) }
    }

    /// Tells Radio Browser a station was played (it uses this for "popular").
    pub async fn count_click(&self, uuid: &str) {
        let _: Result<serde_json::Value, _> = self.get(&format!("/url/{}", encode(uuid)), &[]).await;
    }
}

async fn pick_server(http: &reqwest::Client) -> Option<String> {
    #[derive(Deserialize)]
    struct Server {
        name: String,
    }

    let servers: Vec<Server> = http.get(SERVER_LIST).send().await.ok()?.json().await.ok()?;
    // Several records can share a name (IPv4 and IPv6).
    let mut names: Vec<String> = servers.into_iter().map(|server| server.name).collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return None;
    }

    // Any mirror will do; the clock is random enough to spread the load.
    let pick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.subsec_nanos() as usize)
        .unwrap_or(0);
    Some(names.swap_remove(pick % names.len()))
}

fn category_query() -> Vec<(&'static str, String)> {
    vec![
        ("order", "stationcount".into()),
        ("reverse", "true".into()),
        ("limit", CATEGORY_LIMIT.to_string()),
        ("hidebroken", "true".into()),
    ]
}

/// Percent-encodes a path segment.
fn encode(segment: &str) -> String {
    let mut encoded = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => encoded.push(byte as char),
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

fn usable(stations: Vec<Dto>) -> Vec<Station> {
    stations.into_iter().filter_map(Dto::into_station).collect()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Dto {
    stationuuid: String,
    name: String,
    url: String,
    url_resolved: String,
    favicon: String,
    tags: String,
    country: String,
    countrycode: String,
    language: String,
    codec: String,
    bitrate: u32,
    votes: i64,
    /// 1 for streams that are playlists of segments (HLS), which the player cannot read.
    hls: u8,
}

impl Dto {
    fn into_station(self) -> Option<Station> {
        let stream = if self.url_resolved.is_empty() { self.url } else { self.url_resolved };
        if self.stationuuid.is_empty() || stream.is_empty() || self.hls == 1 {
            return None;
        }

        Some(Station {
            uuid: self.stationuuid,
            name: self.name.trim().to_owned(),
            stream,
            favicon: self.favicon,
            tags: self.tags.split(',').map(|tag| tag.trim().to_owned()).filter(|tag| !tag.is_empty()).collect(),
            country: self.country,
            country_code: self.countrycode,
            language: self.language,
            codec: self.codec,
            bitrate: self.bitrate,
            votes: self.votes,
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CategoryDto {
    name: String,
    iso_3166_1: String,
    stationcount: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_path_segments() {
        assert_eq!(encode("smooth jazz"), "smooth%20jazz");
        assert_eq!(encode("r&b"), "r%26b");
        assert_eq!(encode("Français"), "Fran%C3%A7ais");
    }

    #[test]
    fn skips_stations_without_a_playable_address() {
        let station = |uuid: &str, url: &str, hls: u8| Dto {
            stationuuid: uuid.into(),
            name: " Test FM ".into(),
            url: url.into(),
            hls,
            ..Dto::default()
        };

        let stations = usable(vec![
            station("a", "http://a/stream", 0),
            station("b", "", 0),
            station("c", "http://c/live.m3u8", 1),
            station("", "http://d/stream", 0),
        ]);

        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].name, "Test FM");
        assert_eq!(stations[0].stream, "http://a/stream");
    }

    #[test]
    fn splits_tags() {
        let dto = Dto { stationuuid: "a".into(), url: "http://a".into(), tags: "jazz, smooth jazz,,lounge".into(), ..Dto::default() };
        assert_eq!(dto.into_station().unwrap().tags, vec!["jazz", "smooth jazz", "lounge"]);
    }

    /// Talks to the real service: `cargo test -p wavelet_radiobrowser -- --ignored real`
    #[test]
    #[ignore = "needs the internet"]
    fn real_service_answers() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let api = Api::connect().await;
            let popular = api.popular().await.unwrap();
            assert!(!popular.is_empty());
            let genres = api.genres().await.unwrap();
            assert!(genres.len() > 10);
            let jazz = api.by_tag("jazz").await.unwrap();
            assert!(!jazz.is_empty());
            let countries = api.countries().await.unwrap();
            let by_country = api.by_country(&countries[0].id).await.unwrap();
            assert!(!by_country.is_empty());
        });
    }
}
