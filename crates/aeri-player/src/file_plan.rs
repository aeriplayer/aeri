//! Where renaming or moving puts each file, by a format.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{self, Component, Path, PathBuf};

use aeri_core::{ChangeSet, FileChange, name_key};
use aeri_library::{Snapshot, resolved};
use aeri_script::{EmptyName, Format};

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
}

/// The moves a [`FileAction`] makes, and what it says about the files it does not move as the
/// format asks. Nothing is judged here that the disk has to say:
/// [`Player::check`](crate::Player::check) does that.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilePlan {
    /// One move for each file that gets another path, the other files that go along, and what
    /// becomes of the folders they leave.
    pub changes: ChangeSet,
    /// Files with a folder, now or where they go, that the format spells in another case or
    /// Unicode form. The folder keeps its name: a file in it stays in it, though it may still
    /// move within it.
    pub kept_folders: Box<[PathBuf]>,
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
    let given = match action {
        FileAction::Move { to: Some(to) } => Some(resolved(&path::absolute(to)?)),
        FileAction::Move { to: None } | FileAction::Rename => None,
    };
    let mut seen = HashSet::new();
    let mut changes = Vec::new();
    let mut kept_folders = Vec::new();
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
        let destination = match action {
            FileAction::Rename => format
                .render_file_name(track)
                .map(|name| (path.with_file_name(name), false))
                .map_err(PlaceError::from),
            FileAction::Move { .. } => given
                .as_deref()
                .or_else(|| library_folder(snapshot.folders(), &path))
                .ok_or(PlaceError::OutsideLibrary)
                .and_then(|base| {
                    let relative = format.render_path(track)?;
                    let kept = path
                        .strip_prefix(base)
                        .map_or_else(|_| relative.clone(), |now| keeping_folders(now, &relative));
                    let to = as_on_disk(&base.join(kept));
                    let wanted = base.join(relative);
                    let differs = to.as_os_str() != wanted.as_os_str()
                        && same_name(to.as_os_str(), wanted.as_os_str());
                    Ok((to, differs))
                }),
        };
        match destination {
            Ok((to, kept)) => {
                if kept {
                    kept_folders.push(path.clone());
                }
                changes.extend(FileChange::moved(path, stamp, to));
            }
            Err(reason) => unplaced.push(Unplaced { path, reason }),
        }
    }
    if !unplannable.is_empty() {
        return Ok(Err(UnplannableError {
            paths: unplannable.into(),
        }));
    }
    Ok(Ok(FilePlan {
        changes: with_folders(snapshot, changes, &HashSet::new()),
        kept_folders: kept_folders.into(),
        unplaced: unplaced.into(),
    }))
}

/// The chosen changes of `changes` except those of `left_out`, with what goes along with them
/// found again.
pub(crate) fn leave_out(
    snapshot: &Snapshot,
    changes: &ChangeSet,
    left_out: Vec<PathBuf>,
) -> ChangeSet {
    let left_out: HashSet<PathBuf> = left_out.into_iter().collect();
    let chosen = changes
        .files()
        .iter()
        .filter(|file| !file.is_along() && !left_out.contains(file.path()))
        .cloned()
        .collect();
    with_folders(snapshot, chosen, &left_out)
}

/// `to` with the folders it already has spelled as the disk has them, links resolved: where a
/// move there ends up.
fn as_on_disk(to: &Path) -> PathBuf {
    match (to.parent(), to.file_name()) {
        (Some(folder), Some(name)) => resolved(folder).join(name),
        _ => to.to_owned(),
    }
}

/// `wanted`, but with each leading folder that `now` has under another case or Unicode form
/// spelled as `now` has it. A disk that ignores those has one folder for both, and a move
/// cannot rename it.
fn keeping_folders(now: &Path, wanted: &Path) -> PathBuf {
    let folders = |path: &Path| -> Vec<OsString> {
        path.parent()
            .into_iter()
            .flat_map(Path::components)
            .map(Component::as_os_str)
            .map(OsStr::to_owned)
            .collect()
    };
    let mut now = folders(now).into_iter();
    let mut same = true;
    let mut path = PathBuf::new();
    for folder in folders(wanted) {
        let current = now.next().filter(|_| same);
        match current {
            Some(current) if same_name(&current, &folder) => path.push(current),
            _ => {
                same = false;
                path.push(folder);
            }
        }
    }
    path.extend(wanted.file_name());
    path
}

/// Whether two names are one on a disk that ignores case and Unicode form.
fn same_name(one: &OsStr, other: &OsStr) -> bool {
    match (one.to_str(), other.to_str()) {
        (Some(one), Some(other)) => name_key(one) == name_key(other),
        _ => one == other,
    }
}

#[cfg(test)]
mod tests;
