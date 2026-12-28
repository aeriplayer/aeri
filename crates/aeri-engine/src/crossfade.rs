//! The overlap of two tracks: equal power, so that the loudness stays level through the middle.

use std::f32::consts::FRAC_PI_2;
use std::num::NonZeroU64;

/// The curve is followed in steps of 1/32768 of the overlap, each of which an `f32` holds
/// exactly.
const WHOLE: u16 = 1 << 15;

/// Where a crossfade of so many frames has got to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Crossfade {
    done: u64,
    frames: NonZeroU64,
}

impl Crossfade {
    /// A crossfade over `frames` frames; `None` for none, which is a gapless change.
    pub(crate) fn new(frames: u64) -> Option<Self> {
        let frames = NonZeroU64::new(frames)?;
        Some(Self { done: 0, frames })
    }

    /// The frames still to be mixed.
    pub(crate) fn left(self) -> u64 {
        self.frames.get() - self.done
    }

    /// Mixes the next frames of `channels` samples each: `block` holds the track fading out and
    /// becomes the mix, and `incoming` is the track fading in. Where `incoming` is shorter, that
    /// track has ended and only the other one fades.
    pub(crate) fn mix(&mut self, block: &mut [f32], incoming: &[f32], channels: usize) {
        // Neither end of the curve is repeated by the audio on either side of the overlap.
        let steps = self.frames.get().saturating_add(1);
        let mut incoming = incoming.iter();
        for frame in block.chunks_mut(channels) {
            self.done = self.done.saturating_add(1).min(self.frames.get());
            let step = self.done.saturating_mul(u64::from(WHOLE)) / steps;
            let step = f32::from(u16::try_from(step).unwrap_or(WHOLE)) / f32::from(WHOLE);
            let (rise, fall) = (step * FRAC_PI_2).sin_cos();
            for sample in frame {
                let new = incoming.next().copied().unwrap_or(0.0);
                *sample = sample.mul_add(fall, new * rise);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_crossfade_of_no_frames_is_none() {
        assert!(Crossfade::new(0).is_none());
    }

    #[test]
    fn halfway_both_tracks_are_at_equal_power() {
        let mut fade = Crossfade::new(3).expect("three frames");
        let mut block = [1.0, 0.0, 0.0];
        let incoming = [0.0, 1.0, 0.0];

        fade.mix(&mut block, &incoming, 1);

        assert!(
            (block[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1.0e-6,
            "{block:?}"
        );
    }

    proptest! {
        #[test]
        fn any_split_into_blocks_gives_the_weighted_sum(
            frames in 1_u16..2_000,
            channels in 1_usize..4,
            piece in 1_usize..300,
        ) {
            let length = usize::from(frames) * channels;
            let mut block = vec![0.5; length];
            let incoming = vec![-0.25; length];
            let mut fade = Crossfade::new(u64::from(frames)).expect("some frames");

            for (out, new) in block.chunks_mut(piece * channels).zip(incoming.chunks(piece * channels)) {
                fade.mix(out, new, channels);
            }

            prop_assert_eq!(fade.left(), 0);
            for (number, mixed) in (1_u16..).zip(block.chunks(channels)) {
                let t = f32::from(number) / (f32::from(frames) + 1.0);
                let expected = 0.5_f32.mul_add((t * FRAC_PI_2).cos(), -0.25 * (t * FRAC_PI_2).sin());
                for sample in mixed {
                    prop_assert!((sample - expected).abs() < 1.0e-4, "{sample} is not {expected}");
                }
            }
        }
    }
}
