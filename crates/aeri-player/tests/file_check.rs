//! What the health report finds on disk.

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use aeri_core::{FieldName, FileChange, Tags};
    use aeri_library::{on_read_under, read_track};
    use aeri_player::{
        ChangeSet, FileProblem, FileStamp, Finding, FindingKind, HealthReport, Job, JobKind,
        Player, PlayerError, WriteError,
    };
    use tempfile::TempDir;
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;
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
            fs_err::canonicalize(self.directory.path())
                .expect("the folder resolves")
                .join("music")
        }

        /// A readable track at `name` under the music folder.
        fn put(&self, name: &str) -> PathBuf {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac");
            let path = self.music().join(name);
            fs_err::create_dir_all(path.parent().expect("a folder")).expect("folders are made");
            fs_err::copy(fixture, &path).expect("the fixture is copied");
            path
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.music().join(name);
            fs_err::write(&path, bytes).expect("written");
            path
        }

        fn open(&self) -> Player {
            let sink =
                aeri_player::FakeSink::new(std::num::NonZeroUsize::new(4_096).expect("non-zero"));
            Player::with_fake_sink(sink, 1, &self.directory.path().join("library.db"))
                .expect("the player opens")
        }

        async fn scanned(&self) -> Player {
            let player = self.open();
            player.scan(self.music()).await.expect("it scans");
            player
        }
    }

    fn set_mode(path: &Path, mode: u32) {
        fs_err::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("it is set");
    }

    fn finding(problem: FileProblem, path: PathBuf) -> Finding {
        Finding {
            kind: FindingKind::File(problem),
            paths: Box::from([path]),
        }
    }

    async fn checked(player: &Player) -> HealthReport {
        player.check_files().await.expect("it checks")
    }

    #[tokio::test]
    async fn what_cannot_be_read_and_what_a_crash_left_are_each_a_finding() {
        let world = World::new();
        world.put("good.flac");
        world.put("._good.flac");
        world.put(".hidden/.good.flac.Ab12Cd.aeri-tmp");
        let locked = world.put("locked.flac");
        let sealed = world.music().join("sealed");
        world.put("sealed/in.flac");
        let player = world.scanned().await;
        // After the scan, so that neither has a row.
        let noise = world.write("noise.mp3", b"not audio");
        let cut = world.write("cut.flac", b"fLaC\0\0\0\x22");
        let leftover = world.write(".good.flac.Ab12Cd.aeri-tmp", b"half a copy");
        set_mode(&locked, 0o000);
        set_mode(&sealed, 0o000);

        let report = checked(&player).await;
        set_mode(&sealed, 0o755);

        let denied: Box<str> = std::io::Error::from(rustix::io::Errno::ACCESS)
            .to_string()
            .into();
        assert_eq!(
            *report.findings,
            [
                finding(FileProblem::Leftover, leftover),
                finding(
                    FileProblem::Damaged {
                        reason: "the file ends inside its headers"
                    },
                    cut
                ),
                finding(
                    FileProblem::CannotReadFile {
                        reason: denied.clone()
                    },
                    locked
                ),
                finding(FileProblem::NotAudio, noise),
                finding(FileProblem::CannotReadFolder { reason: denied }, sealed),
            ]
        );
        assert!(!report.stopped);
    }

    #[tokio::test]
    async fn a_file_that_a_write_would_refuse_is_reported_with_why_and_one_it_accepts_is_not() {
        let world = World::new();
        world.put("good.flac");
        // An `ID3v1` tag whose title holds a line break is taken for audio that starts with TAG.
        let refused = world.put("refused.flac");
        let mut bytes = fs_err::read(&refused).expect("it reads");
        bytes.extend(b"TAG\n");
        bytes.resize(bytes.len() + 124, 0);
        fs_err::write(&refused, bytes).expect("written");
        let player = world.scanned().await;

        let report = checked(&player).await;

        let [found] = &*report.findings else {
            panic!("one finding: {:?}", report.findings);
        };
        assert_eq!(*found.paths, [refused]);
        assert!(
            matches!(&found.kind, FindingKind::File(FileProblem::Refused(error)) if matches!(
                &**error,
                WriteError::NotStrict { reason, .. } if reason.contains("start with TAG")
            )),
            "{:?}",
            found.kind
        );
    }

    #[tokio::test]
    async fn a_library_folder_that_is_gone_is_one_finding() {
        let world = World::new();
        world.put("a.flac");
        world.put("b.flac");
        let player = world.scanned().await;
        let music = world.music();
        fs_err::remove_dir_all(&music).expect("removed");

        let report = checked(&player).await;

        assert_eq!(*report.findings, [finding(FileProblem::FolderGone, music)]);
    }

    #[tokio::test]
    async fn a_library_folder_left_empty_with_tracks_known_under_it_is_one_finding() {
        let world = World::new();
        let track = world.put("album/a.flac");
        let player = world.scanned().await;
        let music = world.music();
        fs_err::remove_file(track).expect("removed");
        fs_err::remove_dir(music.join("album")).expect("removed");
        // Marks every track under it missing, with a file left that shows the folder is there.
        fs_err::write(music.join("notes.txt"), "not audio").expect("written");
        player.scan(music.clone()).await.expect("it scans");
        fs_err::remove_file(music.join("notes.txt")).expect("removed");

        let report = checked(&player).await;

        assert_eq!(*report.findings, [finding(FileProblem::FolderGone, music)]);
    }

    #[tokio::test]
    async fn an_empty_library_folder_with_no_known_track_is_no_finding() {
        let world = World::new();
        let player = world.scanned().await;

        let report = checked(&player).await;

        assert_eq!(*report.findings, []);
    }

    #[tokio::test]
    async fn a_file_with_a_row_is_checked_whatever_its_name() {
        let world = World::new();
        let hidden = world.put(".kept/song.txt");
        let player = world.open();
        player.scan(world.music()).await.expect("it scans");
        let list = player
            .create_playlist("list".to_owned())
            .await
            .expect("it is made");
        player
            .append(list, vec![hidden.clone()])
            .await
            .expect("it is added");
        fs_err::write(&hidden, b"not audio").expect("written");

        let report = checked(&player).await;

        assert_eq!(*report.findings, [finding(FileProblem::NotAudio, hidden)]);
    }

    /// The files a check has come to under a folder, in order, and a way to keep it at one.
    struct Watched {
        read: Arc<Mutex<Vec<PathBuf>>>,
        reached: oneshot::Receiver<()>,
        release: mpsc::Sender<()>,
    }

    impl Watched {
        /// Keeps the check at the file `held` until [`release`](Self::release), or until this
        /// is dropped.
        fn at(world: &World, held: PathBuf) -> Self {
            let read = Arc::new(Mutex::new(Vec::new()));
            let (at, reached) = oneshot::channel();
            let (release, released) = mpsc::channel();
            let gate = Mutex::new(Some((at, released)));
            let seen = Arc::clone(&read);
            on_read_under(&world.music(), move |path| {
                if std::thread::current().name() != Some("aeri-library-health") {
                    return;
                }
                seen.lock().expect("not poisoned").push(path.to_owned());
                if path == held
                    && let Some((at, released)) = gate.lock().expect("not poisoned").take()
                {
                    at.send(()).ok();
                    // An error says that the test has ended.
                    released.recv().ok();
                }
            });
            Self {
                read,
                reached,
                release,
            }
        }

        async fn reached(&mut self) {
            timeout(PATIENCE, &mut self.reached)
                .await
                .expect("timed out waiting for the check to get to the file")
                .expect("the check gets to the file");
        }

        fn release(&self) {
            self.release.send(()).expect("the check waits");
        }

        fn read(&self) -> Vec<PathBuf> {
            self.read.lock().expect("not poisoned").clone()
        }
    }

    fn checking(player: &Player) -> JoinHandle<Result<HealthReport, PlayerError>> {
        let player = player.clone();
        tokio::spawn(async move { player.check_files().await })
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

    fn is_check(job: &Job) -> bool {
        job.kind == JobKind::FileCheck
    }

    /// Three files that are not audio.
    fn three_bad_files(world: &World) -> [PathBuf; 3] {
        ["a.flac", "b.flac", "c.flac"].map(|name| world.write(name, b"not audio"))
    }

    #[tokio::test]
    async fn a_check_is_listed_with_the_files_done_of_the_total_until_it_ends() {
        let world = World::new();
        let [_, second, _] = three_bad_files(&world);
        let player = world.scanned().await;
        let mut watched = Watched::at(&world, second);

        let running = checking(&player);
        watched.reached().await;
        let jobs = jobs_when(&player, "one file done", |jobs| {
            jobs.iter().any(|job| is_check(job) && job.done == 1)
        })
        .await;
        watched.release();

        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].kind, JobKind::FileCheck);
        assert_eq!(jobs[0].total, Some(3));
        let report = running.await.expect("joined").expect("it checks");
        assert_eq!(report.findings.len(), 3);
        jobs_when(&player, "the check to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_stopped_check_answers_with_what_it_found_and_says_that_it_was_stopped() {
        let world = World::new();
        let [first, second, _] = three_bad_files(&world);
        let player = world.scanned().await;
        let mut watched = Watched::at(&world, second.clone());

        let running = checking(&player);
        watched.reached().await;
        let jobs = jobs_when(&player, "the check", |jobs| jobs.iter().any(is_check)).await;
        jobs.iter()
            .find(|job| is_check(job))
            .expect("listed")
            .stopper
            .as_ref()
            .expect("a caller started it")
            .stop();
        watched.release();

        let report = running.await.expect("joined").expect("it answers");
        assert!(report.stopped);
        assert_eq!(
            *report.findings,
            [
                finding(FileProblem::NotAudio, first.clone()),
                finding(FileProblem::NotAudio, second.clone()),
            ]
        );
        assert_eq!(watched.read(), [first, second]);
        jobs_when(&player, "the check to leave", <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_check_can_be_stopped_while_it_waits_for_a_scan_to_end() {
        let world = World::new();
        world.write("a.flac", b"not audio");
        let player = world.open();
        // Keeps the database's writer in the scan, so that it cannot answer the check.
        let lock = rusqlite::Connection::open(world.directory.path().join("library.db"))
            .expect("it opens");
        lock.execute_batch("BEGIN IMMEDIATE")
            .expect("the database locks");
        let scanning = tokio::spawn({
            let (player, music) = (player.clone(), world.music());
            async move { player.scan(music).await }
        });
        jobs_when(&player, "the scan", |jobs| !jobs.is_empty()).await;

        let running = checking(&player);
        let jobs = jobs_when(&player, "the check", |jobs| jobs.len() == 2).await;
        jobs[1]
            .stopper
            .as_ref()
            .expect("a caller started it")
            .stop();
        let report = timeout(PATIENCE, running)
            .await
            .expect("it does not wait for the scan")
            .expect("joined")
            .expect("it answers");

        assert!(report.stopped);
        assert_eq!(*report.findings, []);
        drop(lock);
        scanning.await.expect("joined").expect("it scans");
    }

    #[tokio::test]
    async fn a_file_in_two_library_folders_is_one_finding_and_one_gone_since_the_listing_none() {
        let world = World::new();
        let [first, second, third] = ["inner/a.flac", "inner/b.flac", "inner/c.flac"].map(|name| {
            let path = world.put(name);
            fs_err::write(&path, b"not audio").expect("written");
            path
        });
        let player = world.scanned().await;
        player
            .scan(world.music().join("inner"))
            .await
            .expect("it scans");
        let gone = second.clone();
        on_read_under(&world.music(), move |_| {
            if std::thread::current().name() == Some("aeri-library-health") {
                // Already gone on the later calls.
                fs_err::remove_file(&gone).ok();
            }
        });

        let report = checked(&player).await;

        assert_eq!(
            *report.findings,
            [
                finding(FileProblem::NotAudio, first),
                finding(FileProblem::NotAudio, third),
            ]
        );
    }

    #[tokio::test]
    async fn a_check_whose_future_is_dropped_ends_and_leaves_the_list() {
        let world = World::new();
        let [first, _, _] = three_bad_files(&world);
        let player = world.scanned().await;
        let mut watched = Watched::at(&world, first.clone());

        let running = checking(&player);
        watched.reached().await;
        jobs_when(&player, "the check", |jobs| jobs.iter().any(is_check)).await;
        running.abort();
        assert!(running.await.expect_err("it was dropped").is_cancelled());
        watched.release();

        jobs_when(&player, "the check to leave", <[Job]>::is_empty).await;
        assert_eq!(watched.read(), [first]);
    }

    #[tokio::test]
    async fn a_panic_on_one_file_is_its_finding_and_the_rest_are_checked() {
        let world = World::new();
        let [first, second, third] = three_bad_files(&world);
        let player = world.scanned().await;
        let faulty = second.clone();
        on_read_under(&world.music(), move |path| {
            assert!(
                std::thread::current().name() != Some("aeri-library-health") || path != faulty,
                "the parser fault a test asked for"
            );
        });

        let report = checked(&player).await;

        assert_eq!(
            *report.findings,
            [
                finding(FileProblem::NotAudio, first),
                finding(
                    FileProblem::Panicked {
                        reason: "the parser fault a test asked for".into()
                    },
                    second
                ),
                finding(FileProblem::NotAudio, third),
            ]
        );
    }

    #[tokio::test]
    async fn a_check_that_is_running_does_not_hold_up_a_write() {
        let world = World::new();
        let held = world.put("a.flac");
        let written = world.put("b.flac");
        let player = world.scanned().await;
        let mut watched = Watched::at(&world, held);
        let running = checking(&player);
        watched.reached().await;

        let before = read_track(&written).expect("it reads").track.tags;
        let after: Tags = std::iter::once((FieldName::from("TITLE"), Arc::from("New"))).collect();
        let stamp = FileStamp::of(&fs_err::metadata(&written).expect("it is there"))
            .expect("it has a time");
        let change = FileChange::tags(written, stamp, before, after).expect("the tags differ");
        let changes = Arc::new(ChangeSet::new([change]).expect("one change"));
        let report = timeout(PATIENCE, player.apply(changes))
            .await
            .expect("the write does not wait for the check")
            .expect("it writes");

        assert_eq!(report.applied.len(), 1);
        assert!(!running.is_finished());
        watched.release();
        running.await.expect("joined").expect("it checks");
    }
}
