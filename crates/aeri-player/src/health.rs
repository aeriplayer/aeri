//! What is wrong in the tags of the library: in one track's, across an album's, and the tracks it
//! holds more than once; and, as `aeri-library` finds them, what is wrong on disk.

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{FieldName, Tags};
use aeri_library::{FileProblem, FileReport, Snapshot, TagProblem, WritableTags};

/// The fields every track should have.
const REQUIRED: [&str; 5] = ["TITLE", "ARTIST", "ALBUM", "TRACKNUMBER", "DATE"];

/// One thing that is wrong, and the files it is wrong in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// What is wrong.
    pub kind: FindingKind,
    /// The files it is wrong in.
    pub paths: Box<[PathBuf]>,
}

/// What a check of the files found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HealthReport {
    /// What is wrong, in path order.
    pub findings: Box<[Finding]>,
    /// Whether the check was stopped before it had looked at every file.
    pub stopped: bool,
}

impl From<FileReport> for HealthReport {
    fn from(report: FileReport) -> Self {
        Self {
            findings: report
                .findings
                .into_iter()
                .map(|found| Finding {
                    kind: FindingKind::File(found.problem),
                    paths: Box::from([found.path]),
                })
                .collect(),
            stopped: report.stopped,
        }
    }
}

/// The values one field has in one version of it, in file order.
type Values = Box<[Arc<str>]>;

/// What is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindingKind {
    /// A track lacks a field every track should have.
    Missing(FieldName),
    /// A track's tags hold something aeri refuses to write.
    Unwritable(TagProblem),
    /// A track or disc number is above its total.
    AboveTotal {
        /// `TRACKNUMBER` or `DISCNUMBER`.
        field: FieldName,
        /// The number.
        number: NonZeroU64,
        /// The total it is above.
        total: NonZeroU64,
    },
    /// The tracks of an album do not agree on something they share.
    Differs {
        /// What they do not agree on.
        field: AlbumField,
        /// Each version the tracks have, once.
        versions: Box<[Values]>,
    },
    /// An album has several artists and no album artist.
    NoAlbumArtist {
        /// Each artist, once.
        artists: Box<[Values]>,
    },
    /// Two titles of an album have the same disc and track number.
    SharedNumber {
        /// The disc.
        disc: NonZeroU64,
        /// The track number.
        track: NonZeroU64,
        /// Each title, once.
        titles: Box<[Values]>,
    },
    /// Several tracks have the same artist, title, album, disc number and track number, ignoring
    /// case and accents. What they hold is given as the first of them spells it.
    Duplicates {
        /// The artists.
        artists: Box<[Arc<str>]>,
        /// The titles.
        titles: Box<[Arc<str>]>,
        /// The albums.
        albums: Box<[Arc<str>]>,
    },
    /// A file or folder of the library is wrong on disk.
    File(FileProblem),
}

/// What the tracks of an album share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumField {
    /// The spelling of `ALBUM`.
    Name,
    /// `ALBUMARTIST`.
    Artist,
    /// `DATE`.
    Date,
    /// `TOTALTRACKS`, on one disc.
    TrackTotal {
        /// The disc.
        disc: NonZeroU64,
    },
    /// `TOTALDISCS`.
    DiscTotal,
}

/// Each number with its total.
const NUMBERS: [(&str, &str); 2] = [("TRACKNUMBER", "TOTALTRACKS"), ("DISCNUMBER", "TOTALDISCS")];

