//! How one `aeri` tells a running one what to do.
//!
//! The running one holds a [`Listener`] on a Unix socket, `<database>.sock`, that only its
//! user's account can connect to. A connection carries one request and one answer, each a line
//! of JSON. They are private to aeri: both ends must be the same version.

mod client;
mod hand_over;
mod listener;
mod wire;

use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use aeri_core::{PlaybackOrder, ReplayGainMode, Volume};
use serde::{Deserialize, Serialize};

use crate::state::Seek;

pub use client::{
    Front, RemoteError, RemoteOpened, remote_bring_forward, remote_play, remote_queue,
    remote_reach, remote_status, send_command,
};
pub use hand_over::{HandOverError, Reached, open_or_hand_over};
pub use listener::{ListenError, Listener};

/// What a running `aeri` can be told to do, each as the [`Player`](crate::Player) method it
/// stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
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
    /// [`Player::seek`](crate::Player::seek).
    Seek(Seek),
    /// [`Player::set_volume`](crate::Player::set_volume), or
    /// [`Player::step_volume`](crate::Player::step_volume) for a step.
    Volume(VolumeChange),
    /// [`Player::set_order`](crate::Player::set_order).
    Order(PlaybackOrder),
}

/// How a [`RemoteCommand::Volume`] changes the volume.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VolumeChange {
    /// To this volume.
    To(Volume),
    /// Up by [`VOLUME_STEP_DB`](crate::VOLUME_STEP_DB), as [`step_volume`](crate::step_volume)
    /// does.
    Up,
    /// Down by the same.
    Down,
}

/// What one request asks.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RemoteRequest {
    /// To do this.
    Do(RemoteCommand),
    /// To say what it is doing, as [`remote_status`] asks.
    Status {
        /// How to name the track heard, as [`Format::parse`](aeri_script::Format::parse)
        /// reads it.
        format: String,
        /// Whether to escape the control characters of the track's values.
        escape_values: bool,
    },
    /// To open files and play them, or to resume, as [`remote_play`] asks.
    Play(RemotePlay),
    /// To add files to the end of the queue, as [`remote_queue`] asks.
    Queue(Vec<PathBuf>),
    /// To bring its window forward, as [`remote_bring_forward`] asks.
    BringForward(BringForward),
}

/// What the frontend of a [`Listener`] with a window is told: to bring it forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BringForward {
    /// What the sender could not get opened, to say in the window, a line each.
    pub problems: Vec<String>,
}

/// What `aeri play` asks of a running `aeri`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemotePlay {
    /// What to open, as [`Player::play_paths`](crate::Player::play_paths) does. With none, it
    /// resumes.
    pub paths: Vec<PathBuf>,
    /// The order to set first.
    pub order: Option<PlaybackOrder>,
    /// The volume to set first.
    pub volume: Option<Volume>,
    /// The `ReplayGain` mode to set first.
    pub replay_gain: Option<ReplayGainMode>,
    /// How to name the track that starts, as [`Format::parse`](aeri_script::Format::parse)
    /// reads it.
    pub format: String,
    /// Whether to escape the control characters of the track's values.
    pub escape_values: bool,
}

/// What a running `aeri` is doing.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RemoteStatus {
    /// The track loaded, or `None` when it is stopped.
    pub heard: Option<Heard>,
    /// Where the current entry is in its playlist, as [`place`](crate::place) says.
    pub place: Option<(usize, usize)>,
    /// How the playlist is played through.
    pub order: PlaybackOrder,
    /// The output volume.
    pub volume: Volume,
    /// Whether playback stops when the current entry ends.
    pub stop_after_current: bool,
}

/// The track a [`RemoteStatus`] has loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Heard {
    /// The track, rendered by the format asked for.
    pub track: String,
    /// Whether it is paused. When it is not, it plays.
    pub paused: bool,
    /// How far into the track it is.
    pub position: Duration,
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
    command: wire::Command,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Response {
    Done,
    Failed(String),
    Status(wire::Report),
    /// What came of opening files: what was left out, and then the track that started, if one
    /// is named, or why nothing was done.
    Opened {
        left_out: Vec<String>,
        outcome: Result<Option<String>, String>,
    },
    /// What is wrong with the format asked for, and the bytes of it that it is wrong at.
    BadFormat {
        span: Range<usize>,
        why: String,
    },
    /// There is no window to bring forward.
    NoWindow,
}

/// Reads the request a [`Listener`] was sent. It is public for the fuzz target.
///
/// # Errors
///
/// [`BadRequest::Unreadable`] when `line` is no request, [`BadRequest::OtherVersion`] when
/// another version of aeri sent it.
pub fn read_request(line: &[u8]) -> Result<RemoteRequest, BadRequest> {
    let Envelope { version } = serde_json::from_slice(line)?;
    if version != VERSION {
        return Err(BadRequest::OtherVersion { theirs: version });
    }
    let request = serde_json::from_slice::<Request<'_>>(line)?;
    RemoteRequest::try_from(request.command)
        .map_err(serde::de::Error::custom)
        .map_err(BadRequest::Unreadable)
}

/// `message` as the one line it is sent as.
fn line_of(message: &impl Serialize) -> std::io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(line)
}
