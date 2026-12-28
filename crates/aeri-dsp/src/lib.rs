//! The DSP chain between the decoder and the sink.
//!
//! A [`DspNode`] processes interleaved `f32` frames in place and never changes the stream
//! spec. A [`Chain`] runs nodes in order over pieces of at most [`BLOCK_FRAMES`] frames, and a
//! [`Registry`] builds a chain from node ids.

mod chain;
mod error;
mod gain;
mod node;
mod nodes;
#[cfg(test)]
mod recorder;
mod registry;

pub use chain::{BLOCK_FRAMES, Chain};
pub use error::DspError;
pub use node::{Control, DspNode, TrackStart};
pub use nodes::{MIX_CHAIN, REPLAYGAIN, TRACK_CHAIN, VOLUME};
pub use registry::{NodeConstructor, Registry};
