use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use aeri_core::JobKind;
use notify::event::{AccessKind, CreateKind, Flag, ModifyKind};
use notify::{Event, EventKind};
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::timeout;

use super::*;
use crate::Library;
use crate::LibraryEvent;
use crate::scan::ScanReport;
use crate::snapshot::Snapshot;
use crate::testing::silent;

const PATIENCE: Duration = Duration::from_secs(20);

/// Short, so that the tests wait for the watcher and not for the default two seconds.
const QUIET_FOR_TESTS: Duration = Duration::from_millis(100);

fn event(kind: EventKind, path: &str) -> Event {
    Event::new(kind).add_path(PathBuf::from(path))
}

fn created(path: &str) -> Event {
    event(EventKind::Create(CreateKind::File), path)
}

fn roots(paths: &[&str]) -> Roots {
    let mut roots = Roots::default();
    for path in paths {
        roots.add(PathBuf::from(path));
    }
    roots
}

#[test]
fn a_change_under_a_root_names_that_root_and_no_other() {
    let mut roots = roots(&["/music", "/podcasts"]);

    assert!(roots.hint(&Ok(created("/music/a/b.flac"))));

    assert_eq!(roots.take_dirty(), [PathBuf::from("/music")]);
}

#[test]
fn a_root_is_named_once_however_many_changes_there_were() {
    let mut roots = roots(&["/music"]);

    assert!(roots.hint(&Ok(created("/music/a.flac"))));
    assert!(roots.hint(&Ok(created("/music/b.flac"))));

    assert_eq!(roots.take_dirty(), [PathBuf::from("/music")]);
    assert_eq!(roots.take_dirty(), Vec::<PathBuf>::new());
}

#[test]
fn a_path_beside_a_root_is_not_under_it() {
    let mut roots = roots(&["/music"]);

    assert!(!roots.hint(&Ok(created("/music-videos/a.mkv"))));
    assert!(!roots.hint(&Ok(created("/elsewhere/a.flac"))));

    assert_eq!(roots.take_dirty(), Vec::<PathBuf>::new());
}

#[test]
fn opening_a_file_is_not_a_change() {
    let mut roots = roots(&["/music"]);
    let kinds = [
        EventKind::Access(AccessKind::Open(notify::event::AccessMode::Any)),
        EventKind::Access(AccessKind::Close(notify::event::AccessMode::Read)),
    ];

    for kind in kinds {
        assert!(!roots.hint(&Ok(event(kind, "/music/a.flac"))));
    }

    assert_eq!(roots.take_dirty(), Vec::<PathBuf>::new());
}

#[test]
fn a_modification_is_a_change() {
    let mut roots = roots(&["/music"]);

    assert!(roots.hint(&Ok(event(
        EventKind::Modify(ModifyKind::Any),
        "/music/a.flac"
    ))));
}

#[test]
fn a_failure_of_the_watcher_names_every_root() {
    let mut roots = roots(&["/music", "/podcasts"]);

    assert!(roots.hint(&Err(notify::Error::generic("the queue overflowed"))));

    assert_eq!(
        roots.take_dirty(),
        [PathBuf::from("/music"), PathBuf::from("/podcasts")]
    );
}

#[test]
fn a_request_to_rescan_names_every_root() {
    let mut roots = roots(&["/music", "/podcasts"]);
    let rescan = Event::new(EventKind::Other)
        .add_path(PathBuf::from("/elsewhere"))
        .set_flag(Flag::Rescan);

    assert!(roots.hint(&Ok(rescan)));

    assert_eq!(roots.take_dirty().len(), 2);
}

#[test]
fn nothing_is_named_when_no_root_is_watched() {
    let mut roots = Roots::default();

    assert!(!roots.hint(&Err(notify::Error::generic("the queue overflowed"))));
    assert!(!roots.hint(&Ok(created("/music/a.flac"))));
}

#[test]
fn a_root_added_twice_is_one_root() {
    let mut roots = roots(&["/music", "/music"]);

    assert!(roots.hint(&Err(notify::Error::generic("lost events"))));

    assert_eq!(roots.take_dirty().len(), 1);
}

/// The watch thread on its own: the test sends the messages the file system and the library
/// would, and plays the writer.
struct Loop {
    messages: Sender<Message>,
    jobs: UnboundedReceiver<Job>,
    thread: JoinHandle<()>,
}

impl Loop {
    const QUIET: Duration = Duration::from_millis(300);

    fn start() -> Self {
        let (messages, inbox) = channel();
        let (jobs_sender, jobs) = unbounded_channel();
        let thread = thread::Builder::new()
            .name("test-watch".into())
            .spawn(move || run(&inbox, &jobs_sender, Self::QUIET))
            .expect("the thread starts");
        messages
            .send(Message::Root(PathBuf::from("/music")))
            .expect("the thread is listening");
        Self {
            messages,
            jobs,
            thread,
        }
    }

    fn change(&self) {
        self.messages
            .send(Message::Event(Ok(created("/music/a.flac"))))
            .expect("the thread is listening");
    }

