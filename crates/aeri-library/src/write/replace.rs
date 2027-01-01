//! The write: a copy of the file, rewritten and checked, put in the file's place.

use std::ffi::OsStr;
use std::fs::Metadata;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use aeri_core::FileStamp;
use rustix::io::Errno;
use tempfile::{NamedTempFile, TempPath};

use crate::write::check::{contents, rewrite, verify};
use crate::write::{Normalization, WritableTags, WriteError};

#[cfg(test)]
mod tests;

/// Ends the name of the copy a write works on. A crash can leave one beside the file.
const SUFFIX: &str = ".aeri-tmp";

/// Flushes a file or a folder to disk, so that a crash cannot lose it.
#[cfg(not(all(test, target_os = "macos")))]
const FLUSH: fn(&fs_err::File) -> io::Result<()> =
    |file| or_plain(file.file().sync_all(), || Ok(rustix::fs::fsync(file)?));

/// This crate's tests on macOS ask only for `fsync`, which leaves the drive's cache alone:
/// `sync_all` empties it too, which macOS does one at a time for the whole machine, so the tests
/// that write hundreds of files take seconds. No test can see the difference.
#[cfg(all(test, target_os = "macos"))]
const FLUSH: fn(&fs_err::File) -> io::Result<()> = |file| Ok(rustix::fs::fsync(file)?);

/// What a full flush came to, or a `plain` one where the disk cannot be asked to empty its
/// cache: macOS refuses that of a network share.
fn or_plain(full: io::Result<()>, plain: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    match full {
        Err(error) if Errno::from_io_error(&error) == Some(Errno::NOTSUP) => plain(),
        full => full,
    }
}

/// Flushes a file or a folder to disk, so that a crash cannot lose it.
pub(crate) fn flush(file: &fs_err::File) -> io::Result<()> {
    FLUSH(file)
}

/// A copy of the file at `from` under a temporary name in `folder`, made from `name`. It has the
/// permissions and attributes of the original, and is removed when dropped.
pub(crate) fn temporary_copy(
    from: &Path,
    folder: &Path,
    name: &OsStr,
) -> io::Result<NamedTempFile<()>> {
    let copy = tempfile::Builder::new()
        .prefix(&prefix(name))
        .suffix(SUFFIX)
        .make_in(folder, |copy| {
            // `std::fs::copy` keeps the permissions, and on macOS the attributes and ACLs.
            fs_err::copy(from, copy).map(drop).inspect_err(|_| {
                // What a full disk cuts short is not yet `tempfile`'s to remove.
                drop(fs_err::remove_file(copy));
            })
        })?;
    #[cfg(target_os = "linux")]
    attributes::copy(
        &fs_err::File::open(from)?,
        &fs_err::File::open(copy.path())?,
    )?;
    Ok(copy)
}

/// A temporary name in `folder`, made from `name`, with nothing at it: for a program that makes
/// the file itself, with the permissions of any new file. Whatever is there is removed when the
/// path is dropped.
pub(crate) fn temporary_name(folder: &Path, name: &OsStr) -> io::Result<TempPath> {
    let name = tempfile::Builder::new()
        .prefix(&prefix(name))
        .suffix(SUFFIX)
        .tempfile_in(folder)?
        .into_temp_path();
    fs_err::remove_file(&name)?;
    Ok(name)
}

/// Whether `name` is that of the copy a write works on.
pub(crate) fn is_leftover(name: &OsStr) -> bool {
    let name = name.as_bytes();
    name.starts_with(b".") && name.ends_with(SUFFIX.as_bytes())
}

/// What [`write()`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Written {
    /// The stamp of the file as it is now.
    pub stamp: FileStamp,
    /// What the write changed beside the tags, as [`check()`](crate::check) says it would.
    pub normalizations: Box<[Normalization]>,
}

/// Gives the file at `path` the tags `tags`.
///
/// The tags are written into a copy beside the file, the copy is read back and checked, and then
/// it takes the file's place, so a crash leaves the old file or the new one. A symlink stays, and
/// what it points to is replaced. The copy keeps the permissions and extended attributes. It is a
/// new file, so a hard link to the old one keeps the old tags.
///
/// `planned` is the stamp of the file as it was when the change was planned.
///
/// # Errors
///
/// [`WriteError::Changed`] when the file no longer has that stamp, or changes during the write;
/// [`WriteError::Io`] when it, or its folder, cannot be read or written; and otherwise why it
/// cannot be written without loss. The file is as it was after every error but one: an
/// [`WriteError::Io`] naming the folder can also mean that the file was replaced and the folder
/// could not then be flushed to disk.
pub fn write(path: &Path, planned: FileStamp, tags: &WritableTags) -> Result<Written, WriteError> {
    stage(path, planned, tags)?.commit()
}

/// A checked copy with the new tags, beside the file it is to replace. Dropping it removes the
/// copy and leaves the file as it was.
pub(crate) struct Staged {
    path: PathBuf,
    folder: PathBuf,
    target: PathBuf,
    copy: NamedTempFile<()>,
    first: Metadata,
    stamp: FileStamp,
    normalizations: Box<[Normalization]>,
}

