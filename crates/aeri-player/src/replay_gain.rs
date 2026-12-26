//! What a `ReplayGain` scan measures, albums included, and what it then changes. Pure, as [`tag_edit`] is: the
//! measuring is [`Player::measure_replay_gain`]'s.
//!
//! [`tag_edit`]: crate::tag_edit
//! [`Player::measure_replay_gain`]: crate::Player::measure_replay_gain

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_analysis::{Group, Loudness, MeasureError, Measured};
use aeri_core::{
    ChangeSet, FileChange, FileStamp, ReplayGain, Source, Tags, Track, parse_gain, parse_peak,
};
use aeri_library::Snapshot;

use crate::tag_edit::{TagEdits, UnplannableError};

const TRACK_GAIN: &str = "REPLAYGAIN_TRACK_GAIN";
const TRACK_PEAK: &str = "REPLAYGAIN_TRACK_PEAK";
const ALBUM_GAIN: &str = "REPLAYGAIN_ALBUM_GAIN";
const ALBUM_PEAK: &str = "REPLAYGAIN_ALBUM_PEAK";

/// What a scan is asked to do beyond measuring what has no values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayGainOptions {
    /// Measure what already has values too.
    pub again: bool,
    /// Measure only the tracks chosen, for their own values, and leave album values as they are.
    pub track_only: bool,
}

/// The tracks a scan will measure, with the tags and stamps that one snapshot gave for them.
#[derive(Debug, Clone)]
pub struct ReplayGainPlan {
    units: Vec<Unit>,
}

/// A track on its own, or all the tracks of an album.
#[derive(Debug, Clone)]
struct Unit {
    album: Option<Album>,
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

/// An album, as a report names it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Album {
    /// Its `ALBUM`, as one of its tracks spells it.
    pub title: Arc<str>,
    /// What tells it from another of the same title.
    pub by: AlbumBy,
}

/// What tells apart two albums of one title.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AlbumBy {
    /// Its `ALBUMARTIST`.
    Artist(Arc<str>),
    /// The folder of its tracks, which have no `ALBUMARTIST`.
    Folder(PathBuf),
}

