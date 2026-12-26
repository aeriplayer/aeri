//! A library over a temporary directory, for tests of what is stored.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::{Path, PathBuf};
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

type Watch = Arc<dyn Fn() + Send + Sync>;

/// What to run before each read of a file under a folder.
static WATCHES: Mutex<Vec<(PathBuf, Watch)>> = Mutex::new(Vec::new());

fn watches() -> MutexGuard<'static, Vec<(PathBuf, Watch)>> {
    WATCHES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `watch` as each file under `folder` is about to be read, on the thread reading it: how a
/// test acts at a known point of a scan.
pub(crate) fn on_read_under(folder: &Path, watch: impl Fn() + Send + Sync + 'static) {
    watches().push((folder.to_owned(), Arc::new(watch)));
}

/// Called by the reader as it starts on `path`.
pub(crate) fn trip(path: &Path) {
    // The locks are released before a watch runs and before the panic.
    let watching: Vec<Watch> = watches()
        .iter()
        .filter(|(folder, _)| path.starts_with(folder))
        .map(|(_, watch)| Arc::clone(watch))
        .collect();
    for watch in watching {
        watch();
    }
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

/// The databases opened as if their disk could not keep a write-ahead log.
static WITHOUT_LOG: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn without_log() -> MutexGuard<'static, Vec<PathBuf>> {
    WITHOUT_LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes the library open `database` as it would on a network disk, with a rollback journal:
/// SQLite's `unix-dotfile`, which has no shared memory. To be called before the database is made.
pub(crate) fn without_write_ahead_log(database: &Path) {
    without_log().push(database.to_owned());
}

/// The SQLite VFS to open `database` through, when not the default one.
pub(crate) fn vfs_of(database: &Path) -> Option<&'static std::ffi::CStr> {
    without_log()
        .iter()
        .any(|named| named == database)
        .then_some(c"unix-dotfile")
}

/// What to run in the middle of each copy of a database.
static COPIES: Mutex<Vec<(PathBuf, Watch)>> = Mutex::new(Vec::new());

fn copies() -> MutexGuard<'static, Vec<(PathBuf, Watch)>> {
    COPIES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `watch` while SQLite is part-way through each daily copy of `database`, on the thread
/// copying it, which is then reading the database.
pub(crate) fn on_copy_of(database: &Path, watch: impl Fn() + Send + Sync + 'static) {
    copies().push((database.to_owned(), Arc::new(watch)));
}

/// Called with the connection that is about to copy `database`.
pub(crate) fn watch_copy(mut connection: Connection, database: &Path) -> Connection {
    let Some(watch) = copies()
        .iter()
        .find(|(watched, _)| watched == database)
        .map(|(_, watch)| Arc::clone(watch))
    else {
        return connection;
    };
    // Once: SQLite calls the handler again and again as the copy goes on.
    let mut due = true;
    connection
        .progress_handler(
            1000,
            Some(move || {
                if std::mem::take(&mut due) {
                    watch();
                }
                false
            }),
        )
        .expect("the progress handler is set");
    connection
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
        if let Some(parent) = path.parent() {
            fs_err::create_dir_all(parent).expect("the parent is made");
        }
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

/// The next event that says the snapshot changed, past those that are about jobs.
pub(crate) async fn next_change(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<crate::LibraryEvent>,
) -> Option<crate::LibraryEvent> {
    loop {
        let event = events.recv().await;
        if matches!(event, Some(crate::LibraryEvent::Changed) | None) {
            return event;
        }
    }
}

/// As [`next_change`], of the events that have arrived already.
pub(crate) fn arrived_change(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<crate::LibraryEvent>,
) -> Option<crate::LibraryEvent> {
    std::iter::from_fn(|| events.try_recv().ok())
        .find(|event| *event == crate::LibraryEvent::Changed)
}
