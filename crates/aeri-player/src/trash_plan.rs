//! What goes to the Trash: the chosen files, and each folder whole that holds no other audio.
//!
//! A folder goes whole only strictly inside a library folder, so that neither a library folder
//! nor anything outside one takes a file nobody chose with it. It is the highest folder whose
//! audio files, on the disk and below it too, are all chosen.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use aeri_core::{ChangeSet, FileChange, FileStamp, FolderNote, StayReason, StayingFile};
use aeri_library::{Snapshot, is_finders};

use crate::folder_plan::{Disk, is_audio_on_disk, library_folder};
use crate::tag_edit::UnplannableError;

/// A change for each of the files at `paths`, as `snapshot` has them, or for the folder that
/// takes several of them, and what of their folders stays. A path given twice counts once.
///
/// The folders the files are in are read for what else they hold.
pub(crate) fn plan(
    snapshot: &Snapshot,
    paths: Vec<PathBuf>,
) -> Result<ChangeSet, UnplannableError> {
    let mut chosen = BTreeMap::new();
    let mut unplannable = Vec::new();
    for path in paths {
        match (snapshot.get(&path), snapshot.stamp(&path)) {
            (Some(_), Some(stamp)) => {
                chosen.insert(path, stamp);
            }
            _ => unplannable.push(path),
        }
    }
    if !unplannable.is_empty() {
        return Err(UnplannableError {
            paths: unplannable.into(),
        });
    }

    let candidates = candidates(snapshot.folders(), chosen.keys());
    let disk = Disk::read(&candidates);
    let is_audio = |file: &Path| {
        chosen.contains_key(file) || snapshot.get(file).is_some() || is_audio_on_disk(&disk, file)
    };

    let mut changes = Vec::new();
    // The folders that go whole. Each comes before those in it, which go with it.
    let mut whole: BTreeSet<&Path> = BTreeSet::new();
    let mut taken = HashSet::new();
    for folder in &candidates {
        if folder.ancestors().any(|above| whole.contains(above)) || !disk.is_listed(folder) {
            continue;
        }
        // Every file chosen below it has to be there to go with it.
        let below: Vec<&PathBuf> = chosen
            .range::<Path, _>((Bound::Excluded(folder.as_path()), Bound::Unbounded))
            .map(|(file, _)| file)
            .take_while(|file| file.starts_with(folder))
            .collect();
        if !disk
            .files_below(folder, is_audio)
            .all(|file| chosen.contains_key(file))
            || !below.iter().all(|file| disk.has_file(file))
        {
            continue;
        }
        match contents(&disk, folder, &chosen) {
            Ok((stamp, files)) => {
                whole.insert(folder);
                taken.extend(below);
                changes.push(FileChange::trashed_folder(folder.clone(), stamp, files));
            }
            Err(error) => {
                tracing::warn!(%error, "a folder that cannot be looked at does not go whole");
            }
        }
    }

    let alone: Vec<(&PathBuf, FileStamp)> = chosen
        .iter()
        .filter(|(file, _)| !taken.contains(file))
        .map(|(file, &stamp)| (file, stamp))
        .collect();
    let gone: HashSet<&Path> = alone
        .iter()
        .map(|(file, _)| file.as_path())
        .chain(whole.iter().copied())
        .collect();
    // The folders of the files that go alone, and those inside a library folder that stay.
    let keeping: BTreeSet<&Path> = alone
        .iter()
        .filter_map(|(file, _)| file.parent())
        .chain(candidates.iter().map(PathBuf::as_path))
        .filter(|folder| !folder.ancestors().any(|above| whole.contains(above)))
        .collect();
    let notes: Vec<FolderNote> = keeping
        .into_iter()
        .filter(|folder| others_stay(folder, &gone))
        .map(|folder| FolderNote::OthersStay(folder.to_owned()))
        .collect();
    changes.extend(
        alone
            .into_iter()
            .map(|(file, stamp)| FileChange::trashed(file.clone(), stamp)),
    );
    let staying = disk.unreadable().map(|(folder, error)| StayingFile {
        path: folder.to_owned(),
        reason: StayReason::Unreadable(error),
    });

    // Each path was taken once, and no folder in another that goes.
    ChangeSet::new(changes)
        .map(|changes| changes.with_staying(staying).with_folders(notes))
        .map_err(|duplicate| UnplannableError {
            paths: Box::new([duplicate.path]),
        })
}

/// The folders that may go whole: those above a file of `chosen` and strictly inside its library
/// folder, which are no library folder and hold none, and are reached through no link.
fn candidates<'a>(
    library: &[PathBuf],
    chosen: impl Iterator<Item = &'a PathBuf>,
) -> BTreeSet<PathBuf> {
    let mut candidates = BTreeSet::new();
    for file in chosen {
        let Some(root) = library_folder(library, file) else {
            continue;
        };
        let Some(within) = file
            .parent()
            .and_then(|parent| parent.strip_prefix(root).ok())
        else {
            continue;
        };
        let mut folder = root.to_owned();
        // Outermost first: a link leads out of the library folder, for all that is below it.
        for name in within.components() {
            folder.push(name);
            if !fs_err::symlink_metadata(&folder).is_ok_and(|metadata| metadata.is_dir()) {
                break;
            }
            if !library.iter().any(|other| other.starts_with(&folder)) {
                candidates.insert(folder.clone());
            }
        }
    }
    candidates
}

/// The stamp of `folder`, and what goes with it: every file in it and below it, each with the
/// stamp the library has read it with, where it was chosen, or else the one it has now.
fn contents(
    disk: &Disk,
    folder: &Path,
    chosen: &BTreeMap<PathBuf, FileStamp>,
) -> io::Result<(FileStamp, Vec<(PathBuf, FileStamp)>)> {
    let stamp = |path: &Path| FileStamp::of(&fs_err::symlink_metadata(path)?);
    let files = disk
        .files_below(folder, |file| !file.file_name().is_some_and(is_finders))
        .map(|file| {
            let read = chosen.get(file).copied();
            let stamp = read.map_or_else(|| stamp(file), Ok)?;
            Ok((file.to_owned(), stamp))
        })
        .collect::<io::Result<_>>()?;
    Ok((stamp(folder)?, files))
}

/// Whether `folder` holds anything but what is in `gone` and the Finder's files. One that cannot
/// be listed may hold more.
fn others_stay(folder: &Path, gone: &HashSet<&Path>) -> bool {
    let stays = || -> io::Result<bool> {
        for entry in fs_err::read_dir(folder)? {
            let entry = entry?;
            if !is_finders(&entry.file_name()) && !gone.contains(entry.path().as_path()) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    stays().unwrap_or(true)
}
