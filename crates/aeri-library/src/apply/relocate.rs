//! Moving a file on one disk: the order that frees each destination, what a move needs of the
//! disk, and the rename that replaces nothing.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirEntryExt as _, MetadataExt as _};
use std::path::{Component, Path, PathBuf};

use aeri_core::{Change, ChangeSet, FileChange, FileStamp, name_key};
use rustix::fs::{Access, CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

use crate::apply::{ApplyError, writable};
use crate::tracks::resolved;
use crate::write::WriteError;

#[cfg(test)]
mod tests;

/// The order to act on a change set's files in, and what its moves ask of one another.
pub(super) struct Plan<'a> {
    changes: &'a ChangeSet,
    /// Every file's index, in the set's order, but with the file that holds a move's destination
    /// before the move.
    pub(super) order: Vec<usize>,
    /// For each file, the move that leaves the place it moves to.
    holders: Vec<Option<usize>>,
    /// The moves that cannot be made whatever the disk says of each alone.
    refused: HashMap<usize, Refusal>,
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

fn destination(file: &FileChange) -> Option<&Path> {
    match file.change() {
        Change::Move { to } => Some(to),
        Change::Tags(_) => None,
    }
}

impl<'a> Plan<'a> {
    /// Looks at where each moving file is and what is at its destination.
    pub(super) fn of(changes: &'a ChangeSet) -> Self {
        let files = changes.files();
        let mut sources = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            if destination(file).is_some()
                && let Ok(metadata) = fs_err::symlink_metadata(file.path())
            {
                sources.insert(identity(&metadata), index);
            }
        }
        let holders: Vec<Option<usize>> = files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let metadata = fs_err::symlink_metadata(destination(file)?).ok()?;
                sources
                    .get(&identity(&metadata))
                    .copied()
                    .filter(|holder| *holder != index)
            })
            .collect();
        let (order, cyclic) = order(&holders);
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
        }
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

/// What a move needs of the disk, looked at without changing it. `freed` says that another move
/// of the set leaves the destination first.
pub(super) fn prepare(
    path: &Path,
    planned: FileStamp,
    to: &Path,
    freed: bool,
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
    let source = fs_err::symlink_metadata(path).map_err(io(path))?;
    if source.is_symlink() {
        return Err(ApplyError::Symlink {
            path: path.to_owned(),
            target: resolved(path),
        });
    }
    if FileStamp::of(&source).map_err(io(path))? != planned {
        return Err(WriteError::Changed {
            path: path.to_owned(),
        }
        .into());
    }
    let resolved_path = fs_err::canonicalize(path).map_err(io(path))?;
    writable(&resolved_path, Access::WRITE_OK, || {
        ApplyError::ReadOnlyFile {
            path: path.to_owned(),
        }
    })?;
    if let Some(from) = resolved_path.parent() {
        writable_folder(from)?;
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
        if metadata.dev() != source.dev() {
            return Err(ApplyError::OtherDisk {
                path: path.to_owned(),
                to: to.to_owned(),
            });
        }
        writable_folder(ancestor)?;
    }

    match fs_err::symlink_metadata(to) {
        Err(error) if is_absent(&error) => Ok(()),
        Err(error) => Err(io(to)(error)),
        // The file itself under another spelling.
        Ok(there) if is_own_entry(path, &source, to, &there) => {
            if resolved(folder).join(name) == resolved_path {
                return Err(ApplyError::SamePlace {
                    path: path.to_owned(),
                    to: to.to_owned(),
                });
            }
            Ok(())
        }
        Ok(_) if freed => Ok(()),
        Ok(_) => Err(ApplyError::Exists {
            path: to.to_owned(),
        }),
    }
}

/// Moves the file at `path` to `to`, making the folders it needs, and replaces nothing. A move
/// that fails leaves none of those folders, unless something else is in them by then. Returns
/// the path the file has now, with the symlinks of its folders resolved, as a scan would store it.
pub(super) fn perform(path: &Path, to: &Path) -> Result<PathBuf, ApplyError> {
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
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(ApplyError::NotAPlace {
            path: path.to_owned(),
            to: to.to_owned(),
        });
    };
    let mut made = Vec::new();
    let moved = make_folders(folder, &mut made).and_then(|()| {
        let now = fs_err::canonicalize(folder)?.join(name);
        rename(path, &now)?;
        Ok(now)
    });
    moved.map_err(|error| {
        remove_folders(&made);
        failed(error)
    })
}

/// Makes `folder` and those above it that are not there, and adds each one it makes to `made`,
/// outermost first.
fn make_folders(folder: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
    if folder.is_dir() {
        return Ok(());
    }
    if let Some(parent) = folder.parent() {
        make_folders(parent, made)?;
    }
    match fs_err::create_dir(folder) {
        Ok(()) => made.push(folder.to_owned()),
        // Made meanwhile by another program, so not this move's to remove.
        Err(error) if error.kind() == ErrorKind::AlreadyExists && folder.is_dir() => {}
        Err(error) => return Err(error),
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

fn rename(from: &Path, to: &Path) -> io::Result<()> {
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
    match fs_err::symlink_metadata(to) {
        Ok(there) if !is_own_entry(from, &fs_err::symlink_metadata(from)?, to, &there) => {
            Err(ErrorKind::AlreadyExists.into())
        }
        Err(error) if !is_absent(&error) => Err(error),
        _ => fs_err::rename(from, to),
    }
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

fn writable_folder(folder: &Path) -> Result<(), ApplyError> {
    writable(folder, Access::WRITE_OK.union(Access::EXEC_OK), || {
        ApplyError::ReadOnlyFolder {
            path: folder.to_owned(),
        }
    })
}
