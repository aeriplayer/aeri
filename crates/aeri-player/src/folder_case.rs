//! A folder the moves spell another way, in case or Unicode form alone. On a disk that has one
//! folder for both spellings, moving its files changes nothing, so the folder's own name
//! changes, and only when every audio file in it and below it, on the disk, is in the move and
//! those that are to be in it agree on the spelling.
//!
//! Moves are planned with the folders spelled as they are now, and [`with_folder_names`] then
//! gives every destination the names the folders are to have.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use aeri_core::{Change, ChangeSet, FileChange, FileStamp, FolderNote, KeepReason, name_key};
use aeri_library::{Snapshot, resolved};

use crate::folder_plan::{Disk, is_audio_on_disk, library_folder, with_folders};

/// Whether `one` and `other`, names in the folder `parent`, are one folder on its disk: what
/// planning asks of the disk about case and Unicode form.
pub(crate) type OneFolder<'a> = &'a dyn Fn(&Path, &OsStr, &OsStr) -> bool;

/// A file in the move.
#[derive(Debug, Clone)]
pub(crate) struct Intent {
    pub(crate) stamp: FileStamp,
    /// Where it goes, with the folders there are spelled as they are now.
    pub(crate) to: PathBuf,
    /// The same path with each folder spelled as the format has it.
    pub(crate) wanted: PathBuf,
}

/// The folders on the disk, listed once each however many files go into them.
pub(crate) struct Spelling<'a> {
    one_folder: OneFolder<'a>,
    /// Each folder's entries, under their names as a disk that ignores case compares them.
    listed: HashMap<PathBuf, HashMap<OsString, Vec<OsString>>>,
}

impl<'a> Spelling<'a> {
    pub(crate) fn new(one_folder: OneFolder<'a>) -> Self {
        Self {
            one_folder,
            listed: HashMap::new(),
        }
    }

    /// The destination of `relative`, a path below `base`, twice: where a move there ends up,
    /// with each folder that is there spelled as the disk has it and links resolved; and the
    /// same with each of those folders spelled as `relative` has it.
    pub(crate) fn destination(&mut self, base: &Path, relative: &Path) -> (PathBuf, PathBuf) {
        let mut to = base.to_owned();
        // Each folder spelled another way: how deep it is in `to`, and the other spelling.
        let mut respelled = Vec::new();
        let folders = relative.parent().into_iter().flat_map(Path::components);
        for folder in folders.map(Component::as_os_str) {
            let now = self.on_disk(&to, folder);
            to = resolved(&to.join(&now));
            // A link is resolved to a folder under another name, which is not this one.
            if now != folder && to.file_name() == Some(&now) {
                respelled.push((to.components().count() - 1, folder));
            }
        }
        to.extend(relative.file_name());
        let wanted = to
            .components()
            .enumerate()
            .map(|(depth, now)| {
                respelled
                    .iter()
                    .find(|(at, _)| *at == depth)
                    .map_or(now.as_os_str(), |(_, folder)| folder)
            })
            .collect();
        (to, wanted)
    }

    /// The name of the folder in `parent` that `name` is on its disk, or `name` when there is
    /// none.
    fn on_disk(&mut self, parent: &Path, name: &OsStr) -> OsString {
        let entries = self.listed.entry(parent.to_owned()).or_insert_with(|| {
            let mut entries: HashMap<OsString, Vec<OsString>> = HashMap::new();
            for entry in fs_err::read_dir(parent).into_iter().flatten().flatten() {
                let name = entry.file_name();
                entries.entry(key(&name)).or_default().push(name);
            }
            entries
        });
        let alike = entries.get(&key(name)).map_or(&[][..], Vec::as_slice);
        // The name as given comes first: where the disk keeps spellings apart, both can be there.
        if alike.iter().any(|entry| entry == name) {
            return name.to_owned();
        }
        alike
            .iter()
            .find(|entry| (self.one_folder)(parent, entry, name))
            .map_or_else(|| name.to_owned(), Clone::clone)
    }
}