/// Everything [`write()`] does short of replacing the file. All the parsing of it happens here,
/// and none in [`Staged::commit`].
pub(crate) fn stage(
    path: &Path,
    planned: FileStamp,
    tags: &WritableTags,
) -> Result<Staged, WriteError> {
    let target = fs_err::canonicalize(path).map_err(failed_at(path))?;
    let first = fs_err::metadata(&target).map_err(failed_at(path))?;
    if FileStamp::of(&first).map_err(failed_at(path))? != planned {
        return Err(changed(path));
    }
    // Only read, but opened for writing too, so that a read-only or locked file is refused before
    // there is a copy of it: the copy would be as locked, and could not be removed.
    let original = open(&target).map_err(failed_at(path))?;
    let before = contents(original.into_file(), path)?;

    let (Some(folder), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(WriteError::Unsupported {
            path: path.to_owned(),
        });
    };
    let copy = temporary_copy(&target, folder, name).map_err(failed_at(folder))?;
    let mut file = open(copy.path()).map_err(failed_at(path))?;

    let normalizations = rewrite(file.file_mut(), &before, tags)?;
    let written = fs_err::File::open(copy.path()).map_err(failed_at(path))?;
    let after = contents(written.into_file(), path)?;
    verify(&before, &after, tags, &normalizations)?;

    FLUSH(&file).map_err(failed_at(path))?;
    let stamp = file
        .metadata()
        .and_then(|metadata| FileStamp::of(&metadata))
        .map_err(failed_at(path))?;
    Ok(Staged {
        path: path.to_owned(),
        folder: folder.to_owned(),
        target,
        copy,
        first,
        stamp,
        normalizations,
    })
}

impl Staged {
    /// Puts the copy in the file's place, unless the file changed while the copy was made.
    pub(crate) fn commit(self) -> Result<Written, WriteError> {
        let path = &self.path;
        let now = fs_err::metadata(&self.target).map_err(failed_at(path))?;
        if !unchanged(&self.first, &now) {
            return Err(changed(path));
        }
        self.copy
            .persist(&self.target)
            .map_err(|error| failed_at(path)(error.error))?;
        fs_err::File::open(&self.folder)
            .and_then(|folder| FLUSH(&folder))
            .map_err(failed_at(&self.folder))?;
        Ok(Written {
            stamp: self.stamp,
            normalizations: self.normalizations,
        })
    }
}

fn failed_at(path: &Path) -> impl FnOnce(io::Error) -> WriteError {
    let path = path.to_owned();
    |source| WriteError::Io { path, source }
}

fn changed(path: &Path) -> WriteError {
    WriteError::Changed {
        path: path.to_owned(),
    }
}

fn open(path: &Path) -> io::Result<fs_err::File> {
    fs_err::OpenOptions::new().read(true).write(true).open(path)
}

/// The start of the name of the copy of the file `name`: `.<name>.`, with as much of the name as
/// leaves the whole within the 255 bytes a filesystem allows.
fn prefix(name: &OsStr) -> String {
    // Two dots, six random characters and the suffix.
    const ROOM: usize = 255 - 2 - 6 - SUFFIX.len();
    let name = name.to_string_lossy();
    format!(".{}.", &name[..name.floor_char_boundary(ROOM)])
}

/// Whether `now` is the file `first` was, with the same contents as far as a stat tells.
pub(crate) fn unchanged(first: &Metadata, now: &Metadata) -> bool {
    let of = |file: &Metadata| {
        (
            file.dev(),
            file.ino(),
            file.size(),
            file.mtime(),
            file.mtime_nsec(),
        )
    };
    of(first) == of(now)
}

/// What `std::fs::copy` leaves behind on Linux.
#[cfg(target_os = "linux")]
mod attributes {
    use std::fs::File;
    use std::io;
    use std::os::unix::fs::PermissionsExt as _;

    use rustix::fs::{
        XattrFlags, fgetxattr, fgetxattr_query, flistxattr, flistxattr_query, fsetxattr,
    };
    use rustix::io::Errno;

    /// Gives `to` the `user.*` attributes and the access ACL of `from`.
    ///
    /// The kernel lets a file be given a `user.*` attribute only by one who may write it, so a
    /// read-only copy is made writable for as long as that takes. The ACL comes last: it holds
    /// the permissions the copy is to have.
    pub(super) fn copy(from: &fs_err::File, to: &fs_err::File) -> io::Result<()> {
        let (from, to_fd) = (from.file(), to.file());
        let made = to.metadata()?.permissions();
        // Left alone when it may be, as some disks refuse any change of permissions.
        let read_only = made.mode() & 0o200 == 0;
        if read_only {
            let mut writable = made.clone();
            writable.set_mode(made.mode() | 0o200);
            to_fd.set_permissions(writable)?;
        }
        let mut names = vec![0; flistxattr_query(from)?];
        let length = flistxattr(from, names.as_mut_slice())?;
        // Each name ends with a NUL.
        let names = names[..length].split(|&byte| byte == 0);
        let user = names.clone().filter(|name| name.starts_with(b"user."));
        for name in user {
            give(from, to_fd, name)?;
        }
        if read_only {
            to_fd.set_permissions(made)?;
        }
        for name in names.filter(|&name| name == b"system.posix_acl_access") {
            give(from, to_fd, name)?;
        }
        Ok(())
    }

    fn give(from: &File, to: &File, name: &[u8]) -> io::Result<()> {
        let mut value = vec![0; fgetxattr_query(from, name)?];
        let length = fgetxattr(from, name, value.as_mut_slice())?;
        match fsetxattr(to, name, &value[..length], XattrFlags::empty()) {
            // A disk without attributes, such as a FAT one, can only be copied to.
            Err(Errno::NOTSUP) => tracing::warn!("an attribute the disk cannot hold is left"),
            set => set?,
        }
        Ok(())
    }
}
