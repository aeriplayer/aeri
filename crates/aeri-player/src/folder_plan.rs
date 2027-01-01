//! What moves do to the folders they take files from: which other files go along, and which
//! folders are left empty.
//!
//! A folder's other files go along when every audio file in it and below it, on the disk, moves,
//! and the subfolders keep their names. This happens, and folders are removed, only strictly
//! inside a library folder, so neither a library folder itself nor anything outside one is ever
//! emptied of files nobody chose.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use aeri_core::{Change, ChangeSet, FileChange, FileStamp, FolderNote, StayReason, StayingFile};
use aeri_library::Snapshot;

use crate::paths::is_audio;

/// The Finder's own file, which counts as nothing.
const FINDER_FILE: &str = ".DS_Store";

/// `chosen`, the changes of the files the user picked, with the other files that go along with
/// their moves and what becomes of their folders. The files in `left_out` stay where they are.
pub(crate) fn with_folders(
    snapshot: &Snapshot,
    chosen: Vec<FileChange>,
    left_out: &HashSet<PathBuf>,
) -> ChangeSet {
    let mut moves: BTreeMap<PathBuf, PathBuf> = chosen
        .iter()
        .filter_map(|file| match file.change() {
            Change::Move { to } => Some((file.path().to_owned(), to.clone())),
            Change::Tags(_)
            | Change::Copy { .. }
            | Change::CopyUnchanged { .. }
            | Change::Convert { .. }
            | Change::FolderName { .. }
            | Change::Trash
            | Change::TrashFolder { .. } => None,
        })
        .collect();
    let candidates = candidates(snapshot.folders(), &moves);
    let disk = Disk::read(&candidates);
    // A track is audio whatever its name, chosen or not.
    let chosen_paths: HashSet<PathBuf> = moves.keys().cloned().collect();
    let is_audio = |file: &Path| {
        chosen_paths.contains(file) || snapshot.get(file).is_some() || is_audio_on_disk(&disk, file)
    };
    let Targets {
        taking: targets,
        with_audio,
    } = disk.targets(&candidates, &moves, is_audio);

    let mut changes = chosen;
    let mut stay = BTreeSet::new();
    let mut unreadable = Vec::new();
    for file in &disk.files {
        if is_audio(file) || disk.is_nothing(file) || left_out.contains(file) {
            continue;
        }
        // The outermost folder that takes its files with it.
        let target = disk
            .above(file)
            .filter_map(|folder| targets.get_key_value(folder))
            .last();
        match target {
            // Into a folder inside the one it leaves, a file already there stays as it is.
            Some((folder, to)) if !(to.starts_with(folder) && file.starts_with(to)) => {
                let Ok(within) = file.strip_prefix(folder) else {
                    continue;
                };
                let to = to.join(within);
                match stamp(file) {
                    Ok(stamp) => {
                        changes.extend(FileChange::moved_along(file.clone(), stamp, to));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "a file that cannot be looked at stays");
                        unreadable.push(StayingFile {
                            path: file.clone(),
                            reason: StayReason::Unreadable(error.kind()),
                        });
                    }
                }
            }
            Some(_) => {}
            None => {
                let owner = disk.above(file).find(|folder| with_audio.contains(*folder));
                if let Some(owner) = owner.filter(|owner| candidates.contains(*owner)) {
                    stay.insert(owner.to_owned());
                }
            }
        }
    }

    let changes =
        ChangeSet::new(changes).expect("a file that goes along is not one that was chosen");
    let mut staying = aeri_library::staying(&changes);
    let stays: HashSet<&Path> = staying.iter().map(|file| file.path.as_path()).collect();
    let changes = changes.filtered(|file| !stays.contains(file.path()));
    moves.extend(
        changes
            .files()
            .iter()
            .filter_map(|file| match file.change() {
                Change::Move { to } => Some((file.path().to_owned(), to.clone())),
                Change::Tags(_)
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::FolderName { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => None,
            }),
    );

    let emptied = disk.emptied(snapshot.folders(), &moves, aeri_library::makes_companion);
    staying.extend(unreadable);
    // A folder that cannot be listed may hold audio, so nothing above it gives up its other
    // files: it is why, and is named.
    staying.extend(disk.unreadable.iter().map(|(folder, &error)| StayingFile {
        path: folder.clone(),
        reason: StayReason::Unreadable(error),
    }));
    staying.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let notes = emptied
        .into_iter()
        .map(FolderNote::Emptied)
        .chain(stay.into_iter().map(FolderNote::OthersStay));
    changes.with_staying(staying).with_folders(notes)
}

/// Whether `file`, on the disk, is audio by its name.
pub(crate) fn is_audio_on_disk(disk: &Disk, file: &Path) -> bool {
    is_audio(file) && !disk.is_nothing(file)
}

