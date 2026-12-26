//! What a `ReplayGain` scan measures, and what it then changes. Pure, as [`tag_edit`] is: the
//! measuring is [`Player::measure_replay_gain`]'s.
//!
//! [`tag_edit`]: crate::tag_edit
//! [`Player::measure_replay_gain`]: crate::Player::measure_replay_gain

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_analysis::{Loudness, MeasureError};
use aeri_core::{ChangeSet, FileChange, FileStamp, ReplayGain, Tags, Track, parse_gain};
use aeri_library::Snapshot;

use crate::tag_edit::{TagEdits, UnplannableError};

const TRACK_GAIN: &str = "REPLAYGAIN_TRACK_GAIN";
const TRACK_PEAK: &str = "REPLAYGAIN_TRACK_PEAK";

/// The tracks a scan will measure, with the tags and stamps that one snapshot gave for them.
#[derive(Debug, Clone)]
pub struct ReplayGainPlan {
    tracks: Vec<Planned>,
}

#[derive(Debug, Clone)]
struct Planned {
    path: PathBuf,
    track: Arc<Track>,
    /// `None` when the library could not read the file. It is measured all the same, so that
    /// the report says what is wrong with it, but nothing can be planned for it.
    stamp: Option<FileStamp>,
}

impl ReplayGainPlan {
    /// Of the files at `paths` as `snapshot` has them, those without a track gain, or with
    /// `again` all of them. A path given twice counts once.
    ///
    /// # Errors
    ///
    /// [`UnplannableError`] when the snapshot lacks a track for any of the paths.
    pub fn new(
        snapshot: &Snapshot,
        paths: impl IntoIterator<Item = PathBuf>,
        again: bool,
    ) -> Result<Self, UnplannableError> {
        let mut seen = HashSet::new();
        let mut tracks = Vec::new();
        let mut unknown = Vec::new();
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            match snapshot.get(&path) {
                Some(track) if again || !has_track_gain(&track.tags) => tracks.push(Planned {
                    track: Arc::clone(track),
                    stamp: snapshot.stamp(&path),
                    path,
                }),
                Some(_) => {}
                None => unknown.push(path),
            }
        }
        if unknown.is_empty() {
            Ok(Self { tracks })
        } else {
            Err(UnplannableError {
                paths: unknown.into(),
            })
        }
    }

    /// How many tracks will be measured.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    /// Whether there is nothing to measure.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub(crate) fn paths(&self) -> Vec<PathBuf> {
        self.tracks.iter().map(|file| file.path.clone()).collect()
    }

    /// What became of the plan, `results` being in the order of [`paths`](Self::paths).
    pub(crate) fn report(self, results: Vec<Result<Loudness, MeasureError>>) -> ReplayGainReport {
        let mut measured = Vec::new();
        let mut failed = Vec::new();
        for (file, result) in self.tracks.into_iter().zip(results) {
            let error = match (result, file.stamp) {
                (Ok(loudness), Some(stamp)) => {
                    measured.push((file, stamp, loudness));
                    continue;
                }
                (Ok(_), None) => UnmeasuredError::Unread,
                (Err(error), _) => error.into(),
            };
            failed.push(Unmeasured {
                path: file.path,
                error,
            });
        }
        ReplayGainReport {
            measured: measured.into(),
            failed: failed.into(),
        }
    }
}

/// Whether playback would find a track gain in `tags`.
fn has_track_gain(tags: &Tags) -> bool {
    tags.get(TRACK_GAIN).iter().any(|text| {
        ReplayGain {
            track_gain_db: parse_gain(text),
            ..ReplayGain::default()
        }
        .has_track_gain()
    })
}

/// What a scan measured, and what it could not.
#[derive(Debug)]
pub struct ReplayGainReport {
    measured: Box<[(Planned, FileStamp, Loudness)]>,
    failed: Box<[Unmeasured]>,
}

/// A file a scan could not measure.
#[derive(Debug)]
#[non_exhaustive]
pub struct Unmeasured {
    /// The file.
    pub path: PathBuf,
    /// Why not.
    pub error: UnmeasuredError,
}

