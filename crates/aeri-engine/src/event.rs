//! What the engine tells its owner, on an unbounded channel the owner provides, so the playback
//! thread never waits for it.
//!
//! - `TookNext`: the slot was taken because the current decoder ran out, up to a ring's length
//!   before the change is heard.
//! - `NowPlaying`: a track reached through the slot is now the one heard.
//! - `Failed`: a track could not be opened, or failed while decoding, and was skipped.
//! - `Heard`: a track is no longer heard, with how much of it was. It follows the `NowPlaying`,
//!   `Ended` or `OutputFailed` it came with only where those are sent after it.
//! - `Ended`: playback ran out of audio. An explicit `stop` sends nothing.
//! - `OutputFailed`: the output could not be used any further, and playback stopped. It says
//!   what was being heard, and how far in, which the state no longer does.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aeri_core::Track;

/// Something that happened in the engine and must not be missed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum EngineEvent {
    /// The engine took the next slot and is decoding this track. The slot is empty.
    ///
    /// This fires when the current decoder is exhausted, up to a ring's length before the
    /// change is heard, so the owner can refill the slot in time. A later `set_next` fills
    /// the slot for the track after this one.
    TookNext(Arc<Track>),
    /// A track reached by taking the slot is now the one being heard.
    ///
    /// `play` emits none: its reply says the track started.
    NowPlaying(Arc<Track>),
    /// A track could not be opened or failed while decoding, and was skipped.
    ///
    /// A slot track that cannot be opened is reported when it is set, and the slot stays empty:
    /// the current track plays on, and the owner can offer another one.
    Failed(Arc<Track>),
    /// A track is no longer heard: it played to its end, was skipped or stopped, the output
    /// failed, or the engine is shutting down. Sent once for each hearing, and not for a track
    /// none of which reached the output.
    Heard {
        /// The track, as it was given to the engine.
        track: Arc<Track>,
        /// How much of its audio reached the output. Time paused and parts a seek skipped are
        /// not in it; parts heard again after a seek back are in it twice.
        heard: Duration,
        /// When its first audio reached the output.
        began: SystemTime,
    },
    /// The current track ended with the slot empty, and playback stopped. An explicit `stop`
    /// emits nothing.
    ///
    /// The state already reads stopped when this arrives.
    Ended,
    /// The output failed, for instance because its device went away, and playback stopped. The
    /// slot is empty.
    ///
    /// This is not [`Ended`](Self::Ended): the owner must not continue with another track
    /// until the user asks. The next `play` opens the default output of that moment. The
    /// state already reads stopped when this arrives, so the event says where playback was.
    OutputFailed {
        /// The track to continue with: the one being heard, which is the one before the
        /// decoder's while a change is still on its way through the output. A track heard to
        /// its end gives way to the one already taken to follow it.
        track: Arc<Track>,
        /// How far into it had been heard. `None` when it had been heard to its end with
        /// nothing taken to follow.
        at: Option<Duration>,
    },
}
