//! Moving a file: the order that frees each destination, what a move needs of the disk, and the
//! rename that replaces nothing. The same for a folder whose name changes in case or Unicode
//! form, which goes before every file. Across disks, a copy and a delete take the rename's place.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirEntryExt as _, MetadataExt as _};
use std::path::{Component, Path, PathBuf};

use aeri_core::{Change, ChangeSet, Codec, FileChange, FileStamp, FolderNote, name_key};
use rustix::fs::{Access, CWD, RenameFlags, listxattr_query, renameat_with};
use rustix::io::Errno;

use crate::apply::conversion::Target;
use crate::apply::{Applied, ApplyError, copy, permitted};
use crate::tracks::resolved;
use crate::write::{WriteError, unchanged};

#[cfg(test)]
mod tests;

/// What macOS asks of a folder itself before it changes the case of its name: to allow writing,
/// which a read-only or locked one does not, and deleting, which an access list or an
/// append-only flag can forbid. A disk that stores no permissions answers yes to both. They are
/// asked apart, because the system ignores `W_OK` in a question that also has one of its own
/// bits.
#[cfg(target_os = "macos")]
const ASKED_OF_A_RENAMED_FOLDER: &[Access] = &[
    Access::WRITE_OK,
    // `_DELETE_OK` in <unistd.h>, which neither `rustix` nor `libc` names.
    Access::from_bits_retain(0x1000),
];
/// Linux asks nothing of the folder itself, only of the one around it.
#[cfg(not(target_os = "macos"))]
const ASKED_OF_A_RENAMED_FOLDER: &[Access] = &[];

/// What [`perform`] did.
#[derive(Debug)]
pub(super) struct Performed {
    /// The path the file has now.
    pub(super) path: PathBuf,
    /// The file's stamp, when it was copied to another disk.
    pub(super) stamp: Option<FileStamp>,
}

/// The order to act on a change set's files in, and what its moves ask of one another.
pub(super) struct Plan<'a> {
    changes: &'a ChangeSet,
    /// Every change's index: each folder's name, an outer folder's first, and then each file in
    /// the set's order, but with the file that holds a move's destination before the move.
    pub(super) order: Vec<usize>,
    /// For each file, the move that leaves the place it moves to.
    holders: Vec<Option<usize>>,
    /// The moves that cannot be made whatever the disk says of each alone.
    refused: HashMap<usize, Refusal>,
    /// Each folder whose name changes, as it is named now and as it is to be.
    renamed: Vec<(&'a Path, &'a Path)>,
}

/// Why a move cannot be made beside the others of its set.
#[derive(Debug, Clone, Copy)]
enum Refusal {
    Cycle,
    /// Another move, at this index, has the same destination.
    SameDestination(usize),
}

/// A file as the disk tells it apart from every other.
fn identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

/// Where a file moves to or is copied. A folder's new name is no destination: nothing waits
/// for it.
fn destination(file: &FileChange) -> Option<&Path> {
    match file.change() {
        Change::Move { to }
        | Change::Copy { to }
        | Change::CopyUnchanged { to }
        | Change::Convert { to, .. } => Some(to),
        Change::Tags(_)
        | Change::FolderName { .. }
        | Change::Trash
        | Change::TrashFolder { .. } => None,
    }
}

/// Where a file moves to: only a move leaves its place for another.
fn moves_to(file: &FileChange) -> Option<&Path> {
    match file.change() {
        Change::Move { to } => Some(to),
        Change::Tags(_)
        | Change::Copy { .. }
        | Change::CopyUnchanged { .. }
        | Change::Convert { .. }
        | Change::FolderName { .. }
        | Change::Trash
        | Change::TrashFolder { .. } => None,
    }
}

/// `path` with the innermost of the renamed folders it is in, as `from` names them, named as
/// `to` does.
fn renamed_path<'p>(path: &Path, renames: impl Iterator<Item = (&'p Path, &'p Path)>) -> PathBuf {
    renames
        .filter_map(|(from, to)| Some((from, to, path.strip_prefix(from).ok()?)))
        .max_by_key(|(from, ..)| from.as_os_str().len())
        .map_or_else(
            || path.to_owned(),
            // Joining nothing would end the path in a separator.
            |(_, to, rest)| {
                if rest.as_os_str().is_empty() {
                    to.to_owned()
                } else {
                    to.join(rest)
                }
            },
        )
}

