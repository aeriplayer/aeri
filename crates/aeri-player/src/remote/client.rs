//! The end that asks.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::ops::Range;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use super::{RemoteCommand, RemoteStatus, Request, Response, VERSION, line_of, wire};
use crate::lock::beside;

/// Why a command did not reach the running aeri, or was refused by it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RemoteError {
    /// No aeri is listening for this database.
    #[error("no aeri is running; start `aeri-gui` or `aeri play` first")]
    NotRunning(#[source] io::Error),

    /// The socket is there and cannot be used, or the connection broke.
    #[error("cannot use the socket {}", .socket.display())]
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

    /// The running aeri cannot read the format it was asked to name the track with.
    #[error("{why} at bytes {}..{}", span.start, span.end)]
    BadFormat {
        /// The bytes of the format that are wrong.
        span: Range<usize>,
        /// What is wrong with them.
        why: String,
    },
}

/// Tells the aeri that has `database` open to do `command`, and waits until it has.
///
/// # Errors
///
/// [`RemoteError::NotRunning`] when none is listening, [`RemoteError::Socket`] when the socket
/// fails, as when the running aeri quits before it answers, and [`RemoteError::Refused`] when
/// the running aeri did not do it.
pub fn send_command(database: &Path, command: RemoteCommand) -> Result<(), RemoteError> {
    let (socket, response) = ask(database, command.into())?;
    match response {
        Response::Done => Ok(()),
        other => Err(not_the_answer(socket, other)),
    }
}

/// Asks the aeri that has `database` open what it is doing, naming the track heard by `format`,
/// which it reads with its own fallback table.
///
/// # Errors
///
/// As [`send_command`], and [`RemoteError::BadFormat`] when `format` does not parse.
pub fn remote_status(
    database: &Path,
    format: &str,
    escape_values: bool,
) -> Result<RemoteStatus, RemoteError> {
    let asked = wire::Command::Status {
        format: format.to_owned(),
        escape_values,
    };
    let (socket, response) = ask(database, asked)?;
    match response {
        Response::Status(report) => {
            report
                .try_into()
                .map_err(|unknown: wire::Unknown| RemoteError::Socket {
                    socket,
                    source: io::Error::new(io::ErrorKind::InvalidData, unknown),
                })
        }
        other => Err(not_the_answer(socket, other)),
    }
}

/// Why `response` is not what was asked for.
fn not_the_answer(socket: PathBuf, response: Response) -> RemoteError {
    match response {
        Response::Failed(why) => RemoteError::Refused(why),
        Response::BadFormat { span, why } => RemoteError::BadFormat { span, why },
        Response::Done | Response::Status(_) => RemoteError::Socket {
            socket,
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                "the running aeri answered something else",
            ),
        },
    }
}

/// Sends `command` and reads the answer, with the socket it went through, to name in an error.
fn ask(database: &Path, command: wire::Command) -> Result<(PathBuf, Response), RemoteError> {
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
        Ok(response) => Ok((socket, response)),
        Err(source) => Err(RemoteError::Socket { socket, source }),
    }
}

fn exchange(mut stream: &UnixStream, command: wire::Command) -> io::Result<Response> {
    let request = Request {
        version: VERSION,
        command,
    };
    stream.write_all(&line_of(&request)?)?;
    let mut answer = Vec::new();
    BufReader::new(stream).read_until(b'\n', &mut answer)?;
    Ok(serde_json::from_slice(&answer)?)
}
