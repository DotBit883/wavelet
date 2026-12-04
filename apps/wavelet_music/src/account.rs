//! The signed-in service, remembered between runs.
//!
//! Jellyfin is remembered by its access token. Subsonic signs every request
//! with the password itself, so for Navidrome the password has to be kept; the
//! file is readable by its owner only.

use serde::{Deserialize, Serialize};

const FILE: &str = "account.toml";

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub enum Account {
    Navidrome { server: String, username: String, password: String },
    Jellyfin { server: String, access_token: String, user_id: String },
}

impl Account {
    /// The id the UI uses for the service.
    pub fn service(&self) -> &'static str {
        match self {
            Account::Navidrome { .. } => "navidrome",
            Account::Jellyfin { .. } => "jellyfin",
        }
    }

    pub fn load() -> Option<Self> {
        wavelet_config::load(FILE)
    }

    pub fn save(&self) {
        if let Err(error) = wavelet_config::save(FILE, self) {
            tracing::warn!("couldn't save the sign-in: {error}");
        }
    }

    pub fn forget() {
        wavelet_config::remove(FILE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip_through_toml() {
        let account = Account::Jellyfin { server: "http://s".into(), access_token: "t".into(), user_id: "u".into() };
        let text = toml::to_string_pretty(&account).unwrap();
        assert!(text.contains("service = \"jellyfin\""), "{text}");
        assert!(matches!(toml::from_str(&text), Ok(Account::Jellyfin { access_token, .. }) if access_token == "t"));
    }
}
