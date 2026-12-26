//! `ReplayGain` values, reading them out of tag text, and the factor they imply.

/// Gains beyond this many decibels either way are treated as a malformed tag.
const MAX_GAIN_DB: f32 = 60.0;

/// The `ReplayGain` values a file carries. Any of them may be missing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ReplayGain {
    /// Gain that levels this track, in decibels.
    pub track_gain_db: Option<f32>,
    /// Largest sample magnitude in this track, where full scale is `1.0`.
    pub track_peak: Option<f32>,
    /// Gain that levels the album this track is on, in decibels.
    pub album_gain_db: Option<f32>,
    /// Largest sample magnitude in the album.
    pub album_peak: Option<f32>,
}

/// Which `ReplayGain` value to apply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReplayGainMode {
    /// Apply nothing.
    Off,
    /// Level each track alone, falling back to the album value.
    Track,
    /// Keep an album's loudness balance, falling back to the track value.
    #[default]
    Album,
}

impl ReplayGainMode {
    /// A name that stays the same between versions, for storing the mode.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Track => "track",
            Self::Album => "album",
        }
    }

    /// The mode [`name`](Self::name) gave, or `None` for a name this version does not know.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Off, Self::Track, Self::Album]
            .into_iter()
            .find(|mode| mode.name() == name)
    }
}

impl ReplayGain {
    /// Whether there is a track gain that [`factor`](Self::factor) would apply.
    #[must_use]
    pub fn has_track_gain(&self) -> bool {
        usable_gain(self.track_gain_db).is_some()
    }

    /// The linear factor to apply in `mode`, lowered so that `peak × factor ≤ 1`.
    ///
    /// `1.0` when the mode is off or the file carries no usable gain. A gain that is not
    /// finite, or beyond ±60 dB, is not usable; a peak that is not a positive, normal
    /// number is ignored. The peak used is the one from the same source as the gain.
    #[must_use]
    pub fn factor(&self, mode: ReplayGainMode) -> f32 {
        let track = (self.track_gain_db, self.track_peak);
        let album = (self.album_gain_db, self.album_peak);
        let (first, second) = match mode {
            ReplayGainMode::Off => return 1.0,
            ReplayGainMode::Track => (track, album),
            ReplayGainMode::Album => (album, track),
        };
        let Some((gain_db, peak)) = <[_; 2]>::from((first, second))
            .into_iter()
            .find_map(|(gain, peak)| usable_gain(gain).map(|gain| (gain, peak)))
        else {
            return 1.0;
        };

        let factor = 10.0_f32.powf(gain_db / 20.0);
        let Some(peak) = peak.filter(|peak| peak.is_normal() && peak.is_sign_positive()) else {
            return factor;
        };
        let capped = factor.min(peak.recip());
        if peak * capped > 1.0 {
            capped.next_down()
        } else {
            capped
        }
    }
}

/// A gain in decibels: a decimal number with an optional `dB` suffix in any case.
#[must_use]
pub fn parse_gain(text: &str) -> Option<f32> {
    let text = text.trim();
    let number = match text
        .len()
        .checked_sub(2)
        .and_then(|at| text.split_at_checked(at))
    {
        Some((number, suffix)) if suffix.eq_ignore_ascii_case("db") => number,
        _ => text,
    };
    number
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|gain| gain.is_finite())
}

/// A peak: a finite, non-negative decimal number.
#[must_use]
pub fn parse_peak(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|peak| peak.is_finite() && *peak >= 0.0)
}

