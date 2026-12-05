//! Software updates, through `os/meta-wavelet/recipes-wavelet/wavelet-update`.

use std::{path::Path, time::Duration};

use crate::helper;

const SOCKET: &str = "/run/wavelet-update.sock";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Channel {
    /// Releases of the main branch, from GitHub.
    #[default]
    Main,
    /// Only what `os/deploy.sh` sends.
    SelfDeployed,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Main => "Main",
            Channel::SelfDeployed => "Self-Deployed",
        }
    }
}

pub fn available() -> bool {
    Path::new(SOCKET).exists()
}

fn ask(request: &str) -> Result<String, String> {
    helper::ask(SOCKET, request, Duration::from_secs(660))
}

fn parse_channel(answer: &str) -> Result<Channel, String> {
    match answer {
        "channel main" => Ok(Channel::Main),
        "channel self" => Ok(Channel::SelfDeployed),
        _ => Err("Couldn't read the update channel.".into()),
    }
}

pub fn channel() -> Result<Channel, String> {
    parse_channel(&ask("status\n")?)
}

pub fn set_channel(channel: Channel) -> Result<Channel, String> {
    let name = if channel == Channel::Main { "main" } else { "self" };
    parse_channel(&ask(&format!("channel {name}\n"))?)
}

fn parse_check(answer: &str) -> Result<Option<String>, String> {
    match answer {
        "current" => Ok(None),
        _ => answer.strip_prefix("available ").map(|v| Some(v.to_owned())).ok_or("Couldn't check for updates.".into()),
    }
}

/// The version that can be installed, if it isn't the one here.
pub fn check() -> Result<Option<String>, String> {
    parse_check(&ask("check\n")?)
}

/// Downloads and installs. Wavelet restarts shortly after this returns.
pub fn install() -> Result<(), String> {
    match ask("install\n")?.as_str() {
        "installing" | "current" => Ok(()),
        _ => Err("Couldn't install the update.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_helpers_answers() {
        assert_eq!(parse_channel("channel self"), Ok(Channel::SelfDeployed));
        assert_eq!(parse_check("current"), Ok(None));
        assert_eq!(parse_check("available v0.2.0"), Ok(Some("v0.2.0".into())));
        assert!(parse_check("nonsense").is_err());
        assert_eq!(helper::reply("error No key.\n"), Err("No key.".into()));
    }
}
