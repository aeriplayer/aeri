//! Keeping a panic on one file to that file.
//!
//! A parser that panics while a track is opened, decoded or sought makes that track's
//! [`DecodeError::Panicked`], so the playback thread skips it as it does any track that fails.
//! This is the playback thread's side only: nothing is caught in the audio callback.

use std::panic::{self, AssertUnwindSafe};
use std::time::Duration;

use aeri_core::{ReplayGain, StreamSpec};
use aeri_decode::{DecodeError, Decoder};

use crate::Opener;

/// `open`, with a panic in it or in the decoder it gives made into an error.
pub(crate) fn opener(open: Opener) -> Opener {
    Box::new(move |source| {
        caught(|| {
            open(source).map(|decoder| -> Box<dyn Decoder> { Box::new(Guarded::new(decoder)) })
        })
        .unwrap_or_else(|reason| Err(DecodeError::Panicked { reason }))
    })
}

/// Runs `work`, giving what it said if it panicked.
///
/// `AssertUnwindSafe` holds for what this module runs. An opener keeps nothing between files.
/// A decoder that panicked is only dropped, and the playback thread changes nothing
/// of its own until the decoder has answered.
fn caught<T>(work: impl FnOnce() -> T) -> Result<T, Box<str>> {
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("it gave no reason")
            .into()
    })
}

/// A decoder that is not asked for anything more once it has panicked, since the panic may
/// have left it half-changed.
struct Guarded {
    // Asked once, so they can be answered after a fault.
    spec: StreamSpec,
    duration: Option<Duration>,
    replay_gain: ReplayGain,
    decoder: Box<dyn Decoder>,
    /// What the panic said.
    fault: Option<Box<str>>,
}

impl Guarded {
    fn new(decoder: Box<dyn Decoder>) -> Self {
        Self {
            spec: decoder.spec(),
            duration: decoder.duration(),
            replay_gain: decoder.replay_gain(),
            decoder,
            fault: None,
        }
    }

    fn intact(&self) -> Result<(), DecodeError> {
        self.fault.as_ref().map_or(Ok(()), |reason| {
            Err(DecodeError::Panicked {
                reason: reason.clone(),
            })
        })
    }
}

impl Decoder for Guarded {
    fn spec(&self) -> StreamSpec {
        self.spec
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
    }

    fn replay_gain(&self) -> ReplayGain {
        self.replay_gain
    }

    fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
        self.intact()?;
        caught(|| self.decoder.next_block()).unwrap_or_else(|reason| {
            self.fault = Some(reason.clone());
            Err(DecodeError::Panicked { reason })
        })
    }

    fn seek(&mut self, to: Duration) -> Result<Duration, DecodeError> {
        self.intact()?;
        caught(|| self.decoder.seek(to)).unwrap_or_else(|reason| {
            self.fault = Some(reason.clone());
            Err(DecodeError::Panicked { reason })
        })
    }
}

#[cfg(test)]
mod tests {
    use aeri_core::{Channels, SampleRate, Source};

    use super::*;

    /// Panics the first time it is asked for audio or to seek, and would work after that.
    struct FaultsOnce {
        faulted: bool,
        block: [f32; 2],
    }

    impl FaultsOnce {
        fn fault(&mut self) {
            let faulted_before = std::mem::replace(&mut self.faulted, true);
            assert!(faulted_before, "fault number {}", 1);
        }
    }

    fn stereo() -> StreamSpec {
        StreamSpec {
            sample_rate: SampleRate::new(44_100).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        }
    }

    impl Decoder for FaultsOnce {
        fn spec(&self) -> StreamSpec {
            stereo()
        }

        fn duration(&self) -> Option<Duration> {
            Some(Duration::from_secs(1))
        }

        fn replay_gain(&self) -> ReplayGain {
            ReplayGain::default()
        }

        fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
            self.fault();
            Ok(Some(&self.block))
        }

        fn seek(&mut self, to: Duration) -> Result<Duration, DecodeError> {
            self.fault();
            Ok(to)
        }
    }

    fn guarded() -> Box<dyn Decoder> {
        let open = opener(Box::new(|_| {
            Ok(Box::new(FaultsOnce {
                faulted: false,
                block: [0.0; 2],
            }))
        }));
        open(&Source::File("a.flac".into())).expect("it opens")
    }

    fn reason(error: DecodeError) -> String {
        match error {
            DecodeError::Panicked { reason } => reason.into(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn after_a_panic_the_decoder_is_not_asked_again() {
        let mut decoder = guarded();

        let first = decoder.next_block().map(drop).expect_err("it panics");
        let block = decoder.next_block().map(drop).expect_err("it stays failed");
        let seek = decoder.seek(Duration::ZERO).expect_err("it stays failed");

        for error in [first, block, seek] {
            assert_eq!(reason(error), "fault number 1");
        }
        assert_eq!(decoder.spec(), stereo());
        assert_eq!(decoder.duration(), Some(Duration::from_secs(1)));
    }

    #[test]
    fn a_panic_while_seeking_stops_decoding_too() {
        let mut decoder = guarded();

        decoder.seek(Duration::ZERO).expect_err("it panics");

        decoder.next_block().map(drop).expect_err("it stays failed");
    }
}