impl<'a> Plan<'a> {
    /// Looks at where each moving file is and what is at its destination.
    pub(super) fn of(changes: &'a ChangeSet) -> Self {
        let files = changes.files();
        let mut sources = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            if moves_to(file).is_some()
                && let Ok(metadata) = fs_err::symlink_metadata(file.path())
            {
                sources.insert(identity(&metadata), index);
            }
        }
        let renamed: Vec<(&Path, &Path)> = files
            .iter()
            .filter_map(|file| match file.change() {
                Change::FolderName { to, .. } => Some((file.path(), to.as_path())),
                Change::Tags(_)
                | Change::Move { .. }
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => None,
            })
            .collect();
        let holders: Vec<Option<usize>> = files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                // Where the destination is while its folders still have their old names.
                let now = renamed_path(moves_to(file)?, renamed.iter().map(|&(a, b)| (b, a)));
                let metadata = fs_err::symlink_metadata(now).ok()?;
                sources
                    .get(&identity(&metadata))
                    .copied()
                    .filter(|holder| *holder != index)
            })
            .collect();
        let (mut order, cyclic) = order(&holders);
        order.sort_by_key(|&index| {
            !matches!(
                files.get(index).map(FileChange::change),
                Some(Change::FolderName { .. })
            )
        });
        let mut refused: HashMap<usize, Refusal> = cyclic
            .into_iter()
            .map(|index| (index, Refusal::Cycle))
            .collect();
        let mut taken = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            if let Some(to) = destination(file)
                && let Some(first) = taken.insert(key(to), index)
            {
                refused.insert(index, Refusal::SameDestination(first));
                refused.insert(first, Refusal::SameDestination(index));
            }
        }
        Self {
            changes,
            order,
            holders,
            refused,
            renamed,
        }
    }

    /// Where `path`, as the set names it, is once every folder has its new name.
    pub(super) fn after_renames(&self, path: &Path) -> PathBuf {
        renamed_path(path, self.renamed.iter().copied())
    }

    /// The path the set names `path` by, a path once every folder has its new name.
    pub(super) fn before_renames(&self, path: &Path) -> PathBuf {
        renamed_path(path, self.renamed.iter().map(|&(from, to)| (to, from)))
    }

    /// The file whose move frees the destination of the file at `index`.
    pub(super) fn holder(&self, index: usize) -> Option<usize> {
        self.holders.get(index).copied().flatten()
    }

    /// The error of a move that the other moves of its set rule out.
    pub(super) fn refusal(&self, index: usize) -> Option<ApplyError> {
        let files = self.changes.files();
        let file = files.get(index)?;
        let to = destination(file)?.to_owned();
        let path = file.path().to_owned();
        Some(match *self.refused.get(&index)? {
            Refusal::Cycle => ApplyError::Cycle { path, to },
            Refusal::SameDestination(other) => ApplyError::SameDestination {
                path,
                other: files.get(other)?.path().to_owned(),
                to,
            },
        })
    }
}

/// A destination as many disks compare it: without regard to case or Unicode form.
fn key(to: &Path) -> OsString {
    let to = match (to.parent(), to.file_name()) {
        (Some(folder), Some(name)) => resolved(folder).join(name),
        _ => to.to_owned(),
    };
    to.to_str()
        .map_or_else(|| to.clone().into(), |to| name_key(to).into())
}

/// Every index, each after the one that holds it back, and otherwise in order; and the indices
/// that wait for one another in a circle.
fn order(holders: &[Option<usize>]) -> (Vec<usize>, Vec<usize>) {
    let mut order = Vec::with_capacity(holders.len());
    let mut cyclic = Vec::new();
    let mut placed = vec![false; holders.len()];
    let mut waiting = vec![false; holders.len()];
    for start in 0..holders.len() {
        let mut chain = Vec::new();
        let mut next = Some(start);
        while let Some(index) = next
            && !placed[index]
        {
            if waiting[index] {
                let circle = chain.iter().skip_while(|&&other| other != index);
                cyclic.extend(circle.copied());
                break;
            }
            waiting[index] = true;
            chain.push(index);
            next = holders[index];
        }
        for &index in chain.iter().rev() {
            placed[index] = true;
            order.push(index);
        }
    }
    (order, cyclic)
}