/// Why a scan has no values for a file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum UnmeasuredError {
    /// The audio could not be measured.
    #[error(transparent)]
    Measure(#[from] MeasureError),

    /// The library has not read the file's tags, so no change to them can be planned.
    #[error("the library has not read its tags; scan its folder and try again")]
    Unread,
}

impl ReplayGainReport {
    /// How many tracks were measured.
    #[must_use]
    pub fn measured(&self) -> usize {
        self.measured.len()
    }

    /// The files that could not be measured, in the order they were planned.
    #[must_use]
    pub fn failed(&self) -> &[Unmeasured] {
        &self.failed
    }

    /// Gives each measured track its gain and peak, and changes no other field. A file that
    /// would not change has no entry.
    ///
    /// # Panics
    ///
    /// Never: a plan holds each path once.
    #[must_use]
    pub fn changes(&self) -> ChangeSet {
        let changes = self.measured.iter().filter_map(|(file, stamp, loudness)| {
            FileChange::tags(
                file.path.clone(),
                *stamp,
                file.track.tags.clone(),
                track_values(*loudness).applied(&file.track.tags),
            )
        });
        ChangeSet::new(changes).expect("a plan holds each path once")
    }
}

/// The edit that writes `loudness` as a track's values.
fn track_values(loudness: Loudness) -> TagEdits {
    let gain = format!("{:.2}", loudness.gain_db);
    // A gain that rounds to nothing from below is nothing, without a sign.
    let gain = if gain == "-0.00" { "0.00" } else { &gain };
    let mut edits = TagEdits::default();
    edits.set(TRACK_GAIN.into(), vec![Arc::from(format!("{gain} dB"))]);
    edits.set(
        TRACK_PEAK.into(),
        vec![Arc::from(format!("{:.6}", loudness.peak))],
    );
    edits
}

#[cfg(test)]
mod tests {
    use aeri_library::WritableTags;
    use proptest::prelude::*;

    use super::*;

    fn written(gain_db: f64, peak: f64) -> (String, String) {
        let tags = track_values(Loudness { gain_db, peak }).applied(&Tags::default());
        WritableTags::try_from(&tags).expect("they are writable");
        let first = |field| tags.first(field).expect("it is set").to_owned();
        (first(TRACK_GAIN), first(TRACK_PEAK))
    }

    #[test]
    fn values_are_spelled_with_two_and_six_decimals() {
        assert_eq!(
            written(-6.479, 0.988_553_1),
            ("-6.48 dB".into(), "0.988553".into())
        );
        assert_eq!(written(3.0, 1.0), ("3.00 dB".into(), "1.000000".into()));
    }

    #[test]
    fn a_gain_that_rounds_to_nothing_has_no_sign() {
        for gain in [-0.004, -0.0, 0.0, 0.004] {
            assert_eq!(written(gain, 0.0).0, "0.00 dB", "{gain}");
        }
        assert_eq!(written(-0.006, 0.0).0, "-0.01 dB");
    }

    #[test]
    fn a_gain_that_does_not_parse_or_apply_is_no_gain() {
        let with = |value: &str| {
            std::iter::once((TRACK_GAIN.into(), Arc::<str>::from(value))).collect::<Tags>()
        };

        assert!(has_track_gain(&with("-3 dB")));
        assert!(!has_track_gain(&with("loud")));
        assert!(!has_track_gain(&with("99 dB")));
        assert!(!has_track_gain(&Tags::default()));
    }

    proptest! {
        #[test]
        fn any_measurement_is_written_as_tags_that_can_be_written_and_read_back(
            gain in -60.0_f64..60.0,
            peak in 0.0_f64..4.0,
        ) {
            let (gain_text, peak_text) = written(gain, peak);
            let read = f64::from(parse_gain(&gain_text).expect("it parses"));
            prop_assert!((read - gain).abs() <= 0.005_01, "{gain_text}");
            prop_assert!((peak_text.parse::<f64>().expect("a number") - peak).abs() <= 5e-7);
        }
    }
}
