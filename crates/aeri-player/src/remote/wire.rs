//! How a request and an answer are written. The types of `aeri-core` in them go as plain ones
//! and are read back here, so that only what they can hold gets further.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aeri_core::{PlaybackOrder, ReplayGainMode, Volume};
use serde::{Deserialize, Serialize};

use super::{
    BringForward, Heard, RemoteCommand, RemotePlay, RemoteRequest, RemoteStatus, VolumeChange,
};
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
    Play {
        paths: Vec<WirePath>,
        /// [`PlaybackOrder::name`].
        order: Option<String>,
        /// The linear gain.
        volume: Option<f32>,
        /// [`ReplayGainMode::name`].
        replay_gain: Option<String>,
        format: String,
        escape_values: bool,
    },
    Queue(Vec<WirePath>),
    Forward(Vec<String>),
}

/// A path as it is written: text where it is UTF-8, and its bytes where it is not, so that it
/// arrives unchanged.
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum WirePath {
    Text(String),
    Bytes(Vec<u8>),
}

impl From<&Path> for WirePath {
    fn from(path: &Path) -> Self {
        path.to_str().map_or_else(
            || Self::Bytes(path.as_os_str().as_bytes().to_vec()),
            |text| Self::Text(text.to_owned()),
        )
    }
}

impl From<WirePath> for PathBuf {
    fn from(path: WirePath) -> Self {
        match path {
            WirePath::Text(text) => text.into(),
            WirePath::Bytes(bytes) => OsString::from_vec(bytes).into(),
        }
    }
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
    #[error("`{0}` is no ReplayGain mode")]
    ReplayGain(String),
}

pub(super) fn order(name: String) -> Result<PlaybackOrder, Unknown> {
    PlaybackOrder::from_name(&name).ok_or(Unknown::Order(name))
}

fn replay_gain(name: String) -> Result<ReplayGainMode, Unknown> {
    ReplayGainMode::from_name(&name).ok_or(Unknown::ReplayGain(name))
}

fn paths(paths: &[PathBuf]) -> Vec<WirePath> {
    paths.iter().map(|path| path.as_path().into()).collect()
}

impl Command {
    /// [`RemoteRequest::Play`].
    pub(super) fn play(play: &RemotePlay) -> Self {
        Self::Play {
            paths: paths(&play.paths),
            order: play.order.map(|order| order.name().to_owned()),
            volume: play.volume.map(Volume::linear),
            replay_gain: play.replay_gain.map(|mode| mode.name().to_owned()),
            format: play.format.clone(),
            escape_values: play.escape_values,
        }
    }

    /// [`RemoteRequest::Queue`].
    pub(super) fn queue(queued: &[PathBuf]) -> Self {
        Self::Queue(paths(queued))
    }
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
            Command::Play {
                paths,
                order: named,
                volume: gain,
                replay_gain: mode,
                format,
                escape_values,
            } => {
                return Ok(Self::Play(RemotePlay {
                    paths: paths.into_iter().map(PathBuf::from).collect(),
                    order: named.map(order).transpose()?,
                    volume: gain.map(volume).transpose()?,
                    replay_gain: mode.map(replay_gain).transpose()?,
                    format,
                    escape_values,
                }));
            }
            Command::Queue(paths) => {
                return Ok(Self::Queue(paths.into_iter().map(PathBuf::from).collect()));
            }
            Command::Forward(problems) => {
                return Ok(Self::BringForward(BringForward { problems }));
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

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn a_path_that_is_not_utf8_is_read_as_it_was_written() {
        let odd = PathBuf::from(OsStr::from_bytes(b"/music/odd\xff\n.flac"));
        let plain = PathBuf::from("/music/plain.flac");

        let line = serde_json::to_vec(&Command::queue(&[odd.clone(), plain.clone()]))
            .expect("it is written");
        let read: Command = serde_json::from_slice(&line).expect("it is read");

        assert_eq!(
            RemoteRequest::try_from(read).expect("it is a request"),
            RemoteRequest::Queue(vec![odd, plain])
        );
    }
}
