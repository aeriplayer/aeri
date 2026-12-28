//! The fade in after a seek or a start part-way. The engine makes it, not the sink, because only
//! the engine knows that such audio is not the start of a track.

use std::num::NonZeroU64;
use std::time::Duration;

use aeri_core::SampleRate;

/// The gain is applied in steps of 1/32768, each of which an `f32` holds exactly.
const UNITY: u16 = 1 << 15;

/// A linear rise from silence to full level over the first frames it is given.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FadeIn {
    done: u64,
    frames: NonZeroU64,
}

impl FadeIn {
    /// A fade lasting `length` at `rate`; `None` when that is not one frame.
    pub(crate) fn new(length: Duration, rate: SampleRate) -> Option<Self> {
        let frames = length.as_micros() * u128::from(rate.get()) / 1_000_000;
        let frames = NonZeroU64::new(u64::try_from(frames).ok()?)?;
        Some(Self { done: 0, frames })
    }

    /// Scales the next frames of `channels` samples each. Those past the fade are untouched.
    pub(crate) fn apply(&mut self, block: &mut [f32], channels: usize) {
        for (number, frame) in (self.done + 1..=self.frames.get()).zip(block.chunks_mut(channels)) {
            let steps = number.saturating_mul(u64::from(UNITY)) / self.frames;
            let gain = f32::from(u16::try_from(steps).unwrap_or(UNITY)) / f32::from(UNITY);
            for sample in frame {
                *sample *= gain;
            }
            self.done = number;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fade(millis: u64) -> Option<FadeIn> {
        FadeIn::new(
            Duration::from_millis(millis),
            SampleRate::new(1_000).expect("non-zero"),
        )
    }

    #[test]
    fn a_fade_runs_on_from_one_block_to_the_next_and_then_leaves_audio_untouched() {
        let mut fade = fade(4).expect("four frames");
        let mut first = [1.0; 6];
        let mut second = [1.0; 6];

        fade.apply(&mut first, 2);
        fade.apply(&mut second, 2);

        assert_eq!(first, [0.25, 0.25, 0.5, 0.5, 0.75, 0.75]);
        assert_eq!(second, [1.0; 6]);
    }

    #[test]
    fn a_fade_of_no_length_is_none() {
        assert!(fade(0).is_none());
    }
}
