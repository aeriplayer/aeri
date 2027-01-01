use std::iter;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{ChangeSet, FileChange, FileStamp, Job, Stopper, Tags};
use rustix::process::{Pid, test_kill_process};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::*;
use crate::apply::convert::tests::converting;
use crate::testing::World;
use crate::{Library, LibraryError, LibraryEvent};

const PATIENCE: Duration = Duration::from_secs(20);

/// A script that writes a part of the copy and then waits in a program it starts, whose number
/// it notes in `started`, beside the original.
const HANGS: &str = "echo part > \"$2\"; sleep 60 & echo $! >> \"$(dirname \"$1\")/started\"; wait";

#[test]
fn half_the_cores_convert_and_at_least_one() {
    let at_once = [1, 2, 3, 4, 10].map(copies_at_once);

    assert_eq!(at_once, [1, 1, 1, 2, 5]);
}

fn limit() -> usize {
    copies_at_once(thread::available_parallelism().map_or(1, NonZeroUsize::get))
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let waiting = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(PATIENCE, waiting)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// A library that says what its jobs do, and the music it writes.
struct Listening {
    world: World,
    library: Library,
    events: mpsc::UnboundedReceiver<LibraryEvent>,
    /// The newest said of a job.
    job: Option<Job>,
}

impl Listening {
    fn new() -> Self {
        let world = World::new();
        let (sender, events) = mpsc::unbounded_channel();
        let library =
            Library::open(&world.directory.path().join("other.db"), sender).expect("it opens");
        Self {
            world,
            library,
            events,
            job: None,
        }
    }

    /// A conversion by `script` of each file named, into the folder `out` beside the music.
    fn conversion(&self, names: &[String], script: &str) -> Vec<FileChange> {
        names
            .iter()
            .map(|name| {
                let original = self.world.put("no-tags.flac", name);
                let to = self.out().join(name).with_extension("mp3");
                converting(&original, &to, script, Duration::ZERO)
            })
            .collect()
    }

    fn out(&self) -> PathBuf {
        self.world.music().join("out")
    }

    fn apply(&self, changes: Vec<FileChange>) -> JoinHandle<Result<ApplyReport, LibraryError>> {
        let changes = Arc::new(ChangeSet::new(changes).expect("one change per file"));
        let library = self.library.clone();
        tokio::spawn(async move { library.apply(changes).await })
    }

    /// The programs that [`HANGS`] has started.
    fn hanging(&self) -> Vec<Pid> {
        let started = self.world.music().join("started");
        let started = fs_err::read_to_string(started).unwrap_or_default();
        started
            .lines()
            .filter_map(|line| Pid::from_raw(line.parse().ok()?))
            .collect()
    }

    /// The job as it was last listed.
    fn job(&mut self) -> Option<&Job> {
        let events = &mut self.events;
        let newest = iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                LibraryEvent::JobRunning(job) => Some(job),
                _ => None,
            })
            .last();
        if newest.is_some() {
            self.job = newest;
        }
        self.job.as_ref()
    }

    fn stopper(&mut self) -> Stopper {
        self.job()
            .and_then(|job| job.stopper.clone())
            .expect("it can be stopped")
    }

    /// Waits until the programs that hung have ended and no temporary file is left.
    async fn ended(&self) {
        let programs = self.hanging();
        assert!(!programs.is_empty(), "nothing ran");
        until("the programs have ended", || {
            programs
                .iter()
                .all(|&program| test_kill_process(program).is_err())
        })
        .await;
        until("the copies' folder is gone", || !self.out().exists()).await;
    }
}

fn names(count: usize) -> Vec<String> {
    (0..count)
        .map(|number| format!("{number:03}.flac"))
        .collect()
}

#[tokio::test]
async fn no_more_programs_are_started_than_half_the_cores() {
    let mut listening = Listening::new();
    let changes = listening.conversion(&names(limit() + 2), HANGS);
    let converting = listening.apply(changes);
    until("as many run as may", || {
        listening.hanging().len() == limit()
    })
    .await;

    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(listening.hanging().len(), limit());
    listening.stopper().stop();
    let report = converting.await.expect("the task runs").expect("applied");
    assert_eq!(report.not_attempted.len(), limit() + 2);
    assert!(report.applied.is_empty() && report.unconverted.is_empty());
    listening.ended().await;
}

#[tokio::test]
async fn a_file_that_failed_counts_as_done_and_a_stopped_one_does_not() {
    let mut listening = Listening::new();
    let script = format!("case \"$1\" in *000.flac) exit 1;; esac; {HANGS}");
    let changes = listening.conversion(&names(2), &script);
    let converting = listening.apply(changes);
    until("one is done", || {
        listening.job().is_some_and(|job| job.done == 1)
    })
    .await;
    until("the other runs", || !listening.hanging().is_empty()).await;

    listening.stopper().stop();
    let report = timeout(PATIENCE, converting)
        .await
        .expect("it does not wait")
        .expect("the task runs")
        .expect("applied");

    assert_eq!(report.unconverted.len(), 1, "{report:?}");
    assert_eq!(report.not_attempted.len(), 1, "{report:?}");
    assert_eq!(listening.job().map(|job| job.done), Some(1));
    listening.ended().await;
}

#[tokio::test]
async fn a_conversion_nobody_awaits_ends_its_programs_and_removes_its_folder() {
    let listening = Listening::new();
    let converting = listening.apply(listening.conversion(&names(1), HANGS));
    until("it runs", || !listening.hanging().is_empty()).await;

    converting.abort();

    listening.ended().await;
}

/// A change of tags, which makes a set that is not a conversion, and so is written one file
/// after another.
fn retitled(world: &World) -> FileChange {
    let path = world.put("no-tags.flac", "tagged.flac");
    let stamp = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("a time");
    let after = iter::once(("TITLE".into(), Arc::<str>::from("New"))).collect();
    FileChange::tags(path, stamp, Tags::default(), after).expect("the tags differ")
}

#[tokio::test]
async fn a_conversion_among_other_changes_is_made_and_its_failure_stops_nothing() {
    let listening = Listening::new();
    let fixture = listening.world.put("no-tags.mp3", "stand-in.mp3");
    let script = format!(
        "case \"$1\" in *000.flac) exit 1;; esac; cp '{}' \"$2\"",
        fixture.display()
    );
    let mut changes = listening.conversion(&names(2), &script);
    changes.push(retitled(&listening.world));

    let report = listening
        .apply(changes)
        .await
        .expect("the task runs")
        .expect("applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(report.unconverted.len(), 1, "{report:?}");
    assert_eq!(report.applied.len(), 2, "{report:?}");
    assert!(listening.out().join("001.mp3").is_file());
}

#[tokio::test]
async fn a_conversion_among_other_changes_can_be_stopped() {
    let mut listening = Listening::new();
    let mut changes = listening.conversion(&names(1), HANGS);
    changes.push(retitled(&listening.world));
    let converting = listening.apply(changes);
    until("it runs", || !listening.hanging().is_empty()).await;

    listening.stopper().stop();
    let report = timeout(PATIENCE, converting)
        .await
        .expect("it does not wait")
        .expect("the task runs")
        .expect("applied");

    assert!(report.applied.is_empty(), "{report:?}");
    assert_eq!(report.not_attempted.len(), 2, "{report:?}");
    listening.ended().await;
}
