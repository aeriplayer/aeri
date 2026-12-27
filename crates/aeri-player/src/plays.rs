//! What counts as a play.

use std::time::Duration;

/// The most that has to be heard of a long track, and what a track of unknown length needs.
const ENOUGH: Duration = Duration::from_mins(4);

/// Whether hearing `heard` of a track `length` long counts as a play: half of it, or four
/// minutes, whichever is less. This is the rule Last.fm and `ListenBrainz` ask for.
pub(crate) fn counts(heard: Duration, length: Option<Duration>) -> bool {
    !heard.is_zero() && heard >= length.map_or(ENOUGH, |length| ENOUGH.min(length / 2))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn millis() -> impl Strategy<Value = Duration> {
        (0..1_200_000_u64).prop_map(Duration::from_millis)
    }

    #[test]
    fn half_of_a_short_track_counts_and_less_does_not() {
        let length = Some(Duration::from_secs(200));

        assert!(counts(Duration::from_secs(100), length));
        assert!(!counts(Duration::from_millis(99_999), length));
    }

    #[test]
    fn four_minutes_of_a_long_or_unknown_track_counts_and_less_does_not() {
        for length in [Some(Duration::from_secs(3_600)), None] {
            assert!(counts(Duration::from_mins(4), length), "{length:?}");
            assert!(
                !counts(Duration::from_millis(239_999), length),
                "{length:?}"
            );
        }
    }

    #[test]
    fn a_track_nobody_heard_does_not_count() {
        assert!(!counts(Duration::ZERO, Some(Duration::ZERO)));
    }

    proptest! {
        #[test]
        fn hearing_more_never_stops_a_play_from_counting(
            heard in millis(), more in millis(), length in proptest::option::of(millis()),
        ) {
            prop_assert!(!counts(heard, length) || counts(heard + more, length));
        }

        #[test]
        fn a_track_heard_whole_counts(length in millis()) {
            prop_assume!(!length.is_zero());

            prop_assert!(counts(length, Some(length)));
        }

        #[test]
        fn a_play_needs_half_the_track_or_four_minutes(heard in millis(), length in millis()) {
            prop_assume!(counts(heard, Some(length)));

            prop_assert!(heard * 2 >= length || heard >= Duration::from_mins(4));
        }

        #[test]
        fn a_longer_track_never_counts_on_less(
            heard in millis(), length in millis(), longer in millis(),
        ) {
            prop_assert!(!counts(heard, Some(length + longer)) || counts(heard, Some(length)));
        }
    }
}
