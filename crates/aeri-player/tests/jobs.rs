//! The jobs a player publishes. A test holds the database's write lock to keep the writer at
//! one point of a job for as long as it looks: released within SQLite's five-second wait. To
//! keep a check at one file, it names a pipe, which the check reads until its write end is
//! closed.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use aeri_core::{FieldName, FileChange, Tags};
    use aeri_engine::FakeSink;
    use aeri_library::read_track;
    use aeri_player::{ChangeSet, FileStamp, Job, JobKind, Player, PlayerError, ScanReport};
    use fs_err::os::unix::fs::OpenOptionsExt as _;
    use rusqlite::Connection;
    use rustix::fs::OFlags;
    use rustix::io::Errno;
    use tempfile::TempDir;
    use tokio::sync::oneshot;
    use tokio::task::{JoinError, JoinHandle};
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    /// A database and a music folder, both removed when it goes out of scope.
    struct World {
        directory: TempDir,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            fs_err::create_dir(directory.path().join("music")).expect("the folder is made");
            Self { directory }
        }

        fn music(&self) -> PathBuf {
            self.directory.path().join("music")
        }

        fn resolved_music(&self) -> PathBuf {
            fs_err::canonicalize(self.music()).expect("the folder resolves")
        }

        fn put(&self, name: &str) -> PathBuf {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac");
            let path = self.music().join(name);
            fs_err::copy(fixture, &path).expect("the fixture is copied");
            path
        }

        fn open(&self) -> Player {
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            Player::with_fake_sink(sink, 7, &self.directory.path().join("library.db"))
                .expect("the player opens")
        }

        fn database(&self) -> Connection {
            Connection::open(self.directory.path().join("library.db")).expect("it opens")
        }

        /// Keeps the writer from writing until the connection is dropped.
        fn lock(&self) -> Connection {
            let connection = self.database();
            connection
                .execute_batch("BEGIN IMMEDIATE")
                .expect("the database locks");
            connection
        }
    }

    fn scan(player: &Player, root: PathBuf) -> JoinHandle<Result<ScanReport, PlayerError>> {
        let player = player.clone();
        tokio::spawn(async move { player.scan(root).await })
    }

    /// The list of jobs once `condition` holds of it. A call that has answered may not have
    /// reached the list yet, so an empty list does not say its job has been and gone: wait for
    /// the job meant.
    async fn jobs_when(
        player: &Player,
        what: &str,
        condition: impl Fn(&[Job]) -> bool + Send + Sync,
    ) -> Vec<Job> {
        let mut jobs = player.jobs();
        let found = timeout(PATIENCE, jobs.wait_for(|jobs| condition(jobs)))
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
            .expect("the player is running");
        found.to_vec()
    }

    #[tokio::test]
    async fn a_scan_is_listed_with_its_resolved_folder_until_it_ends() {
        let world = World::new();
        world.put("a.flac");
        let player = world.open();
        assert!(player.jobs().borrow().is_empty());
        let lock = world.lock();

        // Spelled with a detour, to see that the folder listed is the resolved one.
        let running = scan(&player, world.music().join("../music"));
        let jobs = jobs_when(&player, "the scan", |jobs| !jobs.is_empty()).await;
        drop(lock);

        assert_eq!(jobs.len(), 1);
        assert_eq!(
            jobs[0].kind,
            JobKind::Scan {
                root: world.resolved_music()
            }
        );
        assert_eq!((jobs[0].done, jobs[0].total), (0, None));
        running.await.expect("joined").expect("it scans");
        jobs_when(&player, "the scan to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn the_files_done_reach_the_total_with_unchanged_and_unreadable_files_among_them() {
        let world = World::new();
        world.put("a.flac");
        world.put("b.flac");
        let gone = world.put("gone.flac");
        world.open().scan(world.music()).await.expect("it scans");
        // Changed while nothing watches. The vanished file gives the scan one write, after the
        // last file is done, so the lock holds it there.
        fs_err::remove_file(gone).expect("removed");
        fs_err::write(world.music().join("noise.flac"), b"not audio").expect("written");
        let player = world.open();
        let lock = world.lock();

        let running = scan(&player, world.music());
        let jobs = jobs_when(&player, "the last file", |jobs| {
            jobs.iter().any(|job| job.total == Some(job.done))
        })
        .await;
        drop(lock);

        assert_eq!((jobs[0].done, jobs[0].total), (3, Some(3)));
        let report = running.await.expect("joined").expect("it scans");
        assert_eq!(
            (report.unchanged, report.unreadable, report.missing),
            (2, 1, 1)
        );
        jobs_when(&player, "the scan to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_scan_that_fails_leaves_the_list() {
        let world = World::new();
        world.put("a.flac");
        let player = world.open();
        world
            .database()
            .execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON track \
                 BEGIN SELECT RAISE(ABORT, 'refused'); END",
            )
            .expect("the trigger is made");
        let lock = world.lock();

        let running = scan(&player, world.music());
        jobs_when(&player, "the scan", |jobs| !jobs.is_empty()).await;
        drop(lock);

        let outcome = running.await.expect("joined");
        assert!(
            matches!(outcome, Err(PlayerError::Library(_))),
            "{outcome:?}"
        );
        jobs_when(&player, "the scan to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_scan_whose_future_is_dropped_leaves_the_list() {
        let world = World::new();
        world.put("a.flac");
        let player = world.open();
        let lock = world.lock();

        let running = scan(&player, world.music());
        jobs_when(&player, "the scan", |jobs| !jobs.is_empty()).await;
        running.abort();
        assert!(running.await.expect_err("it was dropped").is_cancelled());
        drop(lock);

        jobs_when(&player, "the scan to leave", <[Job]>::is_empty).await;
    }

    /// More files than a scan can read while the writer is held at its first batch: each pool
    /// thread may hold one chunk of 256, the channel two and the writer one.
    fn more_files_than_a_held_scan_reads() -> usize {
        let threads = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        (threads + 4) * 256
    }

    #[tokio::test]
    async fn a_stopped_scan_reports_what_it_read_marks_nothing_missing_and_a_later_one_completes() {
        let world = World::new();
        let gone = world.put("gone.flac");
        world.open().scan(world.music()).await.expect("it scans");
        // Changed while nothing watches.
        fs_err::remove_file(gone).expect("removed");
        let first = world.put("0.flac");
        let total = more_files_than_a_held_scan_reads();
        for copy in 1..total {
            fs_err::hard_link(&first, world.music().join(format!("{copy}.flac"))).expect("linked");
        }
        let player = world.open();
        let lock = world.lock();

        let running = scan(&player, world.music());
        let jobs = jobs_when(&player, "the listing", |jobs| {
            jobs.iter().any(|job| job.total.is_some())
        })
        .await;
        jobs[0]
            .stopper
            .as_ref()
            .expect("a caller started it")
            .stop();
        drop(lock);

        let stopped = running.await.expect("joined").expect("it answers");
        let total = u64::try_from(total).expect("small");
        assert!(stopped.stopped, "{stopped:?}");
        assert!(stopped.added < total, "{stopped:?}");
        assert_eq!(stopped.missing, 0);
        let shown = player.library().borrow().tracks().len();
        assert_eq!(
            u64::try_from(shown).expect("small"),
            stopped.added + 1,
            "what was read, and the file whose absence went unnoticed"
        );

        let completed = player.scan(world.music()).await.expect("it scans");
        assert!(!completed.stopped);
        assert_eq!(
            (completed.added, completed.unchanged, completed.missing),
            (total - stopped.added, stopped.added, 1)
        );
    }

    #[tokio::test]
    async fn stopping_a_scan_that_has_ended_does_nothing() {
        let world = World::new();
        world.put("a.flac");
        let player = world.open();
        let lock = world.lock();
        let running = scan(&player, world.music());
        let jobs = jobs_when(&player, "the scan", |jobs| !jobs.is_empty()).await;
        drop(lock);
        running.await.expect("joined").expect("it scans");

        jobs[0]
            .stopper
            .as_ref()
            .expect("a caller started it")
            .stop();

        world.put("b.flac");
        let next = player.scan(world.music()).await.expect("it scans");
        assert!(!next.stopped);
    }

    #[tokio::test]
    async fn a_change_under_a_watched_folder_lists_a_scan_nobody_asked_for() {
        let world = World::new();
        let player = world.open();
        player.scan(world.music()).await.expect("it scans");

        // Locked first, so that the rescan's write holds it in the list.
        let lock = world.lock();
        world.put("a.flac");
        let jobs = jobs_when(&player, "a rescan", |jobs| {
            jobs.iter().any(|job| job.stopper.is_none())
        })
        .await;
        drop(lock);

        assert_eq!(
            jobs[0].kind,
            JobKind::Scan {
                root: world.resolved_music()
            }
        );
        assert_eq!(jobs[0].stopper, None);
        jobs_when(&player, "the rescan to leave", <[Job]>::is_empty).await;
    }

    fn stamp(path: &Path) -> FileStamp {
        FileStamp::of(&fs_err::metadata(path).expect("it is there")).expect("it has a time")
    }

    /// A change of the title of the file at `path`, which holds `before`.
    fn retitle(path: PathBuf, before: Tags) -> FileChange {
        let after: Tags = std::iter::once((FieldName::from("TITLE"), Arc::from("New"))).collect();
        let stamp = stamp(&path);
        FileChange::tags(path, stamp, before, after).expect("the tags differ")
    }

    fn retitled(path: PathBuf) -> FileChange {
        let before = read_track(&path).expect("it reads").track.tags;
        retitle(path, before)
    }

    fn set(changes: impl IntoIterator<Item = FileChange>) -> Arc<ChangeSet> {
        Arc::new(ChangeSet::new(changes).expect("one change per file"))
    }

    /// Two files around a pipe, which holds a check of them after the first.
    fn around_a_pipe(world: &World) -> (Arc<ChangeSet>, PathBuf) {
        let first = world.put("a.flac");
        let pipe = world.music().join("b.flac");
        let made = Command::new("mkfifo").arg(&pipe).status().expect("it runs");
        assert!(made.success());
        let last = world.put("c.flac");
        let changes = set([
            retitled(first),
            retitle(pipe.clone(), Tags::default()),
            retitled(last),
        ]);
        (changes, pipe)
    }

    /// The write end of a pipe a check is reading. Until it is released, or dropped, the check
    /// is at that file.
    struct Held {
        writer: Option<fs_err::File>,
        pipe: PathBuf,
    }

    /// Waits for the check to open `pipe`. A job's count of files done does not say that the
    /// next one is open: a check that is stopped or dropped before that never opens it.
    async fn hold(pipe: &Path) -> Held {
        let (opened, writer) = oneshot::channel();
        let path = pipe.to_owned();
        // Opening for writing blocks until there is a reader. It has a thread of its own, which
        // the end of a failed test does not wait for.
        std::thread::Builder::new()
            .name("test-pipe-writer".to_owned())
            .spawn(move || {
                let file = fs_err::OpenOptions::new().write(true).open(path);
                drop(opened.send(file));
            })
            .expect("the thread starts");
        let writer = timeout(PATIENCE, writer)
            .await
            .expect("timed out waiting for the check to open the pipe")
            .expect("the pipe's thread answers")
            .expect("the pipe opens");
        Held {
            writer: Some(writer),
            pipe: pipe.to_owned(),
        }
    }

    impl Held {
        /// Lets the check find the pipe empty, and returns once it has stopped reading it.
        fn release(self) {
            drop(self);
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            drop(self.writer.take());
            // macOS can lose the end of file: a reader that is on its way to sleep as the last
            // writer closes sleeps for good. Closing a later writer wakes it. Opening without
            // blocking is refused once nothing reads the pipe.
            let deadline = Instant::now() + PATIENCE;
            loop {
                std::thread::sleep(Duration::from_millis(1));
                // The standard library's own open: an error of `fs_err` hides the system's number.
                let again = fs_err::OpenOptions::new()
                    .write(true)
                    .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
                    .options()
                    .open(&self.pipe);
                match again {
                    Err(error) if error.raw_os_error() == Some(Errno::NXIO.raw_os_error()) => {
                        return;
                    }
                    Ok(writer) if Instant::now() < deadline => drop(writer),
                    // A second panic would abort the run and lose the first one's message.
                    _ if std::thread::panicking() => return,
                    outcome => {
                        panic!(
                            "timed out waiting for the check to leave {}: {outcome:?}",
                            self.pipe.display()
                        )
                    }
                }
            }
        }
    }

    /// What a check's task ends with.
    async fn answer<T>(running: JoinHandle<T>) -> Result<T, JoinError> {
        timeout(PATIENCE, running)
            .await
            .expect("timed out waiting for the check to answer")
    }

    fn progress(job: &Job) -> (u64, Option<u64>) {
        (job.done, job.total)
    }

    fn is_check_of(job: &Job, changes: &Arc<ChangeSet>) -> bool {
        matches!(&job.kind, JobKind::Check { changes: listed } if Arc::ptr_eq(listed, changes))
    }

    fn is_write_of(job: &Job, changes: &Arc<ChangeSet>) -> bool {
        matches!(&job.kind, JobKind::Write { changes: listed } if Arc::ptr_eq(listed, changes))
    }

    #[tokio::test]
    async fn a_check_is_listed_with_the_files_done_until_it_ends_though_a_file_fails() {
        let world = World::new();
        let (changes, pipe) = around_a_pipe(&world);
        let player = world.open();

        let running = tokio::spawn({
            let (player, changes) = (player.clone(), Arc::clone(&changes));
            async move { player.check(changes).await }
        });
        let held = hold(&pipe).await;
        let jobs = jobs_when(&player, "the first file", |jobs| {
            jobs.iter().any(|job| job.done == 1)
        })
        .await;
        held.release();

        assert_eq!(jobs.len(), 1);
        assert!(is_check_of(&jobs[0], &changes), "{jobs:?}");
        assert_eq!(progress(&jobs[0]), (1, Some(3)));
        let report = answer(running)
            .await
            .expect("joined")
            .expect("it is checked");
        assert!(!report.passed(), "a pipe is no music file");
        jobs_when(&player, "the check to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_check_whose_future_is_dropped_leaves_the_list() {
        let world = World::new();
        let (changes, pipe) = around_a_pipe(&world);
        let player = world.open();

        let running = tokio::spawn({
            let player = player.clone();
            async move { player.check(changes).await }
        });
        let held = hold(&pipe).await;
        jobs_when(&player, "the first file", |jobs| {
            jobs.iter().any(|job| job.done == 1)
        })
        .await;
        running.abort();
        assert!(
            answer(running)
                .await
                .expect_err("it was dropped")
                .is_cancelled()
        );
        held.release();

        jobs_when(&player, "the check to leave", <[Job]>::is_empty).await;
    }

    /// Writes `changes` while the database is locked, which holds the write once its files are
    /// written and before it answers, and returns the list as it stands then.
    async fn written_behind_a_lock(
        world: &World,
        player: &Player,
        changes: &Arc<ChangeSet>,
        written: u64,
    ) -> Vec<Job> {
        let lock = world.lock();
        let running = tokio::spawn({
            let (player, changes) = (player.clone(), Arc::clone(changes));
            async move { player.apply(changes).await }
        });
        let jobs = jobs_when(player, "the files to be written", |jobs| {
            jobs.iter()
                .any(|job| is_write_of(job, changes) && job.done == written)
        })
        .await;
        drop(lock);
        running.await.expect("joined").expect("it reports");
        jobs
    }

    #[tokio::test]
    async fn a_write_is_listed_with_the_files_written_until_it_ends() {
        let world = World::new();
        let changes = set([world.put("a.flac"), world.put("b.flac")].map(retitled));
        let player = world.open();
        player.scan(world.music()).await.expect("it scans");

        let jobs = written_behind_a_lock(&world, &player, &changes, 2).await;

        assert_eq!(jobs.len(), 1);
        assert!(is_write_of(&jobs[0], &changes), "{jobs:?}");
        assert_eq!(progress(&jobs[0]), (2, Some(2)));
        jobs_when(&player, "the write to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_write_that_stops_at_a_file_leaves_the_list() {
        let world = World::new();
        let files = [world.put("a.flac"), world.put("b.flac")];
        let changes = set(files.clone().map(retitled));
        let player = world.open();
        player.scan(world.music()).await.expect("it scans");
        let mut permissions = fs_err::metadata(&files[1])
            .expect("it is there")
            .permissions();
        permissions.set_readonly(true);
        fs_err::set_permissions(&files[1], permissions).expect("the mode is set");

        let jobs = written_behind_a_lock(&world, &player, &changes, 1).await;

        assert_eq!(progress(&jobs[0]), (1, Some(2)));
        jobs_when(&player, "the write to leave", <[Job]>::is_empty).await;
    }

    fn ask_to_stop(job: &Job) {
        job.stopper.as_ref().expect("a caller started it").stop();
    }

    #[tokio::test]
    async fn a_stopped_check_answers_for_the_files_it_looked_at_and_has_not_passed() {
        let world = World::new();
        let (changes, pipe) = around_a_pipe(&world);
        let player = world.open();

        let running = tokio::spawn({
            let (player, changes) = (player.clone(), Arc::clone(&changes));
            async move { player.check(changes).await }
        });
        let held = hold(&pipe).await;
        let jobs = jobs_when(&player, "the first file", |jobs| {
            jobs.iter().any(|job| job.done == 1)
        })
        .await;
        ask_to_stop(&jobs[0]);
        held.release();

        let report = answer(running).await.expect("joined").expect("it answers");
        assert_eq!(report.files.len(), 2, "{report:?}");
        assert_eq!(
            *report.not_attempted,
            [changes.files()[2].path().to_owned()]
        );
        assert!(!report.passed());
    }

    #[tokio::test]
    async fn a_stopped_write_names_the_files_written_and_those_not_attempted_in_order() {
        // Far more than can be written between the first one and the request to stop.
        const FILES: usize = 300;
        let world = World::new();
        let paths: Vec<PathBuf> = (0..FILES)
            .map(|file| world.put(&format!("{file:03}.flac")))
            .collect();
        let untouched = fs_err::read(&paths[0]).expect("it reads");
        let player = world.open();
        player.scan(world.music()).await.expect("it scans");
        let changes = set(paths.iter().cloned().map(retitled));

        let running = tokio::spawn({
            let (player, changes) = (player.clone(), Arc::clone(&changes));
            async move { player.apply(changes).await }
        });
        let jobs = jobs_when(&player, "the first file", |jobs| {
            jobs.iter()
                .any(|job| is_write_of(job, &changes) && job.done >= 1)
        })
        .await;
        ask_to_stop(&jobs[0]);

        let report = running.await.expect("joined").expect("it answers");
        assert!(report.failed.is_none(), "{report:?}");
        assert!(!report.applied.is_empty() && !report.not_attempted.is_empty());
        let named: Vec<&Path> = report
            .applied
            .iter()
            .map(|file| file.path.as_path())
            .chain(report.not_attempted.iter().map(PathBuf::as_path))
            .collect();
        let asked: Vec<&Path> = changes.files().iter().map(FileChange::path).collect();
        assert_eq!(named, asked);
        for file in &report.not_attempted {
            assert_eq!(fs_err::read(file).expect("it reads"), untouched);
        }
        let written = report.applied.len();
        let snapshot = player.library().borrow().clone();
        let titles: Vec<&str> = snapshot
            .tracks()
            .iter()
            .flat_map(|track| track.tags.get("TITLE"))
            .map(AsRef::as_ref)
            .collect();
        assert_eq!(titles, vec!["New"; written]);
    }
}