/// Tracks are on one album when these are equal: `ALBUM` and `ALBUMARTIST` ignoring case and
/// accents, and without an `ALBUMARTIST` the folder too.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct AlbumKey<'a> {
    title: &'a [Arc<str>],
    by: KeyBy<'a>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum KeyBy<'a> {
    Artist(&'a [Arc<str>]),
    Folder(Option<&'a Path>),
}

impl<'a> AlbumKey<'a> {
    /// The album the file at `path` with `tags` is on, when it has an `ALBUM`.
    fn of(tags: &'a Tags, path: &'a Path) -> Option<Self> {
        let named = |field| {
            let keys = tags.folded(field);
            keys.iter()
                .any(|key| !key.trim().is_empty())
                .then_some(keys)
        };
        Some(Self {
            title: named("ALBUM")?,
            by: named("ALBUMARTIST").map_or_else(|| KeyBy::Folder(path.parent()), KeyBy::Artist),
        })
    }

    /// The name of this album, spelt as `tags` of one of its tracks spell it.
    fn named(self, tags: &Tags) -> Album {
        let first = |field| {
            tags.get(field)
                .first()
                .map_or_else(Arc::default, Arc::clone)
        };
        Album {
            title: first("ALBUM"),
            by: match self.by {
                KeyBy::Artist(_) => AlbumBy::Artist(first("ALBUMARTIST")),
                KeyBy::Folder(folder) => AlbumBy::Folder(folder.map_or_default(Path::to_owned)),
            },
        }
    }
}

impl ReplayGainPlan {
    /// What to measure for the files at `paths` as `snapshot` has them. A path given twice
    /// counts once.
    ///
    /// A file on an album brings in all the album's tracks in `snapshot`, which are measured
    /// unless they all have all four values. Any other is measured unless it has a track gain.
    /// [`ReplayGainOptions`] changes both.
    ///
    /// # Errors
    ///
    /// [`UnplannableError`] when the snapshot lacks a track for any of the paths.
    pub fn new(
        snapshot: &Snapshot,
        paths: impl IntoIterator<Item = PathBuf>,
        options: ReplayGainOptions,
    ) -> Result<Self, UnplannableError> {
        let mut seen = HashSet::new();
        let mut chosen = Vec::new();
        let mut unknown = Vec::new();
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            match snapshot.get(&path) {
                Some(track) => chosen.push((path, track)),
                None => unknown.push(path),
            }
        }
        if !unknown.is_empty() {
            return Err(UnplannableError {
                paths: unknown.into(),
            });
        }
        let planned = |path: &Path, track: &Arc<Track>| Planned {
            path: path.to_owned(),
            track: Arc::clone(track),
            stamp: snapshot.stamp(path),
        };

        let mut albums: HashMap<AlbumKey<'_>, Vec<Planned>> = chosen
            .iter()
            .filter(|_| !options.track_only)
            .filter_map(|(path, track)| AlbumKey::of(&track.tags, path))
            .map(|key| (key, Vec::new()))
            .collect();
        if !albums.is_empty() {
            for track in snapshot.tracks() {
                if let Source::File(path) = &track.source
                    && let Some(key) = AlbumKey::of(&track.tags, path)
                    && let Some(tracks) = albums.get_mut(&key)
                {
                    tracks.push(planned(path, track));
                }
            }
        }

        let mut units = Vec::new();
        for (path, track) in &chosen {
            let album = AlbumKey::of(&track.tags, path).filter(|_| !options.track_only);
            let Some(key) = album else {
                if options.again || !has_track_gain(&track.tags) {
                    units.push(Unit {
                        album: None,
                        tracks: vec![planned(path, track)],
                    });
                }
                continue;
            };
            // An album leaves the map with the first of its chosen tracks.
            let Some(tracks) = albums.remove(&key) else {
                continue;
            };
            if options.again || !tracks.iter().all(|file| has_all_values(&file.track.tags)) {
                units.push(Unit {
                    album: Some(key.named(&track.tags)),
                    tracks,
                });
            }
        }
        Ok(Self { units })
    }

    /// How many tracks will be measured.
    #[must_use]
    pub fn len(&self) -> usize {
        self.units.iter().map(|unit| unit.tracks.len()).sum()
    }

    /// How many albums will be measured.
    #[must_use]
    pub fn albums(&self) -> usize {
        self.units
            .iter()
            .filter(|unit| unit.album.is_some())
            .count()
    }

    /// Whether there is nothing to measure.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// The files to measure, an album's together.
    pub(crate) fn groups(&self) -> Vec<Group> {
        self.units
            .iter()
            .map(|unit| Group {
                files: unit.tracks.iter().map(|file| file.path.clone()).collect(),
                together: unit.album.is_some(),
            })
            .collect()
    }

    /// What became of the plan, `results` being in the order of [`groups`](Self::groups).
    pub(crate) fn report(self, results: Vec<Measured>) -> ReplayGainReport {
        let mut measured = Vec::new();
        let mut failed = Vec::new();
        let mut albums_without_values = Vec::new();
        let mut stopped = false;
        for (unit, results) in self.units.into_iter().zip(results) {
            let failed_before = failed.len();
            let mut tracks = Vec::new();
            let reached = results.tracks.iter().any(Option::is_some);
            for (file, result) in unit.tracks.into_iter().zip(results.tracks) {
                let Some(result) = result else {
                    stopped = true;
                    continue;
                };
                let error = match (result, file.stamp) {
                    (Ok(loudness), Some(stamp)) => {
                        tracks.push((file, stamp, loudness));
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
            // An album's values need every track of it.
            let album = results.together.filter(|_| failed.len() == failed_before);
            if album.is_none() && reached {
                albums_without_values.extend(unit.album);
            }
            measured.extend(tracks.into_iter().map(|(file, stamp, loudness)| Leveled {
                file,
                stamp,
                track: loudness,
                album,
            }));
        }
        ReplayGainReport {
            measured: measured.into(),
            failed: failed.into(),
            albums_without_values: albums_without_values.into(),
            stopped,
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

/// Whether `tags` hold all four values, readably.
fn has_all_values(tags: &Tags) -> bool {
    let gain = |field| tags.get(field).iter().find_map(|text| parse_gain(text));
    let peak = |field| tags.get(field).iter().find_map(|text| parse_peak(text));
    let album = ReplayGain {
        track_gain_db: gain(ALBUM_GAIN),
        ..ReplayGain::default()
    };
    has_track_gain(tags)
        && album.has_track_gain()
        && peak(TRACK_PEAK).is_some()
        && peak(ALBUM_PEAK).is_some()
}

/// What a scan measured, and what it could not.
#[derive(Debug)]
pub struct ReplayGainReport {
    measured: Box<[Leveled]>,
    failed: Box<[Unmeasured]>,
    albums_without_values: Box<[Album]>,
    stopped: bool,
}

/// A track with its values, and its album's when it has them.
#[derive(Debug)]
struct Leveled {
    file: Planned,
    stamp: FileStamp,
    track: Loudness,
    album: Option<Loudness>,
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

    /// Whether the scan was stopped before it had measured every file. The files it did not get
    /// to are neither measured nor [`failed`](Self::failed).
    #[must_use]
    pub const fn stopped(&self) -> bool {
        self.stopped
    }

    /// The albums left without album values, because not every track of theirs was measured, in
    /// the order they were planned. Their measured tracks get track values. An album that a
    /// stop left with no track measured or [`failed`](Self::failed) is not among them.
    #[must_use]
    pub fn albums_without_values(&self) -> &[Album] {
        &self.albums_without_values
    }

    /// Gives each measured track its gain and peak, and its album's when the album has them,
    /// and changes no other field. A file that would not change has no entry.
    ///
    /// # Panics
    ///
    /// Never: a plan holds each path once.
    #[must_use]
    pub fn changes(&self) -> ChangeSet {
        let changes = self.measured.iter().filter_map(|leveled| {
            let tags = &leveled.file.track.tags;
            FileChange::tags(
                leveled.file.path.clone(),
                leveled.stamp,
                tags.clone(),
                values_of(leveled.track, leveled.album).applied(tags),
            )
        });
        ChangeSet::new(changes).expect("a plan holds each path once")
    }
}

/// The edit that writes these values.
fn values_of(track: Loudness, album: Option<Loudness>) -> TagEdits {
    let mut edits = TagEdits::default();
    let album = album.map(|album| (ALBUM_GAIN, ALBUM_PEAK, album));
    for (gain_field, peak_field, loudness) in
        std::iter::once((TRACK_GAIN, TRACK_PEAK, track)).chain(album)
    {
        let gain = format!("{:.2}", loudness.gain_db);
        // A gain that rounds to nothing from below is nothing, without a sign.
        let gain = if gain == "-0.00" { "0.00" } else { &gain };
        edits.set(gain_field.into(), vec![Arc::from(format!("{gain} dB"))]);
        edits.set(
            peak_field.into(),
            vec![Arc::from(format!("{:.6}", loudness.peak))],
        );
    }
    edits
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use aeri_core::{Source, fold};
    use aeri_library::WritableTags;
    use proptest::prelude::*;

    use super::*;

    const ALL: [(&str, &str); 4] = [
        (TRACK_GAIN, "-1 dB"),
        (TRACK_PEAK, "0.5"),
        (ALBUM_GAIN, "-1 dB"),
        (ALBUM_PEAK, "0.5"),
    ];

    fn snapshot(files: &[(&str, &[(&str, &str)])]) -> Snapshot {
        Snapshot::from_stamped_tracks(
            files
                .iter()
                .map(|(path, fields)| {
                    let mut track = Track::new(Source::File(path.into()));
                    track.tags = fields
                        .iter()
                        .map(|&(name, value)| (name.into(), Arc::<str>::from(value)))
                        .collect();
                    let stamp = FileStamp {
                        size: 1,
                        modified: SystemTime::UNIX_EPOCH,
                    };
                    (Arc::new(track), Some(stamp))
                })
                .collect(),
        )
    }

    fn plan_of(snapshot: &Snapshot, chosen: &[&str], options: ReplayGainOptions) -> ReplayGainPlan {
        ReplayGainPlan::new(snapshot, chosen.iter().map(PathBuf::from), options)
            .expect("the snapshot has them")
    }

    /// What is measured together, and whether as an album.
    fn units(plan: &ReplayGainPlan) -> Vec<(bool, Vec<&str>)> {
        plan.units
            .iter()
            .map(|unit| {
                let paths = unit.tracks.iter().filter_map(|file| file.path.to_str());
                (unit.album.is_some(), paths.collect())
            })
            .collect()
    }

    /// The default scan of `chosen` in a library of `files`.
    fn planned(files: &[(&str, &[(&str, &str)])], chosen: &[&str]) -> ReplayGainPlan {
        plan_of(&snapshot(files), chosen, ReplayGainOptions::default())
    }

    #[test]
    fn two_discs_in_two_folders_are_one_album() {
        let fields: &[_] = &[("ALBUM", "Live"), ("ALBUMARTIST", "Band")];

        let plan = planned(&[("/1/a", fields), ("/2/b", fields)], &["/2/b"]);

        assert_eq!(units(&plan), [(true, vec!["/1/a", "/2/b"])]);
    }

    #[test]
    fn one_title_by_two_album_artists_is_two_albums() {
        let plan = planned(
            &[
                (
                    "/m/a",
                    &[("ALBUM", "Greatest Hits"), ("ALBUMARTIST", "Queen")],
                ),
                (
                    "/m/b",
                    &[("ALBUM", "Greatest Hits"), ("ALBUMARTIST", "Abba")],
                ),
            ],
            &["/m/a"],
        );

        assert_eq!(units(&plan), [(true, vec!["/m/a"])]);
    }

    #[test]
    fn one_title_without_album_artists_in_two_folders_is_two_albums() {
        let fields: &[_] = &[("ALBUM", "Greatest Hits")];

        let plan = planned(
            &[("/1/a", fields), ("/2/b", fields), ("/1/c", fields)],
            &["/1/a"],
        );

        assert_eq!(units(&plan), [(true, vec!["/1/a", "/1/c"])]);
    }

    #[test]
    fn case_and_accents_do_not_tell_albums_apart() {
        let plan = planned(
            &[
                ("/1/a", &[("ALBUM", "Début"), ("ALBUMARTIST", "Björk")]),
                ("/2/b", &[("ALBUM", "DEBUT"), ("ALBUMARTIST", "bjork")]),
            ],
            &["/1/a"],
        );

        assert_eq!(units(&plan), [(true, vec!["/1/a", "/2/b"])]);
    }

    #[test]
    fn a_track_without_an_album_is_on_none() {
        let plan = planned(
            &[("/m/a", &[]), ("/m/b", &[("ALBUM", "  ")])],
            &["/m/a", "/m/b"],
        );

        assert_eq!(units(&plan), [(false, vec!["/m/a"]), (false, vec!["/m/b"])]);
    }

    #[test]
    fn an_album_is_skipped_only_when_all_its_tracks_have_all_four_values() {
        let complete: Vec<_> = std::iter::once(("ALBUM", "l")).chain(ALL).collect();
        let done = planned(&[("/m/a", &complete), ("/m/b", &complete)], &["/m/a"]);
        assert!(done.is_empty());

        for (missing, _) in ALL {
            let lacking: Vec<_> = complete
                .iter()
                .copied()
                .filter(|&(field, _)| field != missing)
                .collect();

            let plan = planned(&[("/m/a", &complete), ("/m/b", &lacking)], &["/m/a"]);

            assert_eq!(units(&plan), [(true, vec!["/m/a", "/m/b"])], "{missing}");
        }
    }

    #[test]
    fn track_gain_only_takes_no_other_track_and_skips_by_the_track_gain_alone() {
        let album: &[_] = &[("ALBUM", "l")];
        let leveled: &[_] = &[("ALBUM", "l"), (TRACK_GAIN, "-1 dB")];
        let snapshot = snapshot(&[("/m/a", album), ("/m/b", album), ("/m/c", leveled)]);
        let options = ReplayGainOptions {
            track_only: true,
            ..ReplayGainOptions::default()
        };

        let plan = plan_of(&snapshot, &["/m/a", "/m/c"], options);

        assert_eq!(units(&plan), [(false, vec!["/m/a"])]);
    }

    /// A track of a made-up library: its folder, album, album artist, which of the four values
    /// it has, and whether it is chosen.
    type Made = (u8, Option<&'static str>, Option<&'static str>, u8, bool);

    fn made() -> impl Strategy<Value = Vec<Made>> {
        let track = (
            0_u8..2,
            prop::sample::select(vec![None, Some("Hits"), Some("hits"), Some("Live")]),
            prop::sample::select(vec![None, Some("Bjork"), Some("Björk"), Some("Abba")]),
            prop_oneof![Just(15_u8), 0_u8..16],
            any::<bool>(),
        );
        prop::collection::vec(track, 0..8)
    }

    fn same_album(a: &Made, b: &Made) -> bool {
        let key = |track: &Made| {
            let title = fold(track.1?).into_owned();
            let artist = track.2.map(|artist| fold(artist).into_owned());
            let folder = artist.is_none().then_some(track.0);
            Some((title, artist, folder))
        };
        key(a).is_some() && key(a) == key(b)
    }

    proptest! {
        #[test]
        fn every_chosen_track_is_measured_or_skipped_once_and_an_album_is_measured_whole(
            library in made(),
            again in any::<bool>(),
            track_only in any::<bool>(),
        ) {
            let paths: Vec<String> = library
                .iter()
                .enumerate()
                .map(|(at, track)| format!("/{}/{at}", track.0))
                .collect();
            let fields: Vec<Vec<(&str, &str)>> = library
                .iter()
                .map(|&(_, album, artist, values, _)| {
                    album
                        .map(|album| ("ALBUM", album))
                        .into_iter()
                        .chain(artist.map(|artist| ("ALBUMARTIST", artist)))
                        .chain((0..4).filter(|bit| values & (1 << bit) != 0).map(|bit| ALL[bit]))
                        .collect()
                })
                .collect();
            let files: Vec<(&str, &[(&str, &str)])> = paths
                .iter()
                .zip(&fields)
                .map(|(path, fields)| (path.as_str(), fields.as_slice()))
                .collect();
            let chosen: Vec<&str> = paths
                .iter()
                .zip(&library)
                .filter(|(_, track)| track.4)
                .map(|(path, _)| path.as_str())
                .collect();
            let snapshot = snapshot(&files);

            let plan = plan_of(&snapshot, &chosen, ReplayGainOptions { again, track_only });
            let units = units(&plan);
            let at = |path: &str| paths.iter().position(|other| other == path).expect("made");

            let measured: Vec<&str> = units.iter().flat_map(|unit| unit.1.clone()).collect();
            prop_assert_eq!(measured.len(), measured.iter().collect::<HashSet<_>>().len());
            for &(album, ref tracks) in &units {
                prop_assert!(tracks.iter().any(|path| chosen.contains(path)));
                let first = &library[at(tracks[0])];
                if album {
                    let whole: Vec<&str> = paths
                        .iter()
                        .zip(&library)
                        .filter(|(_, track)| same_album(first, track))
                        .map(|(path, _)| path.as_str())
                        .collect();
                    prop_assert_eq!(tracks, &whole);
                } else {
                    prop_assert_eq!(tracks.len(), 1);
                    prop_assert!(track_only || first.1.is_none());
                }
            }
            for path in &chosen {
                let track = &library[at(path)];
                let skipped = !measured.contains(path);
                let has_values = if track_only || track.1.is_none() {
                    track.3 & 1 != 0
                } else {
                    library
                        .iter()
                        .filter(|other| same_album(track, other))
                        .all(|other| other.3 == 15)
                };
                prop_assert_eq!(skipped, !again && has_values, "{}", path);
            }
        }
    }

    #[test]
    fn a_plan_counts_its_albums_and_not_the_tracks_on_none() {
        let plan = planned(
            &[
                ("/1/a", &[("ALBUM", "One")]),
                ("/1/b", &[("ALBUM", "One")]),
                ("/2/c", &[("ALBUM", "Two")]),
                ("/3/d", &[]),
            ],
            &["/1/a", "/2/c", "/3/d"],
        );

        assert_eq!((plan.albums(), plan.len()), (2, 4));
    }

    fn written(gain_db: f64, peak: f64) -> (String, String) {
        let tags = values_of(Loudness { gain_db, peak }, None).applied(&Tags::default());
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
