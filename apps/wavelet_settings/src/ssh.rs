//! SSH access, through the small root helper that Wavelet OS provides
//! (`os/meta-wavelet/recipes-wavelet/wavelet-ssh`). Elsewhere there is none and
//! the settings don't offer SSH. Calls block, so run them off the UI thread.

use std::{path::Path, time::Duration};

use crate::helper;

const SOCKET: &str = "/run/wavelet-ssh.sock";
pub const USER: &str = "wavelet";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    /// No password has been set, so it can't be turned on.
    #[default]
    Unset,
    Off,
    On,
}

pub fn available() -> bool {
    Path::new(SOCKET).exists()
}

fn ask(request: &str) -> Result<State, String> {
    parse(&helper::ask(SOCKET, request, Duration::from_secs(20))?)
}

fn parse(answer: &str) -> Result<State, String> {
    match answer {
        "on" => Ok(State::On),
        "off" => Ok(State::Off),
        "unset" => Ok(State::Unset),
        _ => Err("Couldn't change SSH access.".into()),
    }
}

pub fn state() -> Result<State, String> {
    ask("status\n")
}

pub fn set_on(on: bool) -> Result<State, String> {
    ask(if on { "on\n" } else { "off\n" })
}

/// Sets the password and turns SSH on. Only the system keeps it.
pub fn set_password(password: &str) -> Result<State, String> {
    if password.chars().count() < 8 || password.contains(['\n', '\r']) {
        return Err("SSH passwords have at least 8 characters.".into());
    }
    ask(&format!("password\n{password}\n"))
}

/// Turns SSH off and removes the password.
pub fn forget() -> Result<State, String> {
    ask("forget\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_helpers_answers() {
        assert_eq!(parse("on"), Ok(State::On));
        assert_eq!(parse("unset"), Ok(State::Unset));
        assert!(parse("").is_err());
        assert!(set_password("short").is_err());
    }
}
