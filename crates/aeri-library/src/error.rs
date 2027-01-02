//! What can go wrong in the library.

use std::io;
use std::path::PathBuf;

/// Why the library could not be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LibraryError {
    /// The database was written by a newer aeri, which this one will not downgrade.
    #[error(
        "the database at {} has schema version {found}; this aeri understands up to {supported}",
        path.display()
    )]
    NewerSchema {
        /// The database file.
        path: PathBuf,
        /// The version the file records.
        found: u32,
        /// The newest version this aeri can read.
        supported: u32,
    },

    /// SQLite refused to open, configure, migrate, or read the database.
    #[error("cannot use the library database at {}", path.display())]
    Database {
        /// The database file.
        path: PathBuf,
        /// What SQLite reported.
        #[source]
        source: DatabaseError,
    },

    /// The database could not be copied before it was to be migrated, so it was neither migrated
    /// nor opened.
    #[error(
        "cannot copy the database to {} before migrating it, so it was left as it is; make sure \
         that folder is writable and its disk has room, or, if the database is damaged, move it \
         away, then start aeri again",
        path.display()
    )]
    Backup {
        /// The copy that was to be made.
        path: PathBuf,
        /// Why it could not be.
        #[source]
        source: BackupError,
    },

    /// The directory to scan cannot be resolved.
    #[error("cannot scan {}", path.display())]
    Root {
        /// The directory as it was given.
        path: PathBuf,
        /// What the operating system reported.
        #[source]
        source: io::Error,
    },

    /// The folder to scan does not exist or is empty, though the library knows it or its
    /// tracks: its disk may not be mounted.
    #[error(
        "{} is not there: it does not exist or is empty, so no track was marked missing; connect \
         its disk or put its files back, then scan again, or, if you emptied a library folder on \
         purpose, remove it from the library",
        path.display()
    )]
    NotThere {
        /// The library folder, or the directory that was to become one.
        path: PathBuf,
    },

    /// A folder to remove is not one of the library's.
    #[error(
        "{} is not a library folder; name one of those the library has",
        path.display()
    )]
    NotAFolder {
        /// The folder as it was given.
        path: PathBuf,
    },

    /// A reconnect named a track whose file has not moved.
    #[error("there is still a file at {}, so its track has not moved", path.display())]
    StillThere {
        /// The path the track has.
        path: PathBuf,
    },

    /// A reconnect named a path the library has no track for.
    #[error("the library has no track at {}; name the path the track had", path.display())]
    Unknown {
        /// The path as it was given.
        path: PathBuf,
    },

    /// The file to reconnect a track to cannot be read.
    #[error("cannot read {}: {reason}", path.display())]
    Unreadable {
        /// The path as it was given.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },

    /// Whether a track's file is still where it was cannot be told.
    #[error("cannot look for the file at {}", path.display())]
    Look {
        /// The path the track has.
        path: PathBuf,
        /// What the operating system reported.
        #[source]
        source: io::Error,
    },

    /// The library stopped before the request finished.
    #[error("the library stopped before the request finished")]
    Stopped,

    /// One of the library's threads could not be started.
    #[error("failed to start a library thread")]
    Spawn(#[source] io::Error),
}

/// Why the copies could not be listed, or one could not be restored. Unless it says otherwise,
/// the database is as it was.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RestoreError {
    /// The directory of copies cannot be read.
    #[error("cannot list the copies in {}; make sure that folder can be read", directory.display())]
    List {
        /// The directory of copies.
        directory: PathBuf,
        /// What the operating system reported.
        #[source]
        source: io::Error,
    },

    /// The copy is missing, or is not a whole database.
    #[error("cannot restore {}; choose another copy", path.display())]
    Unreadable {
        /// The copy.
        path: PathBuf,
        /// What is wrong with it.
        #[source]
        source: BackupError,
    },

    /// The copy was made by a newer aeri.
    #[error(
        "cannot restore {}: it has schema version {found}, and this aeri understands up to \
         {supported}; use the aeri that made it",
        path.display()
    )]
    Newer {
        /// The copy.
        path: PathBuf,
        /// The version the file records.
        found: u32,
        /// The newest version this aeri can read.
        supported: u32,
    },

    /// The file is a database, but not one of aeri's.
    #[error("{} is not an aeri database; choose another copy", path.display())]
    Foreign {
        /// The file.
        path: PathBuf,
    },

    /// The database to be replaced could not be kept.
    #[error(
        "cannot keep the database being replaced as {}, so it was left as it is; make sure that \
         folder is writable and its disk has room",
        path.display()
    )]
    Keep {
        /// The copy that was to be made.
        path: PathBuf,
        /// Why it could not be.
        #[source]
        source: BackupError,
    },

    /// The copy could not be put in place of the database.
    #[error(
        "cannot put the copy in place of {}; make sure its folder is writable and its disk has \
         room, then restore again",
        database.display()
    )]
    Replace {
        /// The database.
        database: PathBuf,
        /// Why it could not be replaced.
        #[source]
        source: BackupError,
    },

    /// The copy is in place of the database, which could not be made durable.
    #[error(
        "the copy is in place of {}, but that could not be flushed to disk, so a power cut may \
         undo it; restore again",
        database.display()
    )]
    Unflushed {
        /// The database.
        database: PathBuf,
        /// What the operating system reported.
        #[source]
        source: io::Error,
    },
}

/// A failure reported by the database engine.
///
/// Opaque on purpose: the engine's own error type is an implementation detail.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct DatabaseError(Cause);

#[derive(Debug, thiserror::Error)]
enum Cause {
    #[error(transparent)]
    Sqlite(rusqlite::Error),
    #[error(transparent)]
    Migration(rusqlite_migration::Error),
}

/// What went wrong with a copy of the database.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct BackupError(#[from] pub(crate) CopyFault);

#[derive(Debug, thiserror::Error)]
pub(crate) enum CopyFault {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("it failed SQLite's check: {0}")]
    Damaged(String),
}

impl LibraryError {
    pub(crate) fn database(path: &std::path::Path, source: rusqlite::Error) -> Self {
        Self::Database {
            path: path.to_owned(),
            source: DatabaseError(Cause::Sqlite(source)),
        }
    }

    pub(crate) fn migration(path: &std::path::Path, source: rusqlite_migration::Error) -> Self {
        Self::Database {
            path: path.to_owned(),
            source: DatabaseError(Cause::Migration(source)),
        }
    }
}
