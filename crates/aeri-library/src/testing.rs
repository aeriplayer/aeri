//! A library over a temporary directory, for tests of what is stored.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::Track;
use rusqlite::Connection;
use tempfile::TempDir;

use crate::Library;

pub(crate) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A database and a music directory, both removed when it goes out of scope.
pub(crate) struct World {
    pub(crate) directory: TempDir,
    pub(crate) library: Library,
}

impl World {
    pub(crate) fn new() -> Self {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        fs_err::create_dir(directory.path().join("music")).expect("the music directory is made");
        let library =
            Library::open(&directory.path().join("library.db"), silent()).expect("it opens");
        Self { directory, library }
    }

    /// The music directory as the library knows it: resolved.
    pub(crate) fn music(&self) -> PathBuf {
        fs_err::canonicalize(self.directory.path().join("music")).expect("the directory exists")
    }

    pub(crate) fn database(&self) -> PathBuf {
        self.directory.path().join("library.db")
    }

    /// The database as SQLite sees it, whatever the writer has committed.
    pub(crate) fn raw(&self) -> Connection {
        Connection::open(self.database()).expect("the database opens")
    }

    /// Copies a fixture to `to`, under the music directory.
    pub(crate) fn put(&self, fixture_name: &str, to: &str) -> PathBuf {
        let path = self.music().join(to);
        fs_err::copy(fixture(fixture_name), &path).expect("the fixture is copied");
        path
    }

    /// Closes the library and opens the same database again.
    pub(crate) fn reopened(self) -> Self {
        let Self { directory, library } = self;
        drop(library);
        let library =
            Library::open(&directory.path().join("library.db"), silent()).expect("it reopens");
        Self { directory, library }
    }

    pub(crate) fn snapshot(&self) -> Vec<Arc<Track>> {
        self.library.snapshot().borrow().tracks().to_vec()
    }
}

/// A channel for the events nobody in the test reads.
pub(crate) fn silent() -> tokio::sync::mpsc::UnboundedSender<crate::LibraryEvent> {
    tokio::sync::mpsc::unbounded_channel().0
}
