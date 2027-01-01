//! Playback domain types shared across aeri: the shape of a PCM stream, the track being
//! played, the state the engine publishes, the gain applied on the way out, the stamp of a
//! file as it was read, the changes planned to files, the conversion of one by a program, the
//! jobs that are running, the guard that keeps a panic on one file to that file, and text made
//! safe for a terminal.
//!
//! This crate depends on no other workspace crate. Tags are an open, multi-value map; playlists and the queue live in `aeri-player`.

mod caught;
mod change;
mod convert;
mod fold;
mod job;
mod moves;
mod order;
mod playback;
mod printable;
mod replay_gain;
mod stamp;
mod stream;
mod tags;
mod track;
mod volume;

pub use caught::caught;
pub use change::{
    Change, ChangeSet, DuplicatePathError, FieldChange, FileChange, FolderNote, KeepReason,
    StayReason, StayingFile, TagChange, Tally,
};
pub use convert::{Conversion, Converter, ConverterError};
pub use fold::{fold, name_key, nfc};
pub use job::{Job, JobId, JobKind, Stopper};
pub use moves::Moves;
pub use order::PlaybackOrder;
pub use playback::{PlaybackState, Transport};
pub use printable::Printable;
pub use replay_gain::{ReplayGain, ReplayGainMode, parse_gain, parse_peak};
pub use stamp::FileStamp;
pub use stream::{Channels, SampleRate, StreamSpec, ZeroChannelsError, ZeroSampleRateError};
pub use tags::{FieldName, Keyed, Tags};
pub use track::{AudioProperties, Codec, Plays, Source, Track};
pub use volume::Volume;
