//! Playback domain types shared across aeri: the shape of a PCM stream, the track being
//! played, the state the engine publishes, the gain applied on the way out, and the stamp of
//! a file as it was read.
//!
//! This crate depends on no other workspace crate. Tags are an open, multi-value map; playlists and the queue live in `aeri-player`.

mod fold;
mod order;
mod playback;
mod replay_gain;
mod stamp;
mod stream;
mod tags;
mod track;
mod volume;

pub use fold::fold;
pub use order::PlaybackOrder;
pub use playback::{PlaybackState, Transport};
pub use replay_gain::{ReplayGain, ReplayGainMode};
pub use stamp::FileStamp;
pub use stream::{Channels, SampleRate, StreamSpec, ZeroChannelsError, ZeroSampleRateError};
pub use tags::{FieldName, Keyed, Tags};
pub use track::{AudioProperties, Codec, Source, Track};
pub use volume::Volume;
