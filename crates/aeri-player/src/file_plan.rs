//! Where renaming, moving, copying or converting puts each file, by a format.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use aeri_core::{
    AudioProperties, Change, ChangeSet, Conversion, Converter, FileChange, FolderNote, Source,
    StreamSpec, Track,
};
use aeri_library::{Snapshot, resolved};
use aeri_script::{EmptyName, Format};

use crate::folder_case::{
    Intent, OneFolder, Spelling, intents_of, one_folder_on_disk, settle_new_folders,
    with_folder_names,
};
use crate::folder_plan::{library_folder, with_folders};
use crate::tag_edit::UnplannableError;

/// What to do with the chosen files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    /// Each file stays in its folder and takes the last part of its path.
    Rename,
    /// Each file takes its whole path under a folder.
    Move {
        /// The folder. `None`: the library folder the file is in, the outermost one when
        /// folders are inside one another.
        to: Option<PathBuf>,
    },
    /// Each file is copied to its whole path under a folder, and the original stays as it is.
    Copy {
        /// The folder.
        to: PathBuf,
    },
    /// A copy of each file goes to its whole path under a folder, and the original stays as it
    /// is. A lossy file, or one already in the converter's format, is copied unchanged, and
    /// every other one is converted. `{codec}` and the extension are those of the copy.
    Convert {
        /// The folder.
        to: PathBuf,
        /// The program that makes the copies.
        converter: Arc<Converter>,
    },
}

/// The moves or copies a [`FileAction`] makes. Nothing is judged here that the disk has to say:
/// [`Player::check`](crate::Player::check) does that.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilePlan {
    /// One move for each file that gets another path, the other files that go along, the
    /// folders whose names change in case or Unicode form, and what becomes of the folders the
    /// moves leave. A folder that is spelled another way but keeps its name has a note. A copy
    /// has only the chosen files.
    pub changes: ChangeSet,
    /// Files that have no destination. A plan with any is not to be applied in part without
    /// the user's say.
    pub unplaced: Box<[Unplaced]>,
}

/// A file that has no destination.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unplaced {
    /// The file.
    pub path: PathBuf,
    /// Why.
    pub reason: PlaceError,
}

/// Why a file has no destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PlaceError {
    /// The format leaves a name empty.
    #[error("{0}; fill in the missing tags, or change the format")]
    Empty(#[from] EmptyName),
    /// The file states no length, so a converted copy could not be checked against it.
    #[error("it states no length, so a copy of it could not be checked")]
    UnknownLength,
    /// The file is in no library folder, and no other folder was given.
    #[error("it is in no library folder; give the folder to move it to")]
    OutsideLibrary,
}

/// Plans `action` on the files at `paths` as `snapshot` has them, naming them by `format`. A
/// path given twice counts once.
///
/// The folders of a move's destination are resolved on disk, so that the plan shows each as it
/// is there, and the folders files leave are read for their other files.
pub(crate) fn plan(
    snapshot: &Snapshot,
    paths: Vec<PathBuf>,
    action: &FileAction,
    format: &Format,
) -> io::Result<Result<FilePlan, UnplannableError>> {
    plan_on(snapshot, paths, action, format, &one_folder_on_disk)
}

/// [`plan`], with `one_folder` to say which spellings the disk takes for one folder.
fn plan_on(
    snapshot: &Snapshot,
    paths: Vec<PathBuf>,
    action: &FileAction,
    format: &Format,
    one_folder: OneFolder<'_>,
) -> io::Result<Result<FilePlan, UnplannableError>> {
    let given = match action {
        FileAction::Move { to: Some(to) }
        | FileAction::Copy { to }
        | FileAction::Convert { to, .. } => Some(resolved(&path::absolute(to)?)),
        FileAction::Move { to: None } | FileAction::Rename => None,
    };
    let base_of = |path: &Path| {
        given
            .clone()
            .or_else(|| library_folder(snapshot.folders(), path).map(Path::to_owned))
    };
    let mut spelling = Spelling::new(one_folder);
    let mut seen = HashSet::new();
    let mut renames = Vec::new();
    let mut intents = BTreeMap::new();
    let mut conversions = BTreeMap::new();
    let mut unplaced = Vec::new();
    let mut unplannable = Vec::new();
    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let (Some(track), Some(stamp)) = (snapshot.get(&path), snapshot.stamp(&path)) else {
            unplannable.push(path);
            continue;
        };
        match action {
            FileAction::Rename => match format.render_file_name(track) {
                Ok(name) => {
                    let to = path.with_file_name(name);
                    renames.extend(FileChange::moved(path, stamp, to));
                }
                Err(error) => unplaced.push(Unplaced {
                    path,
                    reason: error.into(),
                }),
            },
            FileAction::Move { .. } | FileAction::Copy { .. } | FileAction::Convert { .. } => {
                let mut destination = |track: &Track| {
                    base_of(&path)
                        .ok_or(PlaceError::OutsideLibrary)
                        .and_then(|base| {
                            let relative = format.render_path(track)?;
                            let (to, wanted) = spelling.destination(&base, &relative);
                            Ok(Intent { stamp, to, wanted })
                        })
                };
                let destination = match action {
                    FileAction::Convert { converter, .. } if is_encoded(track, converter) => {
                        converted(track, &path, converter).and_then(|(copy, conversion)| {
                            let intent = destination(&copy)?;
                            conversions.insert(path.clone(), conversion);
                            Ok(intent)
                        })
                    }
                    _ => destination(track),
                };
                match destination {
                    Ok(intent) => {
                        intents.insert(path, intent);
                    }
                    Err(reason) => unplaced.push(Unplaced { path, reason }),
                }
            }
        }
    }
    if !unplannable.is_empty() {
        return Ok(Err(UnplannableError {
            paths: unplannable.into(),
        }));
    }
    let changes = match action {
        FileAction::Rename => with_folders(snapshot, renames, &HashSet::new()),
        FileAction::Move { .. } => {
            settle_new_folders(&mut intents, base_of, one_folder);
            with_folder_names(snapshot, &intents, &HashSet::new(), [])
        }
        FileAction::Copy { .. } => {
            settle_new_folders(&mut intents, base_of, one_folder);
            let copies = intents
                .into_iter()
                .filter_map(|(from, intent)| FileChange::copied(from, intent.stamp, intent.to));
            ChangeSet::new(copies).expect("each path once")
        }
        FileAction::Convert { .. } => {
            settle_new_folders(&mut intents, base_of, one_folder);
            conversion_set(intents, conversions)
        }
    };
    Ok(Ok(FilePlan {
        changes,
        unplaced: unplaced.into(),
    }))
}