/// What is wrong in the tags of the tracks in `snapshot`.
///
/// First comes what is wrong in one track's own tags, track by track in path order, then what is
/// wrong across an album, album by album in folder order, then each group of duplicate tracks, in
/// the order of their first paths.
///
/// An album is the tracks of one folder whose `ALBUM` is the same ignoring case and accents. A
/// track without a `DISCNUMBER` is on disc 1. A field whose values are all blank counts as
/// absent.
///
/// A track whose file the library could not read is left out: it has no tags that came from the
/// file.
#[must_use]
pub fn tag_findings(snapshot: &Snapshot) -> Vec<Finding> {
    let mut tracks: Vec<(&Path, &Tags)> = snapshot
        .tracks()
        .iter()
        .filter(|track| track.properties.codec.is_some())
        .filter_map(|track| Some((track.source.file()?, &track.tags)))
        .collect();
    tracks.sort_unstable_by_key(|(path, _)| *path);

    let mut findings: Vec<Finding> = tracks
        .iter()
        .flat_map(|(path, tags)| {
            of_track(tags).map(|kind| Finding {
                kind,
                paths: Box::from([path.to_path_buf()]),
            })
        })
        .collect();

    let mut albums: BTreeMap<_, Vec<(&Path, &Tags)>> = BTreeMap::new();
    for &(path, tags) in &tracks {
        if has(tags, "ALBUM") {
            albums
                .entry((path.parent(), tags.folded("ALBUM")))
                .or_default()
                .push((path, tags));
        }
    }
    findings.extend(albums.values().flat_map(|album| of_album(album)));
    findings.extend(duplicates(&tracks));
    findings
}

/// What two tracks share when they are the same track.
#[derive(PartialEq, Eq, Hash)]
struct Identity<'a> {
    artists: &'a [Arc<str>],
    titles: &'a [Arc<str>],
    albums: &'a [Arc<str>],
    disc: Position<'a>,
    track: Position<'a>,
}

/// Where a disc or track number puts a track. One that is not a number is compared as text, so
/// that it matches neither a number nor a track without one.
#[derive(PartialEq, Eq, Hash)]
enum Position<'a> {
    Absent,
    Number(u64),
    Text(&'a str),
}

impl<'a> Position<'a> {
    fn of(tags: &'a Tags, field: &str) -> Self {
        tags.folded(field)
            .iter()
            .find(|value| !value.trim().is_empty())
            .map_or(Self::Absent, |value| {
                value.parse().map_or(Self::Text(value), Self::Number)
            })
    }
}

/// The tracks, in path order, that are held more than once.
fn duplicates(tracks: &[(&Path, &Tags)]) -> Vec<Finding> {
    let mut same: HashMap<Identity, Vec<(&Path, &Tags)>> = HashMap::new();
    for &(path, tags) in tracks {
        if !["ARTIST", "TITLE", "ALBUM"]
            .into_iter()
            .all(|field| has(tags, field))
        {
            continue;
        }
        let disc = match Position::of(tags, "DISCNUMBER") {
            Position::Absent => Position::Number(1),
            disc => disc,
        };
        let identity = Identity {
            artists: tags.folded("ARTIST"),
            titles: tags.folded("TITLE"),
            albums: tags.folded("ALBUM"),
            disc,
            track: Position::of(tags, "TRACKNUMBER"),
        };
        same.entry(identity).or_default().push((path, tags));
    }
    let mut groups: Vec<_> = same.into_values().filter(|group| group.len() > 1).collect();
    groups.sort_unstable_by_key(|group| group.first().map(|(path, _)| *path));
    groups
        .into_iter()
        .filter_map(|group| {
            let (_, tags) = group.first()?;
            Some(Finding {
                kind: FindingKind::Duplicates {
                    artists: tags.get("ARTIST").into(),
                    titles: tags.get("TITLE").into(),
                    albums: tags.get("ALBUM").into(),
                },
                paths: group.iter().map(|(path, _)| path.to_path_buf()).collect(),
            })
        })
        .collect()
}

/// What is wrong in one track's own tags.
fn of_track(tags: &Tags) -> impl Iterator<Item = FindingKind> {
    let missing = REQUIRED
        .into_iter()
        .filter(|field| !has(tags, field))
        .map(|field| FindingKind::Missing(FieldName::from(field)));
    let unwritable = WritableTags::try_from(tags)
        .err()
        .into_iter()
        .flat_map(|error| error.problems)
        .map(FindingKind::Unwritable);
    let above = NUMBERS.into_iter().filter_map(|(field, total_field)| {
        let number = number(tags.get(field))?;
        let total = self::number(tags.get(total_field)).filter(|total| number > *total)?;
        Some(FindingKind::AboveTotal {
            field: FieldName::from(field),
            number,
            total,
        })
    });
    missing.chain(unwritable).chain(above)
}

/// Whether the track has the field: a value that is not blank.
fn has(tags: &Tags, field: &str) -> bool {
    any_text(tags.get(field))
}