fn usable_gain(gain: Option<f32>) -> Option<f32> {
    gain.filter(|db| db.is_finite() && db.abs() <= MAX_GAIN_DB)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn every_mode_is_found_again_by_its_name() {
        for mode in [
            ReplayGainMode::Off,
            ReplayGainMode::Track,
            ReplayGainMode::Album,
        ] {
            assert_eq!(ReplayGainMode::from_name(mode.name()), Some(mode));
        }
        assert_eq!(ReplayGainMode::from_name("loud"), None);
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    fn gain(track: Option<f32>, album: Option<f32>) -> ReplayGain {
        ReplayGain {
            track_gain_db: track,
            album_gain_db: album,
            ..ReplayGain::default()
        }
    }

    #[test]
    fn a_track_gain_is_one_that_would_be_applied() {
        assert!(gain(Some(-6.0), None).has_track_gain());
        assert!(!gain(None, Some(-6.0)).has_track_gain());
        assert!(!gain(Some(61.0), None).has_track_gain());
    }

    #[test]
    fn default_mode_is_album() {
        assert_eq!(ReplayGainMode::default(), ReplayGainMode::Album);
    }

    #[test]
    fn off_is_exactly_unity() {
        let all = ReplayGain {
            track_gain_db: Some(-6.0),
            track_peak: Some(0.5),
            album_gain_db: Some(-3.0),
            album_peak: Some(0.9),
        };
        assert_eq!(all.factor(ReplayGainMode::Off).to_bits(), 1.0_f32.to_bits());
    }

    #[test]
    fn no_values_is_unity_in_every_mode() {
        for mode in [ReplayGainMode::Track, ReplayGainMode::Album] {
            assert_eq!(
                ReplayGain::default().factor(mode).to_bits(),
                1.0_f32.to_bits()
            );
        }
    }

    #[test]
    fn each_mode_prefers_its_own_value() {
        let rg = gain(Some(-6.0), Some(-12.0));
        assert!(close(rg.factor(ReplayGainMode::Track), 0.501_187));
        assert!(close(rg.factor(ReplayGainMode::Album), 0.251_189));
    }

    #[test]
    fn a_missing_value_falls_back_to_the_other() {
        assert!(close(
            gain(Some(-6.0), None).factor(ReplayGainMode::Album),
            0.501_187
        ));
        assert!(close(
            gain(None, Some(-6.0)).factor(ReplayGainMode::Track),
            0.501_187
        ));
    }

    #[test]
    fn an_unusable_value_falls_back_like_a_missing_one() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 61.0, -61.0] {
            assert!(close(
                gain(Some(-6.0), Some(bad)).factor(ReplayGainMode::Album),
                0.501_187
            ));
        }
    }

    #[test]
    fn the_limit_itself_is_usable() {
        assert!(close(
            gain(Some(-60.0), None).factor(ReplayGainMode::Track),
            0.001
        ));
    }

    #[test]
    fn the_peak_lowers_a_boost_to_full_scale() {
        let rg = ReplayGain {
            track_gain_db: Some(6.0),
            track_peak: Some(0.8),
            ..ReplayGain::default()
        };
        assert!(close(rg.factor(ReplayGainMode::Track), 1.25));
    }

    #[test]
    fn a_peak_that_already_fits_changes_nothing() {
        let with = ReplayGain {
            track_gain_db: Some(6.0),
            track_peak: Some(0.4),
            ..ReplayGain::default()
        };
        let without = gain(Some(6.0), None).factor(ReplayGainMode::Track);
        let with = with.factor(ReplayGainMode::Track);
        // Two evaluations of `powf` agree to within rounding, not necessarily to the last bit.
        assert!(
            (with - without).abs() <= without * 1e-6,
            "{with} vs {without}"
        );
    }

    #[test]
    fn a_peak_of_exactly_full_scale_at_unity_gain_is_not_lowered() {
        let rg = ReplayGain {
            track_gain_db: Some(0.0),
            track_peak: Some(1.0),
            ..ReplayGain::default()
        };
        assert_eq!(
            rg.factor(ReplayGainMode::Track).to_bits(),
            1.0_f32.to_bits()
        );
    }

    #[test]
    fn a_boost_against_a_peak_of_full_scale_lands_exactly_on_unity() {
        let rg = ReplayGain {
            track_gain_db: Some(6.0),
            track_peak: Some(1.0),
            ..ReplayGain::default()
        };
        assert_eq!(
            rg.factor(ReplayGainMode::Track).to_bits(),
            1.0_f32.to_bits()
        );
    }

    #[test]
    fn an_attenuation_is_lowered_further_by_a_peak_above_full_scale() {
        let rg = ReplayGain {
            track_gain_db: Some(-1.0),
            track_peak: Some(2.0),
            ..ReplayGain::default()
        };
        assert_eq!(
            rg.factor(ReplayGainMode::Track).to_bits(),
            0.5_f32.to_bits()
        );
    }

    #[test]
    fn a_huge_peak_whose_reciprocal_rounds_up_is_still_kept_within_full_scale() {
        let peak = 8.510_657e37_f32;
        assert!(peak * peak.recip() > 1.0);
        let rg = ReplayGain {
            track_gain_db: Some(6.0),
            track_peak: Some(peak),
            ..ReplayGain::default()
        };
        assert!(peak * rg.factor(ReplayGainMode::Track) <= 1.0);
    }

    #[test]
    fn the_peak_comes_from_the_same_source_as_the_gain() {
        let rg = ReplayGain {
            track_gain_db: None,
            track_peak: Some(0.1),
            album_gain_db: Some(6.0),
            album_peak: Some(0.8),
        };
        assert!(close(rg.factor(ReplayGainMode::Track), 1.25));
    }

    #[test]
    fn a_useless_peak_is_ignored() {
        for peak in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let rg = ReplayGain {
                track_gain_db: Some(6.0),
                track_peak: Some(peak),
                ..ReplayGain::default()
            };
            assert!(close(rg.factor(ReplayGainMode::Track), 1.995_262), "{peak}");
        }
    }

    fn any_value() -> impl Strategy<Value = Option<f32>> {
        prop::option::of(prop_oneof![
            -80.0_f32..80.0,
            any::<f32>(),
            Just(0.0),
            Just(f32::NAN),
            Just(f32::INFINITY),
        ])
    }

    fn any_replay_gain() -> impl Strategy<Value = ReplayGain> {
        (any_value(), any_value(), any_value(), any_value()).prop_map(
            |(track_gain_db, track_peak, album_gain_db, album_peak)| ReplayGain {
                track_gain_db,
                track_peak,
                album_gain_db,
                album_peak,
            },
        )
    }

    fn any_mode() -> impl Strategy<Value = ReplayGainMode> {
        prop_oneof![
            Just(ReplayGainMode::Off),
            Just(ReplayGainMode::Track),
            Just(ReplayGainMode::Album)
        ]
    }

    #[test]
    fn gains_accept_the_common_spellings() {
        for (text, expected) in [
            ("-6.54 dB", -6.54),
            ("-6.54dB", -6.54),
            ("-6.54 DB", -6.54),
            ("-6.54 db", -6.54),
            ("+3.2 dB", 3.2),
            ("  0.00 dB  ", 0.0),
            ("-6.54", -6.54),
            ("12", 12.0),
        ] {
            assert_eq!(parse_gain(text), Some(expected), "{text:?}");
        }
    }

    #[test]
    fn gains_reject_what_is_not_a_finite_number() {
        for text in [
            "", "dB", "loud", "NaN dB", "inf", "-inf dB", "1,5 dB", "6 dB dB", "é", "é dB",
        ] {
            assert_eq!(parse_gain(text), None, "{text:?}");
        }
    }

    #[test]
    fn peaks_accept_non_negative_decimals() {
        assert_eq!(parse_peak("0.088000"), Some(0.088));
        assert_eq!(parse_peak(" 1.0 "), Some(1.0));
        assert_eq!(parse_peak("0"), Some(0.0));
        assert_eq!(parse_peak("1.2"), Some(1.2));
    }

    #[test]
    fn peaks_reject_negative_and_non_finite_values() {
        for text in ["", "loud", "-0.5", "NaN", "inf", "0.5 dB"] {
            assert_eq!(parse_peak(text), None, "{text:?}");
        }
    }

    proptest! {
        #[test]
        fn no_text_makes_the_parsers_panic_or_return_a_non_finite_value(text in any::<String>()) {
            prop_assert!(parse_gain(&text).is_none_or(f32::is_finite));
            prop_assert!(parse_peak(&text).is_none_or(|peak| peak.is_finite() && peak >= 0.0));
        }

        #[test]
        fn a_written_gain_reads_back_with_or_without_the_suffix(gain in -100.0_f32..100.0) {
            prop_assert_eq!(parse_gain(&format!("{gain} dB")), Some(gain));
            prop_assert_eq!(parse_gain(&format!("{gain}")), Some(gain));
        }

        #[test]
        fn the_factor_is_finite_and_positive(rg in any_replay_gain(), mode in any_mode()) {
            let factor = rg.factor(mode);
            prop_assert!(factor.is_finite() && factor > 0.0, "{factor}");
        }

        #[test]
        fn the_peak_never_clips(
            db in -60.0_f32..=60.0,
            peak in prop_oneof![
                0.001_f32..4.0,
                any::<f32>().prop_filter("positive and finite", |p| *p > 0.0 && p.is_finite()),
            ],
            track in any::<bool>(),
        ) {
            let (rg, mode) = if track {
                (ReplayGain { track_gain_db: Some(db), track_peak: Some(peak), ..ReplayGain::default() }, ReplayGainMode::Track)
            } else {
                (ReplayGain { album_gain_db: Some(db), album_peak: Some(peak), ..ReplayGain::default() }, ReplayGainMode::Album)
            };
            let factor = rg.factor(mode);
            prop_assert!(peak * factor <= 1.0, "{peak} × {factor}");
        }

        #[test]
        fn a_boost_with_a_peak_never_exceeds_full_scale(db in 0.0_f32..=60.0, peak in 0.001_f32..1.0) {
            let rg = ReplayGain { track_gain_db: Some(db), track_peak: Some(peak), ..ReplayGain::default() };
            prop_assert!(peak * rg.factor(ReplayGainMode::Track) <= 1.0);
        }
    }
}