/// `name` as a disk that ignores case and Unicode form compares it; a name that is not text is
/// its own.
fn key(name: &OsStr) -> OsString {
    name.to_str()
        .map_or_else(|| name.to_owned(), |name| name_key(name).into())
}

/// Whether two names are one on a disk that ignores case and Unicode form.
pub(crate) fn same_name(one: &OsStr, other: &OsStr) -> bool {
    key(one) == key(other)
}

/// Asks the disk. Where neither folder is there yet, the nearest one above that is says how
/// its disk compares names.
pub(crate) fn one_folder_on_disk(parent: &Path, one: &OsStr, other: &OsStr) -> bool {
    if !same_name(one, other) {
        return false;
    }
    match (identity(&parent.join(one)), identity(&parent.join(other))) {
        (Some(one), Some(other)) => one == other,
        (None, None) => ignores_case(parent),
        _ => false,
    }
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    let metadata = fs_err::symlink_metadata(path).ok()?;
    Some((metadata.dev(), metadata.ino()))
}

/// Whether the disk `folder` is on, or is to be on, finds an entry by its name in another case.
/// Asked of an entry that is there: one in the nearest folder that is, or in one above it, as
/// far as the same disk goes.
fn ignores_case(folder: &Path) -> bool {
    let Some(there) = folder.ancestors().find(|folder| folder.is_dir()) else {
        return false;
    };
    let device = |path: &Path| identity(path).map(|(device, _)| device);
    let disk = device(there);
    there
        .ancestors()
        .take_while(|folder| device(folder) == disk)
        .flat_map(|folder| fs_err::read_dir(folder).into_iter().flatten())
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find_map(|entry| finds_other_case(&entry))
        .unwrap_or(false)
}

/// Whether `entry` is also found under its name in the other case; `None` when its name has
/// none.
fn finds_other_case(entry: &Path) -> Option<bool> {
    let name = entry.file_name()?.to_str()?;
    let other: String = name
        .chars()
        .map(|letter| {
            if letter.is_ascii_lowercase() {
                letter.to_ascii_uppercase()
            } else {
                letter.to_ascii_lowercase()
            }
        })
        .collect();
    (other != name).then(|| identity(entry) == identity(&entry.with_file_name(other)))
}

/// The names of `path` below `base`.
fn below<'a>(path: &'a Path, base: &Path) -> Option<Vec<&'a OsStr>> {
    let below = path.strip_prefix(base).ok()?;
    Some(below.components().map(Component::as_os_str).collect())
}

/// Gives folders that the disk does not have yet one spelling where the moves would make them
/// under several that are one there: the first in path order of the files.
pub(crate) fn settle_new_folders(
    intents: &mut BTreeMap<PathBuf, Intent>,
    base_of: impl Fn(&Path) -> Option<PathBuf>,
    one_folder: OneFolder<'_>,
) {
    // For each new folder's parent, the spellings taken.
    let mut taken: BTreeMap<PathBuf, Vec<OsString>> = BTreeMap::new();
    for (from, intent) in intents {
        let Some(base) = base_of(from) else {
            continue;
        };
        let (Some(names), Some(name)) = (
            intent.to.parent().and_then(|folder| below(folder, &base)),
            intent.to.file_name(),
        ) else {
            continue;
        };
        let mut settled = base.clone();
        for folder in names {
            if identity(&settled.join(folder)).is_some() {
                settled.push(folder);
                continue;
            }
            let spellings = taken.entry(settled.clone()).or_default();
            let known = spellings
                .iter()
                .find(|known| *known == folder || one_folder(&settled, known, folder))
                .cloned();
            if let Some(known) = known {
                settled.push(known);
            } else {
                spellings.push(folder.to_owned());
                settled.push(folder);
            }
        }
        settled.push(name);
        // Where `wanted` had no spelling of its own, it takes the settled one.
        intent.wanted = intent
            .wanted
            .components()
            .zip(intent.to.components().zip(settled.components()))
            .map(|(wanted, (was, now))| if wanted == was { now } else { wanted })
            .collect();
        intent.to = settled;
    }
}

