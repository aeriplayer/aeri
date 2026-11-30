//! Dividing a window's pixels among the panes of a split.

use std::num::NonZeroU32;

/// How `extent` pixels divide among panes of the given `weights`.
///
/// Each pane gets its proportional share rounded down, and the last takes what is left, so the
/// shares always add up to `extent`. There is one share per weight.
#[must_use]
pub fn shares(extent: u16, weights: &[NonZeroU32]) -> Vec<u16> {
    let total: u64 = weights.iter().map(|weight| u64::from(weight.get())).sum();
    let mut left = extent;
    let mut shares = Vec::with_capacity(weights.len());
    for (index, weight) in weights.iter().enumerate() {
        let share = if index + 1 == weights.len() {
            left
        } else {
            let proportional = u64::from(extent) * u64::from(weight.get()) / total;
            u16::try_from(proportional).unwrap_or(left).min(left)
        };
        left -= share;
        shares.push(share);
    }
    shares
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn weights(values: &[u32]) -> Vec<NonZeroU32> {
        values
            .iter()
            .map(|value| NonZeroU32::new(*value).expect("non-zero"))
            .collect()
    }

    #[test]
    fn the_shares_follow_the_weights() {
        assert_eq!(shares(1400, &weights(&[1, 3])), [350, 1050]);
        assert_eq!(shares(900, &weights(&[4, 1])), [720, 180]);
        assert_eq!(shares(900, &weights(&[1, 20, 2, 1])), [37, 750, 75, 38]);
    }

    #[test]
    fn what_rounding_leaves_goes_to_the_last_pane() {
        assert_eq!(shares(10, &weights(&[1, 1, 1])), [3, 3, 4]);
    }

    #[test]
    fn one_pane_takes_the_whole_extent_and_no_panes_take_nothing() {
        assert_eq!(shares(640, &weights(&[7])), [640]);
        assert_eq!(shares(640, &[]), Vec::<u16>::new());
    }

    #[test]
    fn a_weight_as_large_as_a_number_can_be_does_not_overflow() {
        let shares = shares(u16::MAX, &weights(&[u32::MAX, u32::MAX]));

        assert_eq!(
            shares.iter().map(|share| u32::from(*share)).sum::<u32>(),
            65_535
        );
    }

    proptest! {
        #[test]
        fn the_shares_add_up_to_the_extent_and_there_is_one_per_weight(
            extent in any::<u16>(),
            values in prop::collection::vec(1u32.., 0..8),
        ) {
            let weights = weights(&values);

            let shares = shares(extent, &weights);

            prop_assert_eq!(shares.len(), weights.len());
            if !weights.is_empty() {
                prop_assert_eq!(shares.iter().map(|share| u32::from(*share)).sum::<u32>(), u32::from(extent));
            }
        }

        #[test]
        fn a_heavier_pane_never_gets_less_than_a_lighter_one_before_the_last(
            extent in any::<u16>(),
            low in 1u32..1000,
            extra in 0u32..1000,
        ) {
            let shares = shares(extent, &weights(&[low, low + extra, 1]));

            prop_assert!(shares[0] <= shares[1]);
        }
    }
}
