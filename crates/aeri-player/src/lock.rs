//! One player per database (ADR 0049).

use std::ffi::OsString;
use std::fs::TryLockError;
use std::path::{Path, PathBuf};

use crate::error::PlayerError;

/// An exclusive lock on `<database>.lock`, held until it is dropped.
#[derive(Debug)]
pub(crate) struct DatabaseLock {
    _held: fs_err::File,
}

impl DatabaseLock {
    /// Takes the lock for `database`, creating the lock file if it is missing.
    pub(crate) fn acquire(database: &Path) -> Result<Self, PlayerError> {
        let path = path_for(database);
        let lock_error = |source| PlayerError::Lock {
            path: path.clone(),
            source,
        };
        let file = fs_err::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(lock_error)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _held: file }),
            Err(TryLockError::WouldBlock) => Err(PlayerError::InUse {
                database: database.to_owned(),
            }),
            Err(TryLockError::Error(source)) => Err(lock_error(source)),
        }
    }
}

/// The lock file for `database`: its file name with `.lock` appended, in the same directory.
fn path_for(database: &Path) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(OsString::from(".lock"));
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_file_sits_beside_the_database_and_keeps_its_whole_name() {
        assert_eq!(
            path_for(Path::new("/data/aeri/library.db")),
            Path::new("/data/aeri/library.db.lock")
        );
        assert_eq!(path_for(Path::new("library")), Path::new("library.lock"));
    }
}
