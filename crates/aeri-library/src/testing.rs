//! A library over a temporary directory, for tests of what is stored.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aeri_core::{ChangeSet, FieldName, FileChange, FileStamp, Tags, Track};
use rusqlite::Connection;
use tempfile::TempDir;

use crate::{Library, read_track};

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

/// The folders a test has made other disks, each with how finely it keeps time.
static DISKS: Mutex<Vec<(PathBuf, Duration)>> = Mutex::new(Vec::new());

fn disks() -> MutexGuard<'static, Vec<(PathBuf, Duration)>> {
    DISKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes `folder` a disk of its own, which a rename does not cross and which keeps times in steps
/// of `step`: what no test can count on the machine to have.
pub(crate) fn another_disk(folder: &Path, step: Duration) {
    disks().push((folder.to_owned(), step));
}

/// Whether a test says that `from` and `to` are on two disks.
pub(crate) fn crosses_disks(from: &Path, to: &Path) -> bool {
    disks()
        .iter()
        .any(|(disk, _)| from.starts_with(disk) != to.starts_with(disk))
}

/// The number a test gave the disk `path` is on, if it made one of it: none a real disk has.
pub(crate) fn disk_of(path: &Path) -> Option<u64> {
    let index = disks()
        .iter()
        .position(|(disk, _)| path.starts_with(disk))?;
    Some(u64::MAX - u64::try_from(index).expect("tests make few disks"))
}

/// Whether a test says that `path` is on another disk, which planning takes to be one without
/// attributes of its own.
pub(crate) fn is_another_disk(path: &Path) -> bool {
    disks().iter().any(|(disk, _)| path.starts_with(disk))
}

/// `time` as the disk `path` is on keeps it.
pub(crate) fn kept_time(path: &Path, time: SystemTime) -> SystemTime {
    let step = disks()
        .iter()
        .find(|(disk, _)| path.starts_with(disk))
        .map(|&(_, step)| step);
    let since = time.duration_since(UNIX_EPOCH);
    match (step, since) {
        (Some(step), Ok(since)) if !step.is_zero() => {
            let rest = since.as_nanos() % step.as_nanos();
            time - Duration::from_nanos(u64::try_from(rest).expect("a step is short"))
        }
        _ => time,
    }
}

type Watch = Arc<dyn Fn() + Send + Sync>;

/// What to run once a copy has its name in a folder.
static PLACED: Mutex<Vec<(PathBuf, Watch)>> = Mutex::new(Vec::new());

/// Runs `watch` once a copy has its name under `folder`, before anything else is done with its
/// original.
pub(crate) fn on_placed(folder: &Path, watch: impl Fn() + Send + Sync + 'static) {
    PLACED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((folder.to_owned(), Arc::new(watch)));
}

/// Called by a copy once it has its name at `path`.
pub(crate) fn placed(path: &Path) {
    // The lock is released before a watch runs.
    let watching: Vec<Watch> = PLACED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(folder, _)| path.starts_with(folder))
        .map(|(_, watch)| Arc::clone(watch))
        .collect();
    for watch in watching {
        watch();
    }
}

/// What to run before a scan lists a folder.
static LISTINGS: Mutex<Vec<(PathBuf, Watch)>> = Mutex::new(Vec::new());

/// Runs `watch` each time a scan of a directory under `folder` is about to list it: after what
/// the scan checks of its folders beforehand.
pub(crate) fn on_listing_under(folder: &Path, watch: impl Fn() + Send + Sync + 'static) {
    LISTINGS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((folder.to_owned(), Arc::new(watch)));
}

/// Called by a scan before it lists `root`.
pub(crate) fn before_listing(root: &Path) {
    // The lock is released before a watch runs.
    let watching: Vec<Watch> = LISTINGS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(folder, _)| root.starts_with(folder))
        .map(|(_, watch)| Arc::clone(watch))
        .collect();
    for watch in watching {
        watch();
    }
}

/// What to run before each open of a file under a folder.
static OPENS: Mutex<Vec<(PathBuf, OpenWatch)>> = Mutex::new(Vec::new());

type OpenWatch = Arc<dyn Fn(&Path) + Send + Sync>;

