//! A library over a temporary directory, for tests of what is stored.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aeri_core::Track;
use rusqlite::Connection;
use tempfile::TempDir;

use crate::Library;

pub(crate) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The reads of a path that are still to work before one panics.
static FAULTS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

fn faults() -> MutexGuard<'static, BTreeMap<PathBuf, usize>> {
    FAULTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes one parse of the file at `path` panic, after `reads` that work: a fault in a parser,
/// which no fixture can be relied on to set off.
pub(crate) fn panic_on_read(path: &Path, reads: usize) {
    faults().insert(path.to_owned(), reads);
}

/// The reader's ends of a [`HeldRead`]: it says it has started, then waits.
type Hold = (Sender<()>, Receiver<()>);

static HOLDS: Mutex<BTreeMap<PathBuf, Hold>> = Mutex::new(BTreeMap::new());

/// A read that waits part-way until this is dropped, which keeps the scan it belongs to running.
pub(crate) struct HeldRead {
    pub(crate) started: Receiver<()>,
    _release: Sender<()>,
}

/// Makes the next parse of the file at `path` wait.
pub(crate) fn hold_read(path: &Path) -> HeldRead {
    let (start, started) = channel();
    let (release, released) = channel();
    HOLDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(path.to_owned(), (start, released));
    HeldRead {
        started,
        _release: release,
    }
}

/// Called by the reader as it starts on `path`.
pub(crate) fn trip(path: &Path) {
    let held = HOLDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(path);
    if let Some((start, released)) = held
        && start.send(()).is_ok()
    {
        // Nothing is ever sent: this returns when the test drops its end.
        released.recv().unwrap_or_default();
    }
    // The lock is released before the panic.
    let due = match faults().entry(path.to_owned()) {
        Entry::Occupied(mut fault) if *fault.get() > 0 => {
            *fault.get_mut() -= 1;
            false
        }
        Entry::Occupied(fault) => {
            fault.remove();
            true
        }
        Entry::Vacant(_) => false,
    };
    assert!(!due, "the parser fault a test asked for");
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