/// The changes of `intents`: each file's move, what goes along, what becomes of the folders, and
/// the folders whose names change. The files in `left_out` stay, and so does the name of a
/// folder in it. `kept` are folders already known to keep their names.
pub(crate) fn with_folder_names(
    snapshot: &Snapshot,
    intents: &BTreeMap<PathBuf, Intent>,
    left_out: &HashSet<PathBuf>,
    kept: impl IntoIterator<Item = FolderNote>,
) -> ChangeSet {
    let (renames, mut notes) = folder_names(snapshot, intents, left_out);
    let after = |path: &Path| renamed(path, &renames);
    let chosen = intents
        .iter()
        .filter_map(|(from, intent)| {
            FileChange::moved(from.clone(), intent.stamp, intent.to.clone())
        })
        .collect();
    let planned = with_folders(snapshot, chosen, left_out);
    let mut changes: Vec<FileChange> = planned
        .files()
        .iter()
        .filter_map(|file| {
            let Change::Move { to } = file.change() else {
                return Some(file.clone());
            };
            let (path, stamp) = (file.path().to_owned(), file.stamp());
            if file.is_along() {
                FileChange::moved_along(path, stamp, after(to))
            } else {
                FileChange::moved(path, stamp, after(to))
            }
        })
        .collect();
    for folder in renames.keys() {
        let tracks = intents.keys().filter(|path| path.starts_with(folder));
        match stamp(folder) {
            Ok(stamp) => changes.extend(FileChange::folder_name(
                folder.clone(),
                stamp,
                after(folder),
                tracks.cloned(),
            )),
            Err(error) => {
                tracing::warn!(%error, "a folder that cannot be looked at keeps its name");
            }
        }
    }
    // A folder whose path changes takes what stays in it along, so no line says that it stays.
    let goes_along = |note: &FolderNote| match note {
        FolderNote::OthersStay(folder) => renames.keys().any(|renamed| folder.starts_with(renamed)),
        FolderNote::Emptied(_) | FolderNote::KeepsName(..) => false,
    };
    notes.extend(
        planned
            .folders()
            .iter()
            .filter(|note| !goes_along(note))
            .cloned(),
    );
    // A folder kept before is not spelled anew here, so it has no second note.
    notes.extend(kept);
    ChangeSet::new(changes)
        .expect("a folder is not a file")
        .with_staying(planned.staying().iter().cloned())
        .with_folders(notes)
}

/// The files of a move as `changes` has it, with the folders spelled as they are now.
pub(crate) fn intents_of(snapshot: &Snapshot, changes: &ChangeSet) -> BTreeMap<PathBuf, Intent> {
    // Each folder that changes its name, the new one first.
    let renames: BTreeMap<PathBuf, PathBuf> = changes
        .files()
        .iter()
        .filter_map(|file| match file.change() {
            Change::FolderName { to, .. } => Some((to.clone(), file.path().to_owned())),
            Change::Tags(_)
            | Change::Move { .. }
            | Change::Copy { .. }
            | Change::CopyUnchanged { .. }
            | Change::Convert { .. }
            | Change::Trash
            | Change::TrashFolder { .. } => None,
        })
        .collect();
    let new_names: BTreeMap<PathBuf, PathBuf> = renames
        .iter()
        .map(|(new, old)| (old.clone(), new.clone()))
        .collect();
    let mut intents: BTreeMap<PathBuf, Intent> = changes
        .files()
        .iter()
        .filter(|file| !file.is_along())
        .filter_map(|file| {
            let Change::Move { to } = file.change() else {
                return None;
            };
            let intent = Intent {
                stamp: file.stamp(),
                to: renamed(to, &renames),
                wanted: to.clone(),
            };
            Some((file.path().to_owned(), intent))
        })
        .collect();
    let tracks = changes
        .files()
        .iter()
        .filter_map(|file| match file.change() {
            Change::FolderName { tracks, .. } => Some(tracks),
            Change::Tags(_)
            | Change::Move { .. }
            | Change::Copy { .. }
            | Change::CopyUnchanged { .. }
            | Change::Convert { .. }
            | Change::Trash
            | Change::TrashFolder { .. } => None,
        });
    for track in tracks.flatten() {
        // A file the folder's change names alone only takes the folder's new name.
        if !intents.contains_key(track)
            && let Some(stamp) = snapshot.stamp(track)
        {
            let intent = Intent {
                stamp,
                to: track.clone(),
                wanted: renamed(track, &new_names),
            };
            intents.insert(track.clone(), intent);
        }
    }
    intents
}

