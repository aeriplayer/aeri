//! The end that asks.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use super::{RemoteCommand, Request, Response, VERSION, line_of};
use crate::lock::beside;

/// Why a command did not reach the running aeri, or was refused by it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RemoteError {
    /// No aeri is listening for this database.
    #[error("no aeri is running; start `aeri-gui` or `aeri play` first")]
    NotRunning(#[source] io::Error),

    /// The socket is there and cannot be used, or the connection broke.
    #[error("cannot talk to the running aeri over {}", .socket.display())]
    Socket {
        /// `<database>.sock`.
        socket: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },

    /// The running aeri's answer, saying why it did not do it.
    #[error("{0}")]
    Refused(String),
}

/// Tells the aeri that has `database` open to do `command`, and waits until it has.
///
/// # Errors
///
/// [`RemoteError::NotRunning`] when none is listening, [`RemoteError::Socket`] when the socket
/// fails, as when the running aeri quits before it answers, and [`RemoteError::Refused`] when
/// the running aeri did not do it.
pub fn send_command(database: &Path, command: RemoteCommand) -> Result<(), RemoteError> {
    let socket = beside(database, ".sock");
    let stream = UnixStream::connect(&socket).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            RemoteError::NotRunning(source)
        }
        _ => RemoteError::Socket {
            socket: socket.clone(),
            source,
        },
    })?;
    match exchange(&stream, command) {
        Ok(Response::Done) => Ok(()),
        Ok(Response::Failed(why)) => Err(RemoteError::Refused(why)),
        Err(source) => Err(RemoteError::Socket { socket, source }),
    }
}

fn exchange(mut stream: &UnixStream, command: RemoteCommand) -> io::Result<Response> {
    let request = Request {
        version: VERSION,
        command,
    };
    stream.write_all(&line_of(&request)?)?;
    let mut answer = Vec::new();
    BufReader::new(stream).read_until(b'\n', &mut answer)?;
    Ok(serde_json::from_slice(&answer)?)
}
