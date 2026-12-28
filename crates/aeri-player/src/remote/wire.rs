//! How a request and an answer are written. The types of `aeri-core` in them go as plain ones
//! and are read back here, so that only what they can hold gets further.

use std::time::Duration;

use aeri_core::{PlaybackOrder, Volume};
use serde::{Deserialize, Serialize};

use super::{Heard, RemoteCommand, RemoteRequest, RemoteStatus, VolumeChange};
use crate::state::Seek;

/// A [`RemoteRequest`] as it is written.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Command {
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    Seek(Seek),
    Volume(Level),
    /// [`PlaybackOrder::name`].
    Order(String),
    Status {
        format: String,
        escape_values: bool,
    },
}

/// A [`RemoteStatus`] as it is written.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Report {
    heard: Option<Loaded>,
    place: Option<(usize, usize)>,
    /// [`PlaybackOrder::name`].
    order: String,
    /// The linear gain.
    volume: f32,
    stop_after_current: bool,
}

/// A [`Heard`] as it is written.
#[derive(Debug, Serialize, Deserialize)]
struct Loaded {
    track: String,
    paused: bool,
    position: Duration,
}

/// A [`VolumeChange`] as it is written.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Level {
    /// The linear gain: silence has no number of decibels that JSON can hold.
    To(f32),
    Up,
    Down,
}

/// A request or answer that holds what `aeri-core` has no value for.
#[derive(Debug, thiserror::Error)]
pub(super) enum Unknown {
    #[error("`{0}` is no playback order")]
    Order(String),
    #[error("{0} is not a volume")]
    Volume(f32),
}

pub(super) fn order(name: String) -> Result<PlaybackOrder, Unknown> {
    PlaybackOrder::from_name(&name).ok_or(Unknown::Order(name))
}

pub(super) fn volume(gain: f32) -> Result<Volume, Unknown> {
    Volume::from_linear(gain).ok_or(Unknown::Volume(gain))
}

impl From<RemoteCommand> for Command {
    fn from(command: RemoteCommand) -> Self {
        match command {
            RemoteCommand::Pause => Self::Pause,
            RemoteCommand::Toggle => Self::Toggle,
            RemoteCommand::Stop => Self::Stop,
            RemoteCommand::Next => Self::Next,
            RemoteCommand::Previous => Self::Previous,
            RemoteCommand::Seek(seek) => Self::Seek(seek),
            RemoteCommand::Volume(change) => Self::Volume(match change {
                VolumeChange::To(volume) => Level::To(volume.linear()),
                VolumeChange::Up => Level::Up,
                VolumeChange::Down => Level::Down,
            }),
            RemoteCommand::Order(order) => Self::Order(order.name().to_owned()),
        }
    }
}

impl TryFrom<Command> for RemoteRequest {
    type Error = Unknown;

    fn try_from(command: Command) -> Result<Self, Unknown> {
        Ok(Self::Do(match command {
            Command::Pause => RemoteCommand::Pause,
            Command::Toggle => RemoteCommand::Toggle,
            Command::Stop => RemoteCommand::Stop,
            Command::Next => RemoteCommand::Next,
            Command::Previous => RemoteCommand::Previous,
            Command::Seek(seek) => RemoteCommand::Seek(seek),
            Command::Volume(level) => RemoteCommand::Volume(match level {
                Level::To(gain) => VolumeChange::To(volume(gain)?),
                Level::Up => VolumeChange::Up,
                Level::Down => VolumeChange::Down,
            }),
            Command::Order(name) => RemoteCommand::Order(order(name)?),
            Command::Status {
                format,
                escape_values,
            } => {
                return Ok(Self::Status {
                    format,
                    escape_values,
                });
            }
        }))
    }
}

impl From<RemoteStatus> for Report {
    fn from(status: RemoteStatus) -> Self {
        Self {
            heard: status.heard.map(|heard| Loaded {
                track: heard.track,
                paused: heard.paused,
                position: heard.position,
            }),
            place: status.place,
            order: status.order.name().to_owned(),
            volume: status.volume.linear(),
            stop_after_current: status.stop_after_current,
        }
    }
}

impl TryFrom<Report> for RemoteStatus {
    type Error = Unknown;

    fn try_from(report: Report) -> Result<Self, Unknown> {
        Ok(Self {
            heard: report.heard.map(|heard| Heard {
                track: heard.track,
                paused: heard.paused,
                position: heard.position,
            }),
            place: report.place,
            order: order(report.order)?,
            volume: volume(report.volume)?,
            stop_after_current: report.stop_after_current,
        })
    }
}
