//! Moving a path to the Trash as the [freedesktop.org Trash specification] says, which is what
//! a Linux file manager shows and restores from.
//!
//! What is on the disk of the home Trash, `$XDG_DATA_HOME/Trash`, goes there. Anything else
//! goes to the Trash at the top of its own disk: the user's folder in a shared `.Trash`, where
//! that passes the specification's checks, and `.Trash-$uid` otherwise. It only renames, so
//! where no Trash can be made on a disk, or a rename cannot reach it (across a bind mount), the
//! path stays and no record of it is left. Nothing here lists, restores or empties a Trash.
//!
//! [freedesktop.org Trash specification]: https://specifications.freedesktop.org/trash/latest/

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::DirBuilder;
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use jiff::ZonedDateTime;
use rustix::fs::{Access, access};
use rustix::process::getuid;

use crate::apply::relocate::rename;

#[cfg(test)]
mod tests;

/// The longest name, in bytes, that Linux file systems take.
const NAME_MAX: usize = 255;
/// What a record's name ends in, after the name of what it is the record of.
const SUFFIX: &str = ".trashinfo";

/// The home Trash, where `data_home` is `$XDG_DATA_HOME` and `home` is `$HOME`. A relative
/// `data_home` counts as unset, as the XDG specification says.
pub(super) fn home_trash(data_home: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    data_home
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        })
        .map(|data| data.join("Trash"))
}

/// Whether a Trash can take what is at `path`, looked at without making or moving anything.
pub(super) fn check(home_trash: Option<&Path>, path: &Path) -> io::Result<()> {
    let (folder, _) = split(path)?;
    trash_for(home_trash, &folder, Purpose::Look).map(drop)
}

/// Moves what is at `path`, a symlink itself and not its target, to its Trash, recorded as
/// deleted at `now`. On an error it is still at `path`.
pub(super) fn put(home_trash: Option<&Path>, path: &Path, now: &ZonedDateTime) -> io::Result<()> {
    let (folder, name) = split(path)?;
    let trash = trash_for(home_trash, &folder, Purpose::Fill)?;
    let original = folder.join(name);
    // A disk's Trash records the way from the top of the disk, which holds wherever the disk is
    // mounted next.
    let recorded = match &trash.top {
        Some(top) => original.strip_prefix(top).map_err(io::Error::other)?,
        None => &original,
    };
    let record = record(recorded, now);
    let mut number = 1_u32;
    loop {
        let taken = taken_name(name, number);
        number += 1;
        let mut info_name = taken.clone();
        info_name.push(SUFFIX);
        let info = trash.folder.join("info").join(info_name);
        // Creating the record claims the name, against every other program that trashes.
        let mut file = match fs_err::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let moved = file
            .write_all(record.as_bytes())
            .and_then(|()| rename(&original, &trash.folder.join("files").join(&taken)));
        let Err(error) = moved else {
            return Ok(());
        };
        if let Err(leftover) = fs_err::remove_file(&info) {
            tracing::warn!(error = %leftover, "the record of a file that stayed is left behind");
        }
        // Something without a record has the name in `files`: the next one may be free.
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
}

/// The folder `path` is in, as the disk has it, and the name it has there.
fn split(path: &Path) -> io::Result<(PathBuf, &OsStr)> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    Ok((fs_err::canonicalize(folder)?, name))
}

/// Whether a Trash is looked for only to say whether there is one, or to move something there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Look,
    Fill,
}

/// A Trash folder that takes what is on one disk.
#[derive(Debug)]
struct TrashFolder {
    folder: PathBuf,
    /// The top of its disk, for a disk's own Trash.
    top: Option<PathBuf>,
}