/// `path` with each folder of `renames` it is in named as the innermost of them says.
fn renamed(path: &Path, renames: &BTreeMap<PathBuf, PathBuf>) -> PathBuf {
    // The last in path order of the folders around a path is the innermost.
    renames
        .iter()
        .filter_map(|(from, to)| Some((to, path.strip_prefix(from).ok()?)))
        .next_back()
        .map_or_else(
            || path.to_owned(),
            // Joining nothing would end the path in a separator.
            |(to, rest)| {
                if rest.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rest)
                }
            },
        )
}

fn stamp(folder: &Path) -> io::Result<FileStamp> {
    FileStamp::of(&fs_err::symlink_metadata(folder)?)
}

/// Each folder that changes its name, with the name it takes, and a note for each that is
/// spelled another way but does not.
fn folder_names(
    snapshot: &Snapshot,
    intents: &BTreeMap<PathBuf, Intent>,
    left_out: &HashSet<PathBuf>,
) -> (BTreeMap<PathBuf, PathBuf>, Vec<FolderNote>) {
    // Each folder some file spells another way, as it is now, and how deep it is.
    let mut candidates: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for intent in intents.values() {
        let to: Vec<_> = intent.to.components().collect();
        let wanted: Vec<_> = intent.wanted.components().collect();
        if to.len() != wanted.len() {
            continue;
        }
        let mut folder = PathBuf::new();
        for (depth, (now, new)) in to.iter().zip(&wanted).enumerate() {
            folder.push(now);
            if now != new {
                candidates.insert(folder.clone(), depth);
            }
        }
    }
    let inside = |folder: &Path| {
        library_folder(snapshot.folders(), folder).is_some_and(|root| root != folder)
    };
    let disk = Disk::read(
        &candidates
            .keys()
            .filter(|folder| inside(folder))
            .cloned()
            .collect::<BTreeSet<_>>(),
    );

    let mut names: BTreeMap<PathBuf, OsString> = BTreeMap::new();
    let mut notes = Vec::new();
    for (folder, depth) in &candidates {
        if left_out.contains(folder) {
            continue;
        }
        let mut votes = intents
            .values()
            .filter(|intent| intent.to.starts_with(folder))
            .filter_map(|intent| intent.wanted.components().nth(*depth))
            .map(Component::as_os_str);
        let first = votes.next();
        let agreed = first.filter(|first| votes.all(|vote| vote == *first));
        let all_move = disk
            .files_below(folder, |file| {
                snapshot.get(file).is_some() || is_audio_on_disk(&disk, file)
            })
            .all(|file| intents.contains_key(file));
        let reason = if !inside(folder) {
            KeepReason::NotInALibrary
        } else if !all_move || !disk.is_listed(folder) {
            KeepReason::NotAllMove
        } else if let Some(name) = agreed {
            names.insert(folder.clone(), name.to_owned());
            continue;
        } else {
            KeepReason::Disagree
        };
        notes.push(FolderNote::KeepsName(folder.clone(), reason));
    }

    // Path order has each folder before those in it, whose new paths build on its own.
    let mut renames = BTreeMap::new();
    for (folder, name) in names {
        if let Some(parent) = folder.parent() {
            let to = renamed(parent, &renames).join(name);
            renames.insert(folder, to);
        }
    }
    (renames, notes)
}