    /// The scan job the thread sends once its root has been quiet, answered as a writer would.
    fn rescan(&mut self) -> PathBuf {
        let Some(Job::Scan {
            root,
            reply,
            origin: Origin::Rescan,
        }) = self.jobs.blocking_recv()
        else {
            panic!("the thread asked for a rescan");
        };
        reply
            .send(Ok(ScanReport::default()))
            .expect("the thread waits for the answer");
        root
    }
}

#[test]
fn a_root_is_rescanned_only_once_it_has_been_quiet_for_the_whole_window() {
    let mut thread = Loop::start();

    let mut last = Instant::now();
    for _ in 0..8 {
        thread.change();
        last = Instant::now();
        thread::sleep(Duration::from_millis(50));
    }
    let root = thread.rescan();

    assert!(last.elapsed() >= Loop::QUIET);
    assert_eq!(root, Path::new("/music"));
}

#[test]
fn a_root_is_rescanned_again_after_each_burst() {
    let mut thread = Loop::start();

    thread.change();
    thread.rescan();
    thread.change();

    assert_eq!(thread.rescan(), Path::new("/music"));
}

#[test]
fn stopping_ends_the_thread_without_a_rescan() {
    let mut thread = Loop::start();
    thread.change();

    thread
        .messages
        .send(Message::Stop)
        .expect("it is listening");
    thread.thread.join().expect("the thread ends");

    assert!(thread.jobs.try_recv().is_err());
}

#[test]
fn dropping_the_watcher_waits_for_its_thread() {
    let (jobs, _writer) = unbounded_channel();

    let watcher = Watcher::start(jobs.clone(), QUIET_FOR_TESTS);
    assert!(jobs.strong_count() > 1);
    drop(watcher);

    assert_eq!(jobs.strong_count(), 1);
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A library that follows a music directory, both removed when it goes out of scope.
struct World {
    directory: TempDir,
    library: Library,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        fs_err::create_dir(directory.path().join("music")).expect("the music directory is made");
        let library =
            Library::open_quiet(&Self::database_in(&directory), QUIET_FOR_TESTS, silent())
                .expect("the library opens");
        Self { directory, library }
    }

    fn database_in(directory: &TempDir) -> PathBuf {
        directory.path().join("library.db")
    }

    /// The music directory as the library knows it: resolved.
    fn music(&self) -> PathBuf {
        fs_err::canonicalize(self.directory.path().join("music")).expect("the directory exists")
    }

    fn put(&self, name: &str, to: &str) -> PathBuf {
        let path = self.music().join(to);
        fs_err::copy(fixture(name), &path).expect("the fixture is copied");
        path
    }

    async fn scan(&self) {
        self.library
            .scan(self.music())
            .await
            .expect("the scan succeeds");
    }

    /// Waits on the snapshot channel until `wanted` holds of a snapshot.
    async fn until(&self, wanted: impl Fn(&Snapshot) -> bool + Send) {
        let mut snapshot = self.library.snapshot();
        timeout(
            PATIENCE,
            snapshot.wait_for(move |snapshot| wanted(snapshot)),
        )
        .await
        .expect("the snapshot changed in time")
        .expect("the library is running");
    }

    async fn has(&self, path: &Path) {
        self.until(|snapshot| snapshot.get(path).is_some()).await;
    }

    async fn lacks(&self, path: &Path) {
        self.until(|snapshot| snapshot.get(path).is_none()).await;
    }
}

#[tokio::test]
async fn a_new_file_arrives_in_the_snapshot_without_a_scan() {
    let world = World::new();
    world.scan().await;

    let path = world.put("no-tags.flac", "new.flac");

    world.has(&path).await;
}

#[tokio::test]
async fn a_file_in_a_new_directory_arrives() {
    let world = World::new();
    world.scan().await;

    fs_err::create_dir(world.music().join("album")).expect("the directory is made");
    let path = world.put("no-tags.flac", "album/one.flac");

    world.has(&path).await;
}

#[tokio::test]
async fn a_removed_file_leaves_the_snapshot() {
    let world = World::new();
    let path = world.put("no-tags.flac", "old.flac");
    world.scan().await;
    world.has(&path).await;

    // A folder with nothing in it would not be there.
    fs_err::write(world.music().join("notes.txt"), "not audio").expect("written");
    fs_err::remove_file(&path).expect("the file is removed");

    world.lacks(&path).await;
}

#[tokio::test]
async fn a_rewritten_file_is_read_again() {
    let world = World::new();
    let path = world.put("no-tags.flac", "song.flac");
    world.scan().await;
    world
        .until(|snapshot| {
            snapshot
                .get(&path)
                .is_some_and(|track| track.tags.iter().next().is_none())
        })
        .await;

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file is replaced");

    world
        .until(|snapshot| {
            snapshot
                .get(&path)
                .is_some_and(|track| track.tags.iter().next().is_some())
        })
        .await;
}