/// The changes of a conversion: each file with a conversion is converted, and the others are
/// copied.
fn conversion_set(
    intents: BTreeMap<PathBuf, Intent>,
    mut conversions: BTreeMap<PathBuf, Conversion>,
) -> ChangeSet {
    let changes =
        intents
            .into_iter()
            .filter_map(|(from, intent)| match conversions.remove(&from) {
                Some(conversion) => {
                    FileChange::converted(from, intent.stamp, intent.to, conversion)
                }
                None => FileChange::copied_unchanged(from, intent.stamp, intent.to),
            });
    ChangeSet::new(changes).expect("each path once")
}

/// Whether `converter` is to encode `track`. A lossy file is only made worse by that, and one
/// already in the converter's format gains nothing.
fn is_encoded(track: &Track, converter: &Converter) -> bool {
    track
        .properties
        .codec
        .is_none_or(|original| !original.is_lossy() && original != converter.codec())
}

/// The converted copy `converter` makes of `track`, as a format is to name it, and what it
/// takes to make it. The copy has the original's tags and length; how it is encoded is known
/// only once it is made.
fn converted(
    track: &Track,
    path: &Path,
    converter: &Arc<Converter>,
) -> Result<(Track, Conversion), PlaceError> {
    let codec = converter.codec();
    let length = track.properties.duration.ok_or(PlaceError::UnknownLength)?;
    let mut copy = track.clone();
    copy.source = Source::File(path.with_extension(converter.extension()));
    copy.properties = AudioProperties::default();
    copy.properties.codec = Some(codec);
    copy.properties.duration = Some(length);
    let sound = track
        .properties
        .sample_rate
        .zip(track.properties.channels)
        .map(|(sample_rate, channels)| StreamSpec {
            sample_rate,
            channels,
        });
    let conversion = Conversion {
        tags: track.tags.clone(),
        length,
        sound,
        converter: Arc::clone(converter),
    };
    Ok((copy, conversion))
}

/// The chosen changes of `changes` except those of `left_out`, with what goes along with them
/// and what their folders are named found again.
pub(crate) fn leave_out(
    snapshot: &Snapshot,
    changes: &ChangeSet,
    left_out: Vec<PathBuf>,
) -> ChangeSet {
    let left_out: HashSet<PathBuf> = left_out.into_iter().collect();
    // A copy takes nothing along, so there is nothing to plan again, and what goes to the Trash
    // is no move to plan.
    let as_they_are = changes.files().iter().any(|file| match file.change() {
        Change::Copy { .. }
        | Change::CopyUnchanged { .. }
        | Change::Convert { .. }
        | Change::Trash
        | Change::TrashFolder { .. } => true,
        Change::Tags(_) | Change::Move { .. } | Change::FolderName { .. } => false,
    });
    if as_they_are {
        return changes.filtered(|file| !left_out.contains(file.path()));
    }
    let mut intents = intents_of(snapshot, changes);
    intents.retain(|path, _| !left_out.contains(path));
    let kept = changes
        .folders()
        .iter()
        .filter(|note| matches!(note, FolderNote::KeepsName(..)))
        .cloned();
    with_folder_names(snapshot, &intents, &left_out, kept)
}

#[cfg(test)]
mod tests;