/// The outermost library folder `path` is in: one inside another is part of it.
pub(crate) fn library_folder<'a>(folders: &'a [PathBuf], path: &Path) -> Option<&'a Path> {
    folders
        .iter()
        .filter(|folder| path.starts_with(folder))
        .min_by_key(|folder| folder.as_os_str().len())
        .map(PathBuf::as_path)
}

/// The folders strictly inside a library folder that a move takes a file out of, or out of a
/// folder below.
fn candidates(library: &[PathBuf], moves: &BTreeMap<PathBuf, PathBuf>) -> BTreeSet<PathBuf> {
    moves
        .iter()
        .filter(|(from, to)| from.parent() != to.parent())
        .filter_map(|(from, _)| Some((from, library_folder(library, from)?)))
        .flat_map(|(from, root)| {
            from.ancestors()
                .skip(1)
                .take_while(move |folder| *folder != root)
                .map(Path::to_owned)
        })
        .collect()
}

fn stamp(file: &Path) -> io::Result<FileStamp> {
    FileStamp::of(&fs_err::symlink_metadata(file)?)
}

/// What the audio files say of the folders above them.
struct Targets {
    /// For each candidate whose audio files all move into one folder with their subfolders
    /// kept, that folder.
    taking: BTreeMap<PathBuf, PathBuf>,
    /// The folders with an audio file in them or below them, or that may have one.
    with_audio: BTreeSet<PathBuf>,
}

/// What is on the disk in the candidate folders and below them.
#[derive(Default)]
pub(crate) struct Disk {
    /// Every folder, each after the one it is in.
    folders: BTreeSet<PathBuf>,
    /// Everything else, links included, which are not followed.
    files: BTreeSet<PathBuf>,
    /// The folders that could not be listed, which may hold anything, and why.
    unreadable: BTreeMap<PathBuf, io::ErrorKind>,
}

impl Disk {
    pub(crate) fn read(candidates: &BTreeSet<PathBuf>) -> Self {
        let mut disk = Self::default();
        let mut unread: Vec<PathBuf> = candidates
            .iter()
            .filter(|folder| {
                folder
                    .parent()
                    .is_none_or(|parent| !candidates.contains(parent))
            })
            .cloned()
            .collect();
        while let Some(folder) = unread.pop() {
            match disk.list(&folder, &mut unread) {
                Ok(()) => {
                    disk.folders.insert(folder);
                }
                Err(error) => {
                    tracing::warn!(%error, "a folder that cannot be listed keeps its files");
                    disk.folders.insert(folder.clone());
                    disk.unreadable.insert(folder, error.kind());
                }
            }
        }
        disk
    }

