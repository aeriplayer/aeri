//! One player per database.

use std::fs::TryLockError;
use std::path::{Path, PathBuf};

use crate::error::PlayerError;

/// An exclusive lock on `<database>.lock`, held until it is dropped.
#[derive(Debug)]
pub(crate) struct DatabaseLock {
    database: PathBuf,
    _held: fs_err::File,
}

impl DatabaseLock {
    /// Takes the lock for `database`, creating the lock file if it is missing.
    pub(crate) fn acquire(database: &Path) -> Result<Self, PlayerError> {
        let path = beside(database, ".lock");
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
            Ok(()) => Ok(Self {
                database: database.to_owned(),
                _held: file,
            }),
            Err(TryLockError::WouldBlock) => Err(PlayerError::InUse {
                database: database.to_owned(),
            }),
            Err(TryLockError::Error(source)) => Err(lock_error(source)),
        }
    }
}

impl DatabaseLock {
    /// The database this lock is for.
    pub(crate) fn database(&self) -> &Path {
        &self.database
    }
}

/// A file that goes with `database`: its file name with `suffix` appended, in the same
/// directory.
pub(crate) fn beside(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_beside_the_database_keeps_its_whole_name() {
        assert_eq!(
            beside(Path::new("/data/aeri/library.db"), ".lock"),
            Path::new("/data/aeri/library.db.lock")
        );
        assert_eq!(
            beside(Path::new("library"), ".sock"),
            Path::new("library.sock")
        );
    }
}
