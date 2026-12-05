//! SSH access, through the small root helper that Wavelet OS provides
//! (`os/meta-wavelet/recipes-wavelet/wavelet-ssh`). Elsewhere there is none and
//! the settings don't offer SSH. Calls block, so run them off the UI thread.

use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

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
    let failed = |_| "Couldn't change SSH access.".to_owned();
    let mut socket = UnixStream::connect(SOCKET).map_err(failed)?;
    socket.set_read_timeout(Some(Duration::from_secs(20))).map_err(failed)?;
    socket.write_all(request.as_bytes()).map_err(failed)?;
    socket.shutdown(Shutdown::Write).map_err(failed)?;
    let mut answer = String::new();
    socket.read_to_string(&mut answer).map_err(failed)?;
    parse(&answer)
}

fn parse(answer: &str) -> Result<State, String> {
    match answer.trim() {
        "on" => Ok(State::On),
        "off" => Ok(State::Off),
        "unset" => Ok(State::Unset),
        other => Err(other.strip_prefix("error ").unwrap_or("Couldn't change SSH access.").to_owned()),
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
        assert_eq!(parse("on\n"), Ok(State::On));
        assert_eq!(parse("unset\n"), Ok(State::Unset));
        assert_eq!(parse("error Set an SSH password first.\n"), Err("Set an SSH password first.".into()));
        assert!(parse("").is_err());
        assert!(set_password("short").is_err());
    }
}
