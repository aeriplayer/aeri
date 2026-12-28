//! The end that asks.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::ops::Range;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use super::{RemoteCommand, RemotePlay, RemoteStatus, Request, Response, VERSION, line_of, wire};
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

    /// A path to send is not one.
    #[error("cannot tell where `{}` is", .path.display())]
    Path {
        /// The path, as it was given.
        path: PathBuf,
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

/// What a running aeri made of files it was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RemoteOpened {
    /// What was left out of what was named, and why, a line each.
    pub left_out: Vec<String>,
    /// The track that started, rendered by the format asked for and `None` when none is named,
    /// or why nothing was done.
    pub outcome: Result<Option<String>, String>,
}

/// Asks the aeri that has `database` open to open and play what `play` names, or with no paths
/// to resume, and waits until it has. A relative path is taken from the current directory.
///
/// # Errors
///
/// As [`remote_status`], and [`RemoteError::Path`] for a path that is empty or relative with no
/// current directory.
pub fn remote_play(database: &Path, play: &RemotePlay) -> Result<RemoteOpened, RemoteError> {
    let play = RemotePlay {
        paths: whole(&play.paths)?,
        ..play.clone()
    };
    opened(database, wire::Command::play(&play))
}

/// Asks the aeri that has `database` open to add the files of `paths` to the end of its queue,
/// and waits until it has. A relative path is taken from the current directory.
///
/// # Errors
///
/// As [`send_command`], and [`RemoteError::Path`] as [`remote_play`].
pub fn remote_queue(database: &Path, paths: &[PathBuf]) -> Result<RemoteOpened, RemoteError> {
    opened(database, wire::Command::queue(&whole(paths)?))
}

/// Whether the running aeri had a window to bring forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    /// It was told to bring its window forward.
    Brought,
    /// It has none, as `aeri play` in a terminal.
    NoWindow,
}

/// Asks the aeri that has `database` open to bring its window forward and to say `problems` in
/// it. With no window, nothing is done.
///
/// # Errors
///
/// As [`send_command`].
pub fn remote_bring_forward(database: &Path, problems: &[String]) -> Result<Front, RemoteError> {
    let (socket, response) = ask(database, wire::Command::Forward(problems.to_vec()))?;
    match response {
        Response::Done => Ok(Front::Brought),
        Response::NoWindow => Ok(Front::NoWindow),
        other => Err(not_the_answer(socket, other)),
    }
}

/// Whether an aeri is listening for `database`.
///
/// # Errors
///
/// [`RemoteError::NotRunning`] when none is, [`RemoteError::Socket`] when the socket cannot be
/// used.
pub fn remote_reach(database: &Path) -> Result<(), RemoteError> {
    // Closed with nothing sent, which the listener passes over.
    connect(&beside(database, ".sock")).map(drop)
}

/// `paths` as they are from any directory.
fn whole(paths: &[PathBuf]) -> Result<Vec<PathBuf>, RemoteError> {
    paths
        .iter()
        .map(|path| {
            std::path::absolute(path).map_err(|source| RemoteError::Path {
                path: path.clone(),
                source,
            })
        })
        .collect()
}

fn opened(database: &Path, command: wire::Command) -> Result<RemoteOpened, RemoteError> {
    let (socket, response) = ask(database, command)?;
    match response {
        Response::Opened { left_out, outcome } => Ok(RemoteOpened { left_out, outcome }),
        other => Err(not_the_answer(socket, other)),
    }
}

/// Why `response` is not what was asked for.
fn not_the_answer(socket: PathBuf, response: Response) -> RemoteError {
    match response {
        Response::Failed(why) => RemoteError::Refused(why),
        Response::BadFormat { span, why } => RemoteError::BadFormat { span, why },
        Response::Done | Response::Status(_) | Response::Opened { .. } | Response::NoWindow => {
            RemoteError::Socket {
                socket,
                source: io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the running aeri answered something else",
                ),
            }
        }
    }
}

/// Sends `command` and reads the answer, with the socket it went through, to name in an error.
fn ask(database: &Path, command: wire::Command) -> Result<(PathBuf, Response), RemoteError> {
    let socket = beside(database, ".sock");
    let stream = connect(&socket)?;
    match exchange(&stream, command) {
        Ok(response) => Ok((socket, response)),
        Err(source) => Err(RemoteError::Socket { socket, source }),
    }
}

fn connect(socket: &Path) -> Result<UnixStream, RemoteError> {
    UnixStream::connect(socket).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            RemoteError::NotRunning(source)
        }
        _ => RemoteError::Socket {
            socket: socket.to_owned(),
            source,
        },
    })
}

fn exchange(mut stream: &UnixStream, command: wire::Command) -> io::Result<Response> {
    let request = Request {
        version: VERSION,
        command,
    };
    stream.write_all(&line_of(&request)?)?;
    let mut answer = Vec::new();
    if BufReader::new(stream).read_until(b'\n', &mut answer)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the running aeri closed the connection without answering",
        ));
    }
    Ok(serde_json::from_slice(&answer)?)
}
