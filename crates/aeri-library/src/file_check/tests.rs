use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::Duration;

use aeri_core::Stopper;
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::testing::{fixture, on_read_under, panic_on_read};
use crate::{FileFinding, FileProblem, FileReport, Library, LibraryEvent, WriteError};

const PATIENCE: Duration = Duration::from_secs(10);

/// A library over a temporary directory, with the events it sends.
struct World {
    directory: TempDir,
    library: Library,
    events: mpsc::UnboundedReceiver<LibraryEvent>,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        fs_err::create_dir(directory.path().join("music")).expect("the folder is made");
        let (sender, events) = mpsc::unbounded_channel::<LibraryEvent>();
        let library =
            Library::open(&directory.path().join("library.db"), sender).expect("it opens");
        Self {
            directory,
            library,
            events,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        fs_err::canonicalize(self.directory.path())
            .expect("it resolves")
            .join(name)
    }

    /// A readable track at `name`.
    fn put(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        fs_err::create_dir_all(path.parent().expect("a folder")).expect("folders are made");
        fs_err::copy(fixture("no-tags.flac"), &path).expect("the fixture is copied");
        path
    }

    fn write(&self, name: &str) -> PathBuf {
        let path = self.put(name);
        fs_err::write(&path, b"not audio").expect("written");
        path
    }

    async fn scan(&self, name: &str) {
        self.library.scan(self.path(name)).await.expect("it scans");
    }

    async fn check(&self) -> FileReport {
        self.library.check_files().await.expect("it checks")
    }

    /// The stopper of the check of the files that is listed.
    async fn stopper(&mut self) -> Stopper {
        loop {
            let event = timeout(PATIENCE, self.events.recv())
                .await
                .expect("timed out waiting for the check to be listed")
                .expect("the library runs");
            if let LibraryEvent::JobRunning(job) = event
                && job.kind == aeri_core::JobKind::FileCheck
            {
                return job.stopper.expect("a caller started it");
            }
        }
    }
}

fn finding(problem: FileProblem, path: PathBuf) -> FileFinding {
    FileFinding { path, problem }
}

fn set_mode(path: &Path, mode: u32) {
    fs_err::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("it is set");
}

fn denied() -> Box<str> {
    std::io::Error::from(rustix::io::Errno::ACCESS)
        .to_string()
        .into()
}

#[tokio::test]
async fn only_what_is_wrong_is_reported() {
    let world = World::new();
    world.put("music/good.flac");
    world.write("music/._good.flac");
    world.write("music/cover.jpg");
    world.write("music/notes.aeri-tmp");
    // A hidden folder is passed over, even one with a leftover's name.
    world.write("music/.folder.aeri-tmp/.a.flac.Ab12Cd.aeri-tmp");
    world.scan("music").await;
    let leftover = world.write("music/.good.flac.Ab12Cd.aeri-tmp");
    let noise = world.write("music/noise.flac");
    let locked = world.put("music/locked.flac");
    let sealed = world.path("music/sealed");
    world.put("music/sealed/in.flac");
    set_mode(&locked, 0o000);
    set_mode(&sealed, 0o000);

    let report = world.check().await;
    set_mode(&sealed, 0o755);

    assert_eq!(
        *report.findings,
        [
            finding(FileProblem::Leftover, leftover),
            finding(FileProblem::CannotReadFile { reason: denied() }, locked),
            finding(FileProblem::NotAudio, noise),
            finding(FileProblem::CannotReadFolder { reason: denied() }, sealed),
        ]
    );
    assert!(!report.stopped);
}

#[tokio::test]
async fn a_file_a_write_would_refuse_is_reported_with_why() {
    let world = World::new();
    let good = world.put("music/good.mp3");
    fs_err::copy(fixture("no-tags.mp3"), &good).expect("the fixture is copied");
    // A second tag behind the first: a write would leave it in the file.
    let twice = world.put("music/twice.mp3");
    let tag = b"ID3\x04\0\0\0\0\0\0";
    let audio = fs_err::read(fixture("no-tags.mp3")).expect("it reads");
    fs_err::write(&twice, [&tag[..], tag, &audio].concat()).expect("written");
    world.scan("music").await;

    let report = world.check().await;

    let [finding] = &*report.findings else {
        panic!("one finding: {:?}", report.findings);
    };
    assert_eq!(finding.path, twice);
    // The finding has the path beside it, so its words leave it out.
    assert_eq!(
        finding.problem.to_string(),
        "cannot save tags to the file: its tags are damaged (it has more than one ID3v2 tag); \
         repair them with another tool"
    );
    assert!(
        matches!(&finding.problem, FileProblem::Refused(error) if matches!(
            &**error,
            WriteError::NotStrict { reason, .. } if reason.contains("more than one ID3v2 tag")
        )),
        "{:?}",
        finding.problem
    );
}

#[tokio::test]
async fn a_file_whose_tags_cannot_be_written_at_all_is_left_to_the_tags_finding() {
    let world = World::new();
    // Refused for its second tag, but for a date no file may be given first.
    let path = world.put("music/dated.mp3");
    let mut frame = b"TDRC\0\0\0\x05\0\0\x03soon".to_vec();
    let mut tag = b"ID3\x04\0\0\0\0\0".to_vec();
    tag.push(u8::try_from(frame.len()).expect("short"));
    tag.append(&mut frame);
    let audio = fs_err::read(fixture("no-tags.mp3")).expect("it reads");
    fs_err::write(&path, [&tag[..], &tag, &audio].concat()).expect("written");
    world.scan("music").await;

    let report = world.check().await;

    assert_eq!(*report.findings, []);
}