/// What is done with a file at its destination, and so what that asks of the disk.
#[derive(Debug, Clone, Copy)]
pub(super) enum Transfer {
    Move {
        /// Another move of the set leaves the destination first.
        freed: bool,
    },
    /// The original's own bytes, with its permissions and flags.
    Copy,
    /// A new file, made by a program.
    Conversion,
}

/// What a job does with an original, and so what it asks of it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Original {
    /// It is moved or trashed: it must be writable, and its folder must let it be taken out.
    Leaves,
    /// It is copied or converted: it need only be readable.
    Stays,
}

/// What a move, a copy or a trashing needs of the file itself: that it is no link, that it is
/// as it was planned from, and what [`Original`] says. Returns what the file is and the path
/// it resolves to.
pub(super) fn as_planned(
    path: &Path,
    planned: FileStamp,
    original: Original,
) -> Result<(Metadata, PathBuf), ApplyError> {
    let io = |source| {
        ApplyError::from(WriteError::Io {
            path: path.to_owned(),
            source,
        })
    };
    let source = fs_err::symlink_metadata(path).map_err(io)?;
    if source.is_symlink() {
        return Err(ApplyError::Symlink {
            path: path.to_owned(),
            target: resolved(path),
        });
    }
    if FileStamp::of(&source).map_err(io)? != planned {
        return Err(WriteError::Changed {
            path: path.to_owned(),
        }
        .into());
    }
    let resolved_path = fs_err::canonicalize(path).map_err(io)?;
    match original {
        Original::Leaves => {
            permitted(&resolved_path, Access::WRITE_OK, || {
                ApplyError::ReadOnlyFile {
                    path: path.to_owned(),
                }
            })?;
            if let Some(from) = resolved_path.parent() {
                writable_folder(from)?;
            }
        }
        Original::Stays => {
            permitted(&resolved_path, Access::READ_OK, || {
                ApplyError::UnreadableFile {
                    path: path.to_owned(),
                }
            })?;
        }
    }
    Ok((source, resolved_path))
}

/// Whether the file is one a copy of it would be locked as: macOS copies the flags that keep a
/// file from being renamed and removed.
#[cfg(target_os = "macos")]
fn is_locked(file: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt as _;

    // `UF_IMMUTABLE` and `UF_APPEND` of `sys/stat.h`.
    const LOCKING: u32 = 0x2 | 0x4;
    file.st_flags() & LOCKING != 0
}

/// No other system copies such flags with a file.
#[cfg(not(target_os = "macos"))]
fn is_locked(_: &Metadata) -> bool {
    false
}

/// What a move or a copy needs of the disk, looked at without changing it.
pub(super) fn prepare(
    path: &Path,
    planned: FileStamp,
    to: &Path,
    transfer: Transfer,
) -> Result<(), ApplyError> {
    let io = |at: &Path| {
        let path = at.to_owned();
        move |source| ApplyError::from(WriteError::Io { path, source })
    };
    // `..` would have folders made that the path then steps out of.
    let full = to.is_absolute() && !to.components().any(|part| part == Component::ParentDir);
    let (Some(folder), Some(name), true) = (to.parent(), to.file_name(), full) else {
        return Err(ApplyError::NotAPlace {
            path: path.to_owned(),
            to: to.to_owned(),
        });
    };
    let original = match transfer {
        Transfer::Move { .. } => Original::Leaves,
        Transfer::Copy | Transfer::Conversion => Original::Stays,
    };
    let (source, resolved_path) = as_planned(path, planned, original)?;
    if matches!(transfer, Transfer::Copy) && is_locked(&source) {
        return Err(ApplyError::LockedFile {
            path: path.to_owned(),
        });
    }

    // The destination's folders are made as needed, inside the nearest one there is.
    let mut nearest = None;
    for ancestor in folder.ancestors() {
        match fs_err::metadata(ancestor) {
            Ok(metadata) => {
                nearest = Some((ancestor, metadata));
                break;
            }
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(io(ancestor)(error)),
        }
    }
    if let Some((ancestor, metadata)) = nearest {
        if !metadata.is_dir() {
            return Err(ApplyError::NotAFolder {
                path: ancestor.to_owned(),
            });
        }
        writable_folder(ancestor)?;
    }

    match (occupant(to).map_err(io(to))?, transfer) {
        // The file itself under another spelling.
        (Some(there), Transfer::Move { .. }) if is_own_entry(path, &source, to, &there) => {
            if resolved(folder).join(name) == resolved_path {
                return Err(ApplyError::SamePlace {
                    path: path.to_owned(),
                    to: to.to_owned(),
                });
            }
            Ok(())
        }
        (None, _) | (Some(_), Transfer::Move { freed: true }) => Ok(()),
        (Some(_), _) => Err(ApplyError::Exists {
            path: to.to_owned(),
        }),
    }
}

