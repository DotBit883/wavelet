//! Talking to the small root helpers that Wavelet OS provides: one request per
//! connection to a Unix socket. Elsewhere the sockets don't exist and the
//! settings don't offer what needs them. Calls block, so run them off the UI
//! thread.

use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    time::Duration,
};

/// Sends `request` and returns the answer, or the reason after "error ".
pub fn ask(socket: &str, request: &str, wait: Duration) -> Result<String, String> {
    let failed = |_| "The system didn't answer.".to_owned();
    let mut socket = UnixStream::connect(socket).map_err(failed)?;
    socket.set_read_timeout(Some(wait)).map_err(failed)?;
    socket.write_all(request.as_bytes()).map_err(failed)?;
    socket.shutdown(Shutdown::Write).map_err(failed)?;
    let mut answer = String::new();
    socket.read_to_string(&mut answer).map_err(failed)?;
    reply(&answer)
}

pub fn reply(answer: &str) -> Result<String, String> {
    match answer.trim() {
        "" => Err("The system didn't answer.".into()),
        answer => answer.strip_prefix("error ").map_or_else(|| Ok(answer.to_owned()), |why| Err(why.to_owned())),
    }
}