/// The Trash for what is in `folder`. To [`Fill`](Purpose::Fill) it, its folders are made.
fn trash_for(home: Option<&Path>, folder: &Path, purpose: Purpose) -> io::Result<TrashFolder> {
    let disk = device(folder)?;
    if let Some(home) = home
        && device(nearest(home))? == disk
    {
        for part in [home.join("files"), home.join("info")] {
            match purpose {
                Purpose::Fill => private_folders()
                    .recursive(true)
                    .create(&part)
                    .map_err(|error| at(&part, &error))?,
                Purpose::Look => fillable(nearest(&part))?,
            }
        }
        return Ok(TrashFolder {
            folder: home.to_owned(),
            top: None,
        });
    }

    let top = folder
        .ancestors()
        .take_while(|above| device(above).is_ok_and(|other| other == disk))
        .last()
        .unwrap_or(folder);
    let user = getuid().as_raw();
    let found = |folder| TrashFolder {
        folder,
        top: Some(top.to_owned()),
    };

    let shared = top.join(".Trash");
    if let Ok(metadata) = fs_err::symlink_metadata(&shared) {
        // Without the sticky bit, anyone could swap another user's folder for their own. A
        // symlink is no folder here, as its own metadata was asked for.
        if metadata.is_dir() && metadata.mode() & 0o1000 != 0 {
            let own = shared.join(user.to_string());
            match disk_trash(&own, user, purpose) {
                Ok(()) => return Ok(found(own)),
                Err(error) => tracing::warn!(%error, "the disk's shared Trash is not used"),
            }
        } else {
            tracing::warn!(
                path = %shared.display(),
                "the disk's shared Trash is not used: it must be a folder, not a link, with the \
                 sticky bit set"
            );
        }
    }

    let own = top.join(format!(".Trash-{user}"));
    disk_trash(&own, user, purpose).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "no Trash can be made on the disk at {}: {error}",
                top.display()
            ),
        )
    })?;
    Ok(found(own))
}

/// Sees to it that `trash` and what it holds are folders of the user's own, not links, so that
/// nothing moved there ends up where someone else chose.
fn disk_trash(trash: &Path, user: u32, purpose: Purpose) -> io::Result<()> {
    for folder in [trash.to_owned(), trash.join("files"), trash.join("info")] {
        if purpose == Purpose::Fill
            && let Err(error) = private_folders().create(&folder)
            && error.kind() != ErrorKind::AlreadyExists
        {
            return Err(at(&folder, &error));
        }
        match fs_err::symlink_metadata(&folder) {
            Ok(metadata) if metadata.is_dir() && metadata.uid() == user => fillable(&folder)?,
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{} is not a folder of yours",
                    folder.display()
                )));
            }
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    return Err(error);
                }
                // Only looking finds one absent: filling has just made it.
                fillable(nearest(&folder))?;
            }
        }
    }
    Ok(())
}

/// Makes folders only their owner can look into.
fn private_folders() -> DirBuilder {
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    builder
}

/// Whether something can be put into `folder`.
fn fillable(folder: &Path) -> io::Result<()> {
    access(folder, Access::WRITE_OK.union(Access::EXEC_OK))
        .map_err(|error| at(folder, &error.into()))
}

fn at(path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// The closest of `path` and the folders above it that there is.
fn nearest(path: &Path) -> &Path {
    path.ancestors()
        .find(|above| fs_err::metadata(above).is_ok())
        .unwrap_or(path)
}

/// Which disk `path` is on.
fn device(path: &Path) -> io::Result<u64> {
    #[cfg(test)]
    if let Some(disk) = crate::testing::disk_of(path) {
        return Ok(disk);
    }
    Ok(fs_err::metadata(path)?.dev())
}

/// The name in the Trash for the `number`th try at what is called `name`: the name itself, then
/// with a number before its extension, cut short where its record's name would be too long.
fn taken_name(name: &OsStr, number: u32) -> OsString {
    let name = name.as_bytes();
    let dot = name
        .iter()
        .rposition(|&byte| byte == b'.')
        .filter(|&dot| dot > 0 && name.len() - dot <= 32)
        .unwrap_or(name.len());
    let (stem, extension) = name.split_at(dot);
    let number = if number == 1 {
        String::new()
    } else {
        format!(".{number}")
    };
    let room = NAME_MAX - SUFFIX.len() - number.len() - extension.len();
    let end = if stem.len() <= room {
        stem.len()
    } else {
        // Not inside a UTF-8 character, which starts at most three bytes back: some disks take
        // no name that is not UTF-8.
        (0..=room)
            .rev()
            .take(4)
            .find(|&at| stem.get(at).is_some_and(|byte| byte & 0xC0 != 0x80))
            .unwrap_or(room)
    };
    let (stem, _) = stem.split_at(end);
    OsString::from_vec([stem, number.as_bytes(), extension].concat())
}

/// The contents of the record of what was at `path` and is deleted at `now`.
fn record(path: &Path, now: &ZonedDateTime) -> String {
    format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        escaped(path.as_os_str().as_bytes()),
        now.strftime("%Y-%m-%dT%H:%M:%S")
    )
}

/// `path` escaped as in a URL, byte for byte, with its separators left as they are.
fn escaped(path: &[u8]) -> String {
    let mut escaped = String::with_capacity(path.len());
    for &byte in path {
        if byte.is_ascii_alphanumeric() || b"-_.~/".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}
