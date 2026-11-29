//! Playback domain types shared across aeri: the shape of a PCM stream, the track being
//! played, the state the engine publishes, and the gain applied on the way out.
//!
//! This crate depends on no other workspace crate. Tags are an open, multi-value map (ADR 0009,
//! ADR 0031); playlists and the queue live in `aeri-player` (ADR 0005).

mod fold;
mod order;
mod playback;
mod replay_gain;
mod stream;
mod tags;
mod track;
mod volume;

pub use fold::fold;
pub use order::PlaybackOrder;
pub use playback::{PlaybackState, Transport};
pub use replay_gain::{ReplayGain, ReplayGainMode};
pub use stream::{Channels, SampleRate, StreamSpec, ZeroChannelsError, ZeroSampleRateError};
pub use tags::{FieldName, Keyed, Tags};
pub use track::{AudioProperties, Codec, Source, Track};
pub use volume::Volume;
