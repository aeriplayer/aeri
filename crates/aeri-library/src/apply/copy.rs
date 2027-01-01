//! A copy of a file at another path, which replaces nothing: made under a temporary name,
//! flushed, and only then given its own. It is what `aeri copy` does, and the first half of a
//! move to another disk.

use std::fs::{FileTimes, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use aeri_core::FileStamp;

use crate::apply::ApplyError;
use crate::apply::relocate::rename;
use crate::write::{WriteError, flush, temporary_copy, unchanged};

/// The copy [`into_place`] made.
pub(super) struct Copied {
    /// The original as it was when it was copied.
    pub(super) original: Metadata,
    /// The copy's stamp: its disk may keep the time less finely than the original's.
    pub(super) stamp: FileStamp,
}

/// Copies the file at `from` to `to`, in a folder that is there, keeping its times, permissions
/// and attributes as far as the disk of `to` holds them. `made` are the folders made for it.
///
/// The copy is on the disk for good, under its name, when this returns. After an error there is
/// no copy and no temporary file.
pub(super) fn into_place(
    from: &Path,
    to: &Path,
    made: &[PathBuf],
    failed: impl Fn(io::Error) -> ApplyError,
) -> Result<Copied, ApplyError> {
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(failed(ErrorKind::InvalidInput.into()));
    };
    let original = fs_err::symlink_metadata(from).map_err(&failed)?;
    #[cfg(any(test, feature = "test-util"))]
    crate::hooks::before_read(from);
    let copy = temporary_copy(from, folder, name).map_err(&failed)?;
    let stamp = settle(copy.path(), &original).map_err(&failed)?;
    if !unchanged(&original, &fs_err::symlink_metadata(from).map_err(&failed)?) {
        return Err(WriteError::Changed {
            path: from.to_owned(),
        }
        .into());
    }
    rename(copy.path(), to).map_err(&failed)?;
    // The name it had is gone, so there is nothing for dropping it to remove.
    drop(copy);
    flush_names(folder, made).map_err(|error| {
        remove(to);
        failed(error)
    })?;
    #[cfg(test)]
    crate::testing::placed(to);
    Ok(Copied { original, stamp })
}

/// Gives the copy the times of the original, flushes it, and says what its stamp now is.
fn settle(copy: &Path, original: &Metadata) -> io::Result<FileStamp> {
    let file = fs_err::File::open(copy)?;
    let modified = original.modified()?;
    #[cfg(test)]
    let modified = crate::testing::kept_time(copy, modified);
    file.file().set_times(
        FileTimes::new()
            .set_modified(modified)
            .set_accessed(original.accessed()?),
    )?;
    flush(&file)?;
    FileStamp::of(&file.metadata()?)
}

/// Flushes the entry of a new file, and those of the folders made for it.
pub(super) fn flush_names(folder: &Path, made: &[PathBuf]) -> io::Result<()> {
    let above = made.iter().filter_map(|made| made.parent());
    for folder in above.chain([folder]) {
        flush(&fs_err::File::open(folder)?)?;
    }
    Ok(())
}

/// Removes a copy this job made, to leave things as they were.
pub(super) fn remove(copy: &Path) {
    if let Err(error) = fs_err::remove_file(copy) {
        tracing::warn!(%error, "a copy that could not be finished stays");
    }
}