fn any_text(values: &[Arc<str>]) -> bool {
    values.iter().any(|value| !value.trim().is_empty())
}

/// The number above zero that a field's first value is, if it is one.
fn number(values: &[Arc<str>]) -> Option<NonZeroU64> {
    values.first()?.parse().ok()
}

/// What the tracks of one album, in path order, do not agree on.
fn of_album(album: &[(&Path, &Tags)]) -> Vec<Finding> {
    let paths = |tracks: &[(&Path, &Tags)]| -> Box<[PathBuf]> {
        tracks.iter().map(|(path, _)| path.to_path_buf()).collect()
    };
    let all = || album.iter().map(|(_, tags)| *tags);
    let exact = |field| versions(all().map(|tags| (tags.get(field), tags.get(field))));
    let mut findings = Vec::new();
    let mut differ = |field, found: Option<Box<[Values]>>, tracks| {
        findings.extend(found.map(|versions| Finding {
            kind: FindingKind::Differs { field, versions },
            paths: paths(tracks),
        }));
    };

    differ(AlbumField::Name, exact("ALBUM"), album);
    differ(AlbumField::Artist, exact("ALBUMARTIST"), album);
    differ(AlbumField::Date, exact("DATE"), album);
    differ(AlbumField::DiscTotal, totals(all(), "TOTALDISCS"), album);

    let mut discs: BTreeMap<NonZeroU64, Vec<(&Path, &Tags)>> = BTreeMap::new();
    let mut numbered: BTreeMap<(NonZeroU64, NonZeroU64), Vec<(&Path, &Tags)>> = BTreeMap::new();
    for &(path, tags) in album {
        let Some(disc) = disc(tags) else { continue };
        discs.entry(disc).or_default().push((path, tags));
        if let Some(track) = number(tags.get("TRACKNUMBER"))
            && has(tags, "TITLE")
        {
            numbered
                .entry((disc, track))
                .or_default()
                .push((path, tags));
        }
    }
    for (disc, tracks) in &discs {
        let found = totals(tracks.iter().map(|(_, tags)| *tags), "TOTALTRACKS");
        differ(AlbumField::TrackTotal { disc: *disc }, found, tracks);
    }

    if !all().any(|tags| has(tags, "ALBUMARTIST"))
        && let Some(artists) =
            versions(all().map(|tags| (tags.folded("ARTIST"), tags.get("ARTIST"))))
    {
        findings.push(Finding {
            kind: FindingKind::NoAlbumArtist { artists },
            paths: paths(album),
        });
    }

    findings.extend(numbered.into_iter().filter_map(|((disc, track), tracks)| {
        let titles = tracks
            .iter()
            .map(|(_, tags)| (tags.folded("TITLE"), tags.get("TITLE")));
        Some(Finding {
            kind: FindingKind::SharedNumber {
                disc,
                track,
                titles: versions(titles)?,
            },
            paths: paths(&tracks),
        })
    }));
    findings
}

/// The disc a track is on: the first without a `DISCNUMBER`, and none when it is not a number.
fn disc(tags: &Tags) -> Option<NonZeroU64> {
    let values = tags.get("DISCNUMBER");
    if any_text(values) {
        number(values)
    } else {
        Some(NonZeroU64::MIN)
    }
}

/// The [`versions`] of a total, in which `09` is `9`.
fn totals<'a>(tracks: impl Iterator<Item = &'a Tags>, field: &str) -> Option<Box<[Values]>> {
    versions(tracks.map(|tags| {
        let values = tags.get(field);
        let key: Vec<&str> = values
            .iter()
            .map(|value| value.trim_start_matches('0'))
            .collect();
        (key, values)
    }))
}

/// One of the values for each key, in key order, when there are several keys. A track without the
/// field has no version of it.
fn versions<'a, K: Ord>(
    tracks: impl Iterator<Item = (K, &'a [Arc<str>])>,
) -> Option<Box<[Values]>> {
    let mut found = BTreeMap::new();
    for (key, values) in tracks.filter(|(_, values)| any_text(values)) {
        found.entry(key).or_insert(values);
    }
    (found.len() > 1).then(|| found.into_values().map(Values::from).collect())
}