/// Runs `act` on the file at `name` once the check has read it, before a write of its tags is
/// checked.
async fn changed_between_the_read_and_the_check(act: fn(&Path)) -> (FileReport, PathBuf) {
    let world = World::new();
    let path = world.put("music/a.flac");
    world.scan("music").await;
    let target = path.clone();
    let done = Mutex::new(false);
    // Called again for each parse of the check, which is after the first.
    on_read_under(&world.path("music"), move || {
        if !std::mem::replace(&mut *done.lock().expect("not poisoned"), true) {
            act(&target);
        }
    });
    let report = world.check().await;
    (report, path)
}

#[tokio::test]
async fn a_file_removed_between_its_read_and_its_check_is_no_finding() {
    let (report, _) = changed_between_the_read_and_the_check(|path| {
        fs_err::remove_file(path).expect("removed");
    })
    .await;

    assert_eq!(*report.findings, []);
}

#[tokio::test]
async fn a_file_that_cannot_be_opened_for_its_check_cannot_be_read() {
    let (report, path) = changed_between_the_read_and_the_check(|path| set_mode(path, 0o000)).await;

    assert_eq!(
        *report.findings,
        [finding(
            FileProblem::CannotReadFile { reason: denied() },
            path
        )]
    );
}

#[tokio::test]
async fn a_panic_in_the_check_of_a_write_is_the_files_finding() {
    let world = World::new();
    let path = world.put("music/a.flac");
    world.scan("music").await;
    panic_on_read(&path, 1);

    let report = world.check().await;

    let panicked = FileProblem::Panicked {
        reason: "the parser fault a test asked for".into(),
    };
    assert_eq!(*report.findings, [finding(panicked, path)]);
}

#[tokio::test]
async fn a_root_that_is_a_file_is_gone_and_one_behind_a_sealed_folder_cannot_be_read() {
    let world = World::new();
    fs_err::create_dir_all(world.path("outer/inner")).expect("folders are made");
    fs_err::create_dir(world.path("replaced")).expect("the folder is made");
    world.scan("outer/inner").await;
    world.scan("replaced").await;
    fs_err::remove_dir(world.path("replaced")).expect("removed");
    fs_err::write(world.path("replaced"), b"").expect("written");
    set_mode(&world.path("outer"), 0o000);

    let report = world.check().await;
    set_mode(&world.path("outer"), 0o755);

    assert_eq!(
        *report.findings,
        [
            finding(
                FileProblem::CannotReadFolder { reason: denied() },
                world.path("outer/inner")
            ),
            finding(FileProblem::FolderGone, world.path("replaced")),
        ]
    );
}

#[tokio::test]
async fn a_panic_on_one_file_leaves_the_rest_to_be_checked() {
    let world = World::new();
    world.scan("music").await;
    let first = world.write("music/a.flac");
    let second = world.write("music/b.flac");
    panic_on_read(&first, 0);

    let report = world.check().await;

    assert_eq!(
        *report.findings,
        [
            finding(
                FileProblem::Panicked {
                    reason: "the parser fault a test asked for".into()
                },
                first
            ),
            finding(FileProblem::NotAudio, second),
        ]
    );
}

#[tokio::test]
async fn a_file_removed_since_the_listing_is_no_finding() {
    let world = World::new();
    world.scan("music").await;
    let first = world.write("music/a.flac");
    let second = world.write("music/b.flac");
    on_read_under(&world.path("music"), move || {
        // Already gone on a later call.
        fs_err::remove_file(&second).ok();
    });

    let report = world.check().await;

    assert_eq!(*report.findings, [finding(FileProblem::NotAudio, first)]);
}

/// Keeps a check at its first file under `music` until the sender is used or dropped.
fn hold(world: &World) -> (oneshot::Receiver<()>, std_mpsc::Sender<()>) {
    let (at, reached) = oneshot::channel();
    let (release, released) = std_mpsc::channel();
    let gate = Arc::new(Mutex::new(Some((at, released))));
    on_read_under(&world.path("music"), move || {
        let first = gate.lock().expect("not poisoned").take();
        if let Some((at, released)) = first {
            at.send(()).ok();
            released.recv().ok();
        }
    });
    (reached, release)
}

#[tokio::test]
async fn a_stopped_check_ends_between_two_files_and_says_so() {
    let mut world = World::new();
    world.scan("music").await;
    let first = world.write("music/a.flac");
    world.write("music/b.flac");
    let (reached, release) = hold(&world);
    let library = world.library.clone();
    let running = tokio::spawn(async move { library.check_files().await });
    timeout(PATIENCE, reached)
        .await
        .expect("in time")
        .expect("the check gets there");

    world.stopper().await.stop();
    release.send(()).expect("the check waits");
    let report = running.await.expect("joined").expect("it answers");

    assert!(report.stopped);
    assert_eq!(*report.findings, [finding(FileProblem::NotAudio, first)]);
}

#[tokio::test]
async fn a_check_beside_a_busy_thread_pool_reports_no_folder_as_unreadable() {
    let world = World::new();
    world.scan("music").await;
    // Every thread of the pool a scan reads on, held until the sender is dropped.
    let (release, released) = std_mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    for _ in 0..rayon::current_num_threads() {
        let released = Arc::clone(&released);
        rayon::spawn(move || {
            released.lock().expect("not poisoned").recv().ok();
        });
    }

    let report = world.check().await;
    drop(release);

    assert_eq!(*report.findings, []);
}