/// What a folder's change of name needs of the disk, looked at without changing it. `path` is
/// where the folder is, `to` the name it is to have there, and `takes` says whether an audio
/// file found in it is one the change was planned with.
pub(super) fn prepare_folder(
    path: &Path,
    to: &Path,
    takes: impl Fn(&Path) -> bool,
) -> Result<(), ApplyError> {
    let io = |at: &Path| {
        let path = at.to_owned();
        move |source| ApplyError::from(WriteError::Io { path, source })
    };
    let source = fs_err::symlink_metadata(path).map_err(io(path))?;
    if source.is_symlink() {
        return Err(ApplyError::Symlink {
            path: path.to_owned(),
            target: resolved(path),
        });
    }
    if !source.is_dir() {
        return Err(ApplyError::NotAFolder {
            path: path.to_owned(),
        });
    }
    if let Some(parent) = path.parent() {
        writable_folder(parent)?;
    }
    for &wanted in ASKED_OF_A_RENAMED_FOLDER {
        permitted(path, wanted, || ApplyError::UnrenamableFolder {
            path: path.to_owned(),
        })?;
    }
    if let Some(file) = other_audio(path, &takes).map_err(io(path))? {
        return Err(ApplyError::FolderHasMore {
            folder: path.to_owned(),
            file,
        });
    }
    if let Some(there) = occupant(to).map_err(io(to))?
        && !is_own_entry(path, &source, to, &there)
    {
        return Err(ApplyError::Exists {
            path: to.to_owned(),
        });
    }
    Ok(())
}

/// An audio file in `folder` or below it that `takes` does not. The `._` companion macOS keeps
/// beside a file is not one.
fn other_audio(folder: &Path, takes: &impl Fn(&Path) -> bool) -> io::Result<Option<PathBuf>> {
    find_file(folder, &|file| is_audio(file) && !takes(file))
}

/// A file in `folder` or below it that is not one of `planned`, links included, which are not
/// followed. The Finder's own files are none.
pub(super) fn unplanned_file(
    folder: &Path,
    planned: &BTreeMap<PathBuf, FileStamp>,
) -> io::Result<Option<PathBuf>> {
    find_file(folder, &|file| {
        !planned.contains_key(file) && !file.file_name().is_some_and(is_finders)
    })
}

/// A file in `folder` or below it that `wanted` takes. Fails when not all of it can be listed.
fn find_file(folder: &Path, wanted: &impl Fn(&Path) -> bool) -> io::Result<Option<PathBuf>> {
    for entry in fs_err::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if let Some(found) = find_file(&path, wanted)? {
                return Ok(Some(found));
            }
        } else if wanted(&path) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn is_audio(path: &Path) -> bool {
    let companion = path
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| name.strip_prefix("._"))
        .is_some_and(|owner| path.with_file_name(owner).exists());
    !companion
        && path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| Codec::from_extension(extension).is_some())
}

