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

    /// The directory to scan cannot be resolved.
    #[error("cannot scan {}", path.display())]
    Root {
        /// The directory as it was given.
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