    fn list(&mut self, folder: &Path, folders: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs_err::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else {
                self.files.insert(entry.path());
            }
        }
        Ok(())
    }

    /// Whether `folder` was read, with all below it.
    pub(crate) fn is_listed(&self, folder: &Path) -> bool {
        self.folders.contains(folder)
            && !self
                .unreadable
                .keys()
                .any(|other| other.starts_with(folder))
    }

    /// Whether a file, or a link, was found at `path`.
    pub(crate) fn has_file(&self, path: &Path) -> bool {
        self.files.contains(path)
    }

    /// The folders that could not be listed, and why.
    pub(crate) fn unreadable(&self) -> impl Iterator<Item = (&Path, io::ErrorKind)> {
        self.unreadable
            .iter()
            .map(|(folder, &error)| (folder.as_path(), error))
    }

    /// The files in `folder` and below it that `wanted` accepts.
    pub(crate) fn files_below<'a>(
        &'a self,
        folder: &'a Path,
        wanted: impl Fn(&Path) -> bool + 'a,
    ) -> impl Iterator<Item = &'a Path> {
        // Path order puts what is below a folder right after it, so nothing else is looked at.
        self.files
            .range::<Path, _>((Bound::Excluded(folder), Bound::Unbounded))
            .map(PathBuf::as_path)
            .take_while(move |file| file.starts_with(folder))
            .filter(move |file| wanted(file))
    }

    /// The folders that were read above `path`, innermost first.
    fn above<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a Path> {
        path.ancestors()
            .skip(1)
            .take_while(|folder| self.folders.contains(*folder))
    }

    /// Whether `file` is the Finder's, or the `._` companion that macOS keeps beside a file on a
    /// disk without attributes. A companion goes with its file on every disk.
    fn is_nothing(&self, file: &Path) -> bool {
        file.file_name() == Some(OsStr::new(FINDER_FILE))
            || companion_of(file).is_some_and(|owner| self.files.contains(&owner))
    }

    fn targets(
        &self,
        candidates: &BTreeSet<PathBuf>,
        moves: &BTreeMap<PathBuf, PathBuf>,
        is_audio: impl Fn(&Path) -> bool,
    ) -> Targets {
        // `None` once two audio files disagree, or one does not move.
        let mut targets: BTreeMap<&Path, Option<&Path>> = BTreeMap::new();
        for folder in self.unreadable.keys() {
            targets.insert(folder, None);
            targets.extend(self.above(folder).map(|above| (above, None)));
        }
        for audio in self.files.iter().filter(|file| is_audio(file)) {
            let destination = moves.get(audio).and_then(|to| to.parent());
            for folder in self.above(audio) {
                let target = destination.and_then(|destination| {
                    let below = audio.parent()?.strip_prefix(folder).ok()?;
                    without_end(destination, below)
                });
                targets
                    .entry(folder)
                    .and_modify(|known| *known = known.filter(|known| Some(*known) == target))
                    .or_insert(target);
            }
        }
        let with_audio = targets.keys().map(|folder| folder.to_path_buf()).collect();
        let taking = targets
            .into_iter()
            .filter(|(folder, _)| candidates.contains(*folder))
            .filter_map(|(folder, target)| Some((folder, target?)))
            .filter(|(folder, target)| folder != target)
            .map(|(folder, target)| (folder.to_owned(), target.to_owned()))
            .collect();
        Targets { taking, with_audio }
    }

    /// The folders `moves` leave empty, each after the one it is in.
    fn emptied(
        &self,
        library: &[PathBuf],
        moves: &BTreeMap<PathBuf, PathBuf>,
        makes_companion: impl Fn(&Path, &Path) -> bool,
    ) -> Vec<PathBuf> {
        let mut kept: HashSet<&Path> = HashSet::new();
        let mut left: HashSet<&Path> = HashSet::new();
        for folder in self.unreadable.keys() {
            kept.insert(folder);
            kept.extend(self.above(folder));
        }
        // A library folder stays, and so does what it is in.
        for folder in library {
            kept.extend(folder.ancestors());
        }
        for to in moves.values() {
            kept.extend(to.ancestors().skip(1));
        }
        // Nothing can be removed from a read-only folder, a folder in it included.
        for folder in &self.folders {
            if !folder.parent().is_some_and(aeri_library::can_remove_from) {
                kept.insert(folder);
                kept.extend(self.above(folder));
            }
        }
        for file in &self.files {
            // A `._` companion goes where its file goes.
            let file_or_owner = companion_of(file)
                .filter(|owner| self.files.contains(owner))
                .unwrap_or_else(|| file.clone());
            if let Some(to) = moves.get(&file_or_owner) {
                left.extend(self.above(file));
                // It replaces nothing on the way, so it stays when another file's is there, or
                // the system puts one there for the file that has just arrived.
                if file_or_owner != *file
                    && (!moves.contains_key(to)
                        && companion(to).is_some_and(|there| there.symlink_metadata().is_ok())
                        || makes_companion(&file_or_owner, to))
                {
                    kept.extend(self.above(file));
                }
            } else if file_or_owner.file_name() != Some(OsStr::new(FINDER_FILE))
                || !file.parent().is_some_and(aeri_library::can_remove_from)
            {
                kept.extend(self.above(file));
            }
        }
        let mut emptied: Vec<PathBuf> = Vec::new();
        let mut gone: HashSet<&Path> = HashSet::new();
        for folder in &self.folders {
            let goes_with_parent = folder.parent().is_some_and(|parent| gone.contains(parent));
            if !kept.contains(folder.as_path())
                && (left.contains(folder.as_path()) || goes_with_parent)
            {
                gone.insert(folder);
                emptied.push(folder.clone());
            }
        }
        emptied
    }
}

/// The file that `file` would be the `._` companion of.
fn companion_of(file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_str()?.strip_prefix("._")?;
    Some(file.with_file_name(name))
}

/// Where macOS keeps the `._` companion of `file`.
fn companion(file: &Path) -> Option<PathBuf> {
    let mut name = OsString::from("._");
    name.push(file.file_name()?);
    Some(file.with_file_name(name))
}

/// `path` without the folders of `end` at its end; `None` when it does not end in them.
fn without_end<'a>(path: &'a Path, end: &Path) -> Option<&'a Path> {
    let start = path.ancestors().nth(end.components().count())?;
    (path.strip_prefix(start) == Ok(end)).then_some(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_companion_the_system_takes_the_place_of_keeps_its_folder() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        let old = root.join("Old");
        fs_err::create_dir(&old).expect("made");
        let track = old.join("x.flac");
        for file in [&track, &old.join("._x.flac")] {
            fs_err::write(file, "x").expect("written");
        }
        let disk = Disk::read(&BTreeSet::from([old.clone()]));
        let moves = BTreeMap::from([(track, root.join("Have/x.flac"))]);
        let library = [root.to_owned()];

        let emptied = |made: bool| disk.emptied(&library, &moves, |_, _| made);

        assert_eq!(emptied(false), [old]);
        assert_eq!(emptied(true), Vec::<PathBuf>::new());
    }
}