#[tokio::test]
async fn a_root_the_database_remembers_is_watched_after_a_restart() {
    let world = World::new();
    world.scan().await;
    let database = World::database_in(&world.directory);
    let World { directory, library } = world;
    drop(library);

    let library = Library::open_quiet(&database, QUIET_FOR_TESTS, silent()).expect("it reopens");
    let world = World { directory, library };
    let path = world.put("no-tags.flac", "after.flac");

    world.has(&path).await;
}

#[tokio::test]
async fn a_change_under_a_replaced_folder_is_followed_by_one_rescan() {
    let directory = tempfile::tempdir().expect("the temporary directory is created");
    let (events, mut heard) = unbounded_channel();
    let library = Library::open_quiet(&World::database_in(&directory), QUIET_FOR_TESTS, events)
        .expect("the library opens");
    fs_err::create_dir_all(directory.path().join("music/album")).expect("the folders are made");
    let world = World { directory, library };
    world
        .library
        .scan(world.music().join("album"))
        .await
        .expect("the folder is scanned");
    world.scan().await;
    // Long enough for any rescan that the scans themselves set off.
    tokio::time::sleep(QUIET_FOR_TESTS * 10).await;
    while heard.try_recv().is_ok() {}

    // Moved in whole, so that there is one change.
    let outside = world.directory.path().join("new.flac");
    fs_err::copy(fixture("no-tags.flac"), &outside).expect("the fixture is copied");
    let path = world.music().join("album/new.flac");
    fs_err::rename(&outside, &path).expect("the file is moved in");

    world.has(&path).await;
    // Long enough for a second rescan, had there been one to do.
    tokio::time::sleep(QUIET_FOR_TESTS * 10).await;
    let mut rescans: Vec<_> = std::iter::from_fn(|| heard.try_recv().ok())
        .filter_map(|event| match event {
            LibraryEvent::JobRunning(job) => Some((job.id, job.kind)),
            _ => None,
        })
        .collect();
    rescans.dedup_by_key(|(id, _)| *id);
    let scanned: Vec<JobKind> = rescans.into_iter().map(|(_, kind)| kind).collect();
    assert_eq!(
        scanned,
        [JobKind::Scan {
            root: world.music()
        }]
    );
}

#[tokio::test]
async fn a_root_that_has_gone_does_not_stop_the_library() {
    let world = World::new();
    world.scan().await;
    let database = World::database_in(&world.directory);
    let World { directory, library } = world;
    drop(library);
    fs_err::remove_dir_all(directory.path().join("music")).expect("the root is removed");

    let library =
        Library::open_quiet(&database, QUIET_FOR_TESTS, silent()).expect("it still opens");

    let other = directory.path().join("other");
    fs_err::create_dir(&other).expect("the directory is made");
    fs_err::copy(fixture("no-tags.flac"), other.join("a.flac")).expect("the fixture is copied");
    library
        .scan(other)
        .await
        .expect("another root can be scanned");
    assert_eq!(library.snapshot().borrow().tracks().len(), 1);
}

#[test]
fn dropping_the_library_stops_the_watcher_even_while_it_has_something_to_rescan() {
    let world = World::new();
    let (done, finished) = channel();

    let dropper = thread::Builder::new()
        .name("test-dropper".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("a runtime");
            runtime.block_on(world.scan());
            world.put("no-tags.flac", "one.flac");
            world.put("no-tags.mp3", "two.mp3");
            drop(world);
            done.send(()).expect("the test is listening");
        })
        .expect("the thread starts");

    finished
        .recv_timeout(PATIENCE)
        .expect("the drop returns once the watcher has stopped");
    dropper.join().expect("the dropper finishes");
}

#[tokio::test]
async fn watching_a_root_anew_keeps_the_rescan_that_is_due() {
    let directory = tempfile::tempdir().expect("a directory");
    let root = fs_err::canonicalize(directory.path()).expect("it resolves");
    let (jobs, mut sent) = unbounded_channel();
    // Long enough that the change is heard, and the root watched anew, before it is due.
    let mut watcher = Watcher::start(jobs, Duration::from_secs(2));
    watcher.add(&root);
    fs_err::write(root.join("a.flac"), "new").expect("written");
    tokio::time::sleep(Duration::from_millis(500)).await;

    watcher.refresh(&root);

    let job = timeout(PATIENCE, sent.recv()).await.expect("it is due");
    assert!(matches!(job, Some(Job::Scan { .. })), "{job:?}");
}

#[tokio::test]
async fn watching_anew_watches_a_root_that_could_not_be_watched_before() {
    let directory = tempfile::tempdir().expect("a directory");
    let root = fs_err::canonicalize(directory.path())
        .expect("it resolves")
        .join("disk");
    let (jobs, mut sent) = unbounded_channel();
    let mut watcher = Watcher::start(jobs, QUIET_FOR_TESTS);
    watcher.add(&root);
    fs_err::create_dir(&root).expect("the disk is back");

    watcher.refresh(&root);
    fs_err::write(root.join("a.flac"), "new").expect("written");

    let job = timeout(PATIENCE, sent.recv()).await.expect("it is heard");
    assert!(matches!(job, Some(Job::Scan { .. })), "{job:?}");
}