/// Gives the folder at `path` the name `to` ends in, and replaces nothing. Returns the path it
/// had and the one it has, with the symlinks above it resolved, as a scan stores them.
pub(super) fn rename_folder(path: &Path, to: &Path) -> Result<(PathBuf, PathBuf), ApplyError> {
    let failed = |source| ApplyError::Move {
        path: path.to_owned(),
        to: to.to_owned(),
        source,
    };
    let (Some(parent), Some(old), Some(new)) = (path.parent(), path.file_name(), to.file_name())
    else {
        return Err(ApplyError::NotAPlace {
            path: path.to_owned(),
            to: to.to_owned(),
        });
    };
    let parent = fs_err::canonicalize(parent).map_err(failed)?;
    let (was, now) = (parent.join(old), parent.join(new));
    rename(&was, &now).map_err(failed)?;
    Ok((was, now))
}

/// What is at `path`, a link not followed; `None` when nothing is.
fn occupant(path: &Path) -> io::Result<Option<Metadata>> {
    match fs_err::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Moves the file at `path` to `to`, making the folders it needs, and replaces nothing. To
/// another disk it is copied, and the original removed once the copy is safe. A move that fails
/// leaves none of those folders, unless something else is in them by then.
pub(super) fn perform(path: &Path, to: &Path) -> Result<Performed, ApplyError> {
    let performed = transfer(path, to)?;
    bring_companion(path, &performed.path);
    Ok(performed)
}

/// Moves the `._` file macOS keeps beside the file that was at `from` to beside `to`, where that
/// file went. A disk without attributes has moved it already. On any other it is an ordinary
/// file, which the preview counts as going with its file all the same.
fn bring_companion(from: &Path, to: &Path) {
    let (Some(from), Some(to)) = (companion(from), companion(to)) else {
        return;
    };
    if fs_err::symlink_metadata(&from).is_ok()
        && let Err(error) = transfer(&from, &to)
    {
        tracing::warn!(%error, "a `._` file stays without its file");
    }
}

/// Where macOS keeps the `._` companion of the file at `path`.
fn companion(path: &Path) -> Option<PathBuf> {
    let mut name = OsString::from("._");
    name.push(path.file_name()?);
    Some(path.with_file_name(name))
}

/// Whether the system makes a `._` file beside `to` as the file at `from` arrives there: it has
/// attributes, and goes from a disk that keeps them to one that does not. From a disk that does
/// not, its `._` file is where they are already, and moves with it.
pub(super) fn makes_companion(from: &Path, to: &Path) -> bool {
    let arrives_in = to.ancestors().skip(1).find(|folder| folder.exists());
    arrives_in.is_some_and(|folder| !keeps_attributes(folder))
        && keeps_attributes(from)
        && listxattr_query(from).is_ok_and(|length| length > 0)
}

/// Whether the disk `path` is on keeps a file's attributes itself. macOS keeps them in `._` files
/// on a disk that cannot; no other system makes such files.
fn keeps_attributes(path: &Path) -> bool {
    #[cfg(test)]
    if crate::testing::is_another_disk(path) {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        // A disk that cannot be asked is taken to be an ordinary one.
        rustix::fs::statfs(path).map_or(true, |disk| {
            let name = disk.f_fstypename.map(i8::cast_unsigned);
            [c"apfs", c"hfs"]
                .iter()
                .any(|kind| name.starts_with(kind.to_bytes_with_nul()))
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        true
    }
}

/// Moves one file, as [`perform`] does.
fn transfer(path: &Path, to: &Path) -> Result<Performed, ApplyError> {
    let failed = |source: io::Error| match source.kind() {
        ErrorKind::AlreadyExists => ApplyError::Exists {
            path: to.to_owned(),
        },
        _ => ApplyError::Move {
            path: path.to_owned(),
            to: to.to_owned(),
            source,
        },
    };
    in_new_folders(to, failed, |now, made| match rename(path, now) {
        Ok(()) => Ok(None),
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            move_across(path, now, made, failed).map(Some)
        }
        Err(error) => Err(failed(error)),
    })
    .map(|(path, stamp)| Performed { path, stamp })
}

/// Copies the file at `path` to `to`, making the folders it needs, and replaces nothing. A copy that fails leaves neither a file nor those folders.
pub(super) fn duplicate(path: &Path, to: &Path) -> Result<(), ApplyError> {
    let failed = |source: io::Error| copy_failed(path, to, source);
    in_new_folders(to, failed, |now, made| {
        copy::into_place(path, now, made, failed)
    })
    .map(drop)
}

/// Copies the file to `target`, whose folders are there, as [`duplicate`] does.
pub(super) fn duplicate_into(path: &Path, target: &Target<'_>) -> Result<(), ApplyError> {
    let &Target { to, ref made } = target;
    let failed = |source: io::Error| copy_failed(path, to, source);
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(failed(ErrorKind::InvalidInput.into()));
    };
    let folder = fs_err::canonicalize(folder).map_err(failed)?;
    copy::into_place(path, &folder.join(name), made, failed).map(drop)
}

/// Why the file at `path` could not be copied to `to`.
fn copy_failed(path: &Path, to: &Path, source: io::Error) -> ApplyError {
    match source.kind() {
        ErrorKind::AlreadyExists => ApplyError::Exists {
            path: to.to_owned(),
        },
        _ => ApplyError::Copy {
            path: path.to_owned(),
            to: to.to_owned(),
            source,
        },
    }
}

/// Makes the folders `to` needs and runs `put` with the path the file is to have, their symlinks
/// resolved, as a scan would store it, and the folders made. They go again if it fails.
pub(super) fn in_new_folders<T>(
    to: &Path,
    failed: impl Fn(io::Error) -> ApplyError,
    put: impl FnOnce(&Path, &[PathBuf]) -> Result<T, ApplyError>,
) -> Result<(PathBuf, T), ApplyError> {
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(failed(ErrorKind::InvalidInput.into()));
    };
    let mut made = Vec::new();
    let done = make_folders(folder, &mut made)
        .and_then(|()| fs_err::canonicalize(folder))
        .map_err(failed)
        .and_then(|folder| {
            let now = folder.join(name);
            let done = put(&now, &made)?;
            Ok((now, done))
        });
    done.inspect_err(|_| remove_folders(&made))
}