/// Runs `watch` as each file under `folder` is about to be opened to be read, with its path.
/// With [`on_read_under`], the reader already holds the file it will read.
pub(crate) fn on_open_under(folder: &Path, watch: impl Fn(&Path) + Send + Sync + 'static) {
    OPENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((folder.to_owned(), Arc::new(watch)));
}

/// Called by the reader before it opens `path`.
pub(crate) fn before_open(path: &Path) {
    // The lock is released before a watch runs.
    let watching: Vec<OpenWatch> = OPENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(folder, _)| path.starts_with(folder))
        .map(|(_, watch)| Arc::clone(watch))
        .collect();
    for watch in watching {
        watch(path);
    }
}

/// Runs `watch` as each file under `folder` is about to be read, on the thread reading it: how a
/// test acts at a known point of a scan.
pub(crate) fn on_read_under(folder: &Path, watch: impl Fn() + Send + Sync + 'static) {
    crate::hooks::on_read_under(folder, move |_| watch());
}

/// Called by the reader as it starts on `path`.
pub(crate) fn trip(path: &Path) {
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

/// What to run between two parts of an add of files under a folder.
static PARTS: Mutex<Vec<(PathBuf, OpenWatch)>> = Mutex::new(Vec::new());

/// Called by an add's thread once a part of its files is stored, with the last of them.
pub(crate) fn part_stored(last: &Path) {
    // The lock is released before a watch runs.
    let watching: Vec<OpenWatch> = PARTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(folder, _)| last.starts_with(folder))
        .map(|(_, watch)| Arc::clone(watch))
        .collect();
    for watch in watching {
        watch(last);
    }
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

    /// As [`new`](Self::new), with the music folder one of the library's already, so that what is
    /// added from it is in the library whether or not anything holds it. Nothing rescans it: the
    /// quiet never comes.
    pub(crate) fn rooted() -> Self {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        let music = directory.path().join("music");
        fs_err::create_dir(&music).expect("the music directory is made");
        let database = directory.path().join("library.db");
        drop(Library::open(&database, silent()).expect("it opens"));
        let music = fs_err::canonicalize(music).expect("the directory exists");
        Connection::open(&database)
            .expect("the database opens")
            .execute(
                "INSERT INTO root (path) VALUES (?1)",
                [music.as_os_str().as_bytes()],
            )
            .expect("the folder is inserted");
        let quiet = Duration::from_secs(3600);
        let library = Library::open_quiet(&database, quiet, silent()).expect("it reopens");
        Self { directory, library }
    }

    /// As [`new`](Self::new), with a folder beside the music for a Trash.
    pub(crate) fn trashing() -> Self {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        fs_err::create_dir(directory.path().join("music")).expect("the music directory is made");
        let database = directory.path().join("library.db");
        let trash = directory.path().join("trash");
        let library = Library::open_with_trash(&database, trash, silent()).expect("it opens");
        Self { directory, library }
    }

    /// Puts a file that is no audio in the music directory, so that it is not empty once a
    /// test takes the audio out: an empty one is taken for a disk that is not there.
    pub(crate) fn keep_music_there(&self) {
        fs_err::write(self.music().join("notes.txt"), "not audio").expect("written");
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

/// How long a test waits for what should happen at once.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

/// A scan held at the second file it reads, with the first read and not yet handed over; or an
/// add held at its first.
pub(crate) struct Held {
    first: Receiver<PathBuf>,
    _release: Sender<()>,
}

impl Held {
    /// Holds with the second file open. To be called before the scan starts.
    pub(crate) fn under(folder: &Path) -> Self {
        let (held, watch) = Self::watching(1);
        crate::hooks::on_read_under(folder, watch);
        held
    }

    /// Holds before the second file is opened. To be called before the scan starts.
    pub(crate) fn opening(folder: &Path) -> Self {
        let (held, watch) = Self::watching(1);
        on_open_under(folder, watch);
        held
    }

    /// Holds with the first file open, and lets every later read through: for an add of one
    /// file, whose file a write or a move then reads too.
    pub(crate) fn at_first_read(folder: &Path) -> Self {
        let (held, watch) = Self::watching(0);
        crate::hooks::on_read_under(folder, watch);
        held
    }

    /// As [`at_first_read`](Self::at_first_read), before the file is opened.
    pub(crate) fn at_first_open(folder: &Path) -> Self {
        let (held, watch) = Self::watching(0);
        on_open_under(folder, watch);
        held
    }

    /// Holds an add of files under `folder` once its first part is stored, with the writer
    /// free.
    pub(crate) fn after_first_part(folder: &Path) -> Self {
        let (held, watch) = Self::watching(0);
        PARTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((folder.to_owned(), Arc::new(watch)));
        held
    }

    /// Holds at the read numbered `at`, counting from 0, and reports the first one's path.
    fn watching(at: usize) -> (Self, impl Fn(&Path) + Send + Sync + 'static) {
        let (first, at_first) = channel();
        let (release, released) = channel::<()>();
        let released = Mutex::new(released);
        let reads = AtomicUsize::new(0);
        let read = Mutex::new(PathBuf::new());
        let watch = move |path: &Path| {
            let number = reads.fetch_add(1, Ordering::SeqCst);
            if number == 0 {
                path.clone_into(&mut read.lock().expect("not poisoned"));
            }
            if number == at {
                let read = read.lock().expect("not poisoned").clone();
                first.send(read).expect("the test listens");
                // Until the test drops its end.
                let _gone = released.lock().expect("not poisoned").recv();
            }
        };
        let held = Self {
            first: at_first,
            _release: release,
        };
        (held, watch)
    }

    /// The file that was read before the scan stopped where it is.
    pub(crate) fn first(&self) -> PathBuf {
        self.first.recv_timeout(PATIENCE).expect("the scan reads")
    }
}

/// Everything stored, which the writer answers only once it gets to the question.
pub(crate) fn session(world: &World) -> crate::Session {
    let library = world.library.clone();
    let (answer, answered) = channel();
    thread::Builder::new()
        .name("test-session".into())
        .spawn(move || answer.send(library.session()))
        .expect("the thread starts");
    answered
        .recv_timeout(PATIENCE)
        .expect("the writer answers while the read is held")
        .expect("it loads")
}

pub(crate) fn title(world: &World, path: &Path) -> Option<String> {
    world
        .snapshot()
        .iter()
        .find(|track| track.source == aeri_core::Source::File(path.to_owned()))
        .expect("the track is there")
        .tags
        .title()
        .map(str::to_owned)
}

pub(crate) fn retitled(path: &Path) -> Arc<ChangeSet> {
    let before = read_track(path).expect("it reads").track.tags;
    let after: Tags = std::iter::once((FieldName::from("TITLE"), Arc::from("New"))).collect();
    let stamp = FileStamp::of(&fs_err::metadata(path).expect("it is there")).expect("timed");
    let change = FileChange::tags(path.to_owned(), stamp, before, after).expect("they differ");
    Arc::new(ChangeSet::new([change]).expect("one change"))
}

pub(crate) async fn write_new_title(world: &World, path: &Path) {
    let report = tokio::time::timeout(PATIENCE, world.library.apply(retitled(path)))
        .await
        .expect("the write reports while the read is held")
        .expect("the library runs");
    assert_eq!(report.applied.len(), 1, "{report:?}");
}

/// Moves the file at `path` to the Trash with a read held.
pub(crate) async fn trash_file(world: &World, path: &Path) {
    let stamp = FileStamp::of(&fs_err::metadata(path).expect("it is there")).expect("timed");
    let change = FileChange::trashed(path.to_owned(), stamp);
    let changes = Arc::new(ChangeSet::new([change]).expect("one change"));
    let applied = tokio::time::timeout(PATIENCE, world.library.apply(changes))
        .await
        .expect("the write reports while the read is held")
        .expect("the library runs");
    assert_eq!(applied.applied.len(), 1, "{applied:?}");
}

/// Moves `from` to `to` with a read held.
pub(crate) async fn move_file(world: &World, from: &Path, to: &Path) {
    let stamp = FileStamp::of(&fs_err::metadata(from).expect("it is there")).expect("timed");
    let change = FileChange::moved(from.to_owned(), stamp, to.to_owned()).expect("another path");
    let changes = Arc::new(ChangeSet::new([change]).expect("one change"));
    let applied = tokio::time::timeout(PATIENCE, world.library.apply(changes))
        .await
        .expect("the move reports while the read is held")
        .expect("the library runs");
    assert_eq!(applied.applied.len(), 1, "{applied:?}");
}
