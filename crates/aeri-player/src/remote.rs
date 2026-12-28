//! How one `aeri` tells a running one what to do.
//!
//! The running one holds a [`Listener`] on a Unix socket, `<database>.sock`, that only its
//! user's account can connect to. A connection carries one request and one answer, each a line
//! of JSON. They are private to aeri: both ends must be the same version.

mod client;
mod listener;

use serde::{Deserialize, Serialize};

pub use client::{RemoteError, send_command};
pub use listener::{ListenError, Listener};

/// What a running `aeri` can be told to do, each as the [`Player`](crate::Player) method it
/// stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum RemoteCommand {
    /// [`Player::pause`](crate::Player::pause).
    Pause,
    /// [`Player::toggle_pause`](crate::Player::toggle_pause).
    Toggle,
    /// [`Player::stop`](crate::Player::stop).
    Stop,
    /// [`Player::next`](crate::Player::next).
    Next,
    /// [`Player::previous`](crate::Player::previous).
    Previous,
}

/// Why a request was not acted on. It is what the sender is told.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BadRequest {
    /// What was sent is no request.
    #[error("that is not an aeri request: {0}")]
    Unreadable(#[from] serde_json::Error),

    /// The sender is another version of aeri.
    #[error(
        "the running aeri is version {VERSION} and this one is {theirs}; restart the running aeri"
    )]
    OtherVersion {
        /// The sender's version.
        theirs: String,
    },
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Read first and by itself, so that another version is told so whatever else it sent.
#[derive(Deserialize)]
struct Envelope {
    version: String,
}

#[derive(Serialize, Deserialize)]
struct Request<'a> {
    version: &'a str,
    command: RemoteCommand,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Response {
    Done,
    Failed(String),
}

/// Reads the request a [`Listener`] was sent. It is public for the fuzz target.
///
/// # Errors
///
/// [`BadRequest::Unreadable`] when `line` is no request, [`BadRequest::OtherVersion`] when
/// another version of aeri sent it.
pub fn read_request(line: &[u8]) -> Result<RemoteCommand, BadRequest> {
    let Envelope { version } = serde_json::from_slice(line)?;
    if version != VERSION {
        return Err(BadRequest::OtherVersion { theirs: version });
    }
    Ok(serde_json::from_slice::<Request<'_>>(line)?.command)
}

/// `message` as the one line it is sent as.
fn line_of(message: &impl Serialize) -> std::io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(line)
}