/// Copies the file to another disk and removes it, or leaves it as it was and no copy.
fn move_across(
    path: &Path,
    to: &Path,
    made: &[PathBuf],
    failed: impl Fn(io::Error) -> ApplyError,
) -> Result<FileStamp, ApplyError> {
    let copied = copy::into_place(path, to, made, &failed)?;
    let removed = fs_err::symlink_metadata(path).and_then(|now| {
        if !unchanged(&copied.original, &now) {
            return Ok(false);
        }
        fs_err::remove_file(path).map(|()| true)
    });
    match removed {
        Ok(true) => Ok(copied.stamp),
        Ok(false) => {
            copy::remove(to);
            Err(WriteError::Changed {
                path: path.to_owned(),
            }
            .into())
        }
        // Another program removed it, so the copy is the only one there is.
        Err(error) if is_absent(&error) => Ok(copied.stamp),
        Err(error) => {
            copy::remove(to);
            Err(failed(error))
        }
    }
}

/// Makes `folder` and those above it that are not there, and adds each one it makes to `made`,
/// outermost first.
pub(super) fn make_folders(folder: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
    let missing: Vec<&Path> = folder
        .ancestors()
        .take_while(|folder| !folder.is_dir())
        .collect();
    for folder in missing.into_iter().rev() {
        match fs_err::create_dir(folder) {
            Ok(()) => made.push(folder.to_owned()),
            // A conversion, on a thread of its own, may make the same folder at the same time.
            Err(error) if error.kind() == ErrorKind::AlreadyExists && folder.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Removes the folders a move made and did not use. One that has something in it stays.
fn remove_folders(made: &[PathBuf]) {
    for folder in made.iter().rev() {
        if let Err(error) = fs_err::remove_dir(folder) {
            tracing::warn!(%error, "a folder made for a move that failed stays");
        }
    }
}

/// Removes the folders `notes` lists as emptied that a file in `moved` left, and that hold
/// nothing now but folders and the Finder's `.DS_Store`. A folder with anything else in it, as
/// after a move that failed, stays. `plan` says what the folders are named by now.
pub(super) fn remove_emptied(plan: &Plan<'_>, notes: &[FolderNote], moved: &[Applied]) {
    // Each folder comes before those in it, so removing it takes them too.
    for note in notes {
        let FolderNote::Emptied(folder) = note else {
            continue;
        };
        let left = moved.iter().any(|file| file.path.starts_with(folder));
        let folder = &plan.after_renames(folder);
        // One removed with the folder it was in is gone already.
        if !left || !folder.is_dir() {
            continue;
        }
        let removed = holds_nothing(folder).and_then(|empty| {
            if empty {
                remove_tree(folder)?;
            }
            Ok(())
        });
        if let Err(error) = removed {
            tracing::warn!(%error, "an emptied folder stays");
        }
    }
}

/// Whether `name` is the Finder's file, or the companion macOS keeps of it.
///
/// The Finder writes them as it likes, so they count as nothing: they keep
/// no folder, and one that appears or changes after a preview refuses nothing.
#[must_use]
pub fn is_finders(name: &OsStr) -> bool {
    name == ".DS_Store" || name == "._.DS_Store"
}

/// Whether `folder` and those below it hold no file but the Finder's.
fn holds_nothing(folder: &Path) -> io::Result<bool> {
    for entry in fs_err::read_dir(folder)? {
        let entry = entry?;
        let nothing = if entry.file_type()?.is_dir() {
            holds_nothing(&entry.path())?
        } else {
            is_finders(&entry.file_name())
        };
        if !nothing {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Removes a folder that [`holds_nothing`]. A file that has arrived since keeps its folder.
fn remove_tree(folder: &Path) -> io::Result<()> {
    for entry in fs_err::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_tree(&entry.path())?;
        } else if is_finders(&entry.file_name()) {
            remove_if_there(&entry.path())?;
        }
    }
    fs_err::remove_dir(folder)
}

/// Removes a file that may have gone with the one it is the companion of.
fn remove_if_there(path: &Path) -> io::Result<()> {
    if path.exists() {
        fs_err::remove_file(path)?;
    }
    Ok(())
}

/// Renames on one disk, replacing nothing. To another disk it is
/// [`CrossesDevices`](ErrorKind::CrossesDevices).
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if crate::testing::crosses_disks(from, to) {
        return Err(Errno::XDEV.into());
    }
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // exFAT, among others, cannot be asked not to replace, and Linux calls a change of case
        // on a disk that ignores it a file in the way.
        Err(Errno::NOTSUP | Errno::INVAL | Errno::NOSYS | Errno::EXIST) => {
            look_then_rename(from, to)
        }
        Err(error) => Err(error.into()),
    }
}

/// Renames unless something other than the file itself is at `to`. Another program could put a
/// file there between the look and the rename.
fn look_then_rename(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(there) = occupant(to)?
        && !is_own_entry(from, &fs_err::symlink_metadata(from)?, to, &there)
    {
        return Err(ErrorKind::AlreadyExists.into());
    }
    fs_err::rename(from, to)
}

/// Whether what is at `to` is the entry of the file at `from` under another spelling, and not
/// another file or another hard link to it.
fn is_own_entry(from: &Path, source: &Metadata, to: &Path, there: &Metadata) -> bool {
    identity(source) == identity(there)
        && (source.nlink() == 1 || is_only_link_in_one_folder(from, to, source.ino()))
}

/// Whether both paths are in one folder, which has a single entry for the file `inode`: looking
/// up either name can then only have found that entry.
fn is_only_link_in_one_folder(from: &Path, to: &Path, inode: u64) -> bool {
    let (Some(from), Some(to)) = (from.parent(), to.parent()) else {
        return false;
    };
    let folder = |path| {
        fs_err::metadata(path)
            .ok()
            .map(|metadata| identity(&metadata))
    };
    folder(from).is_some()
        && folder(from) == folder(to)
        && fs_err::read_dir(from).is_ok_and(|entries| {
            entries
                .filter(|entry| entry.as_ref().is_ok_and(|entry| entry.ino() == inode))
                .count()
                == 1
        })
}

fn is_absent(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

pub(super) fn writable_folder(folder: &Path) -> Result<(), ApplyError> {
    permitted(folder, Access::WRITE_OK.union(Access::EXEC_OK), || {
        ApplyError::ReadOnlyFolder {
            path: folder.to_owned(),
        }
    })
}
