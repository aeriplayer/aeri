//! `Player::rescan`, which notices what changed while aeri was closed: in the library folders,
//! and in the files outside them that a playlist holds.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use aeri_core::{JobKind, Source, Track, Transport};
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_library::on_read_under;
    use aeri_player::{Player, Snapshot};
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(30);

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures")
            .join(name)
    }

    fn files(snapshot: &Snapshot) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = snapshot
            .tracks()
            .iter()
            .filter_map(|track| track.source.file().map(Path::to_owned))
            .collect();
        paths.sort();
        paths
    }

    fn sorted(paths: &[&PathBuf]) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = paths.iter().map(|path| (*path).clone()).collect();
        paths.sort();
        paths
    }

    /// A database with `music`, a library folder, and `downloads`, which is none.
    struct World {
        directory: TempDir,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            for folder in ["music", "downloads"] {
                fs_err::create_dir(directory.path().join(folder)).expect("the folder is made");
            }
            Self { directory }
        }

        /// The path of `below`, resolved as the library stores it.
        fn at(&self, below: &str) -> PathBuf {
            let root = fs_err::canonicalize(self.directory.path()).expect("it resolves");
            root.components()
                .chain(Path::new(below).components())
                .collect()
        }

        fn put(&self, below: &str, from: &str) -> PathBuf {
            let path = self.at(below);
            fs_err::create_dir_all(path.parent().expect("a parent")).expect("the folder is made");
            fs_err::copy(fixture(from), &path).expect("the fixture is copied");
            path
        }

        fn open(&self) -> Player {
            self.open_observed().0
        }

        /// As [`open`](Self::open), with the sink, which plays nothing until it is allowed to.
        fn open_observed(&self) -> (Player, FakeSinkObserver) {
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let observer = sink.observer();
            observer.hold();
            let player = Player::with_fake_sink(sink, 7, &self.directory.path().join("library.db"))
                .expect("the player opens");
            (player, observer)
        }

        /// Scans `music` and puts `outside` in a playlist, then closes aeri.
        async fn before(&self, outside: &[&PathBuf]) {
            let player = self.open();
            player.scan(self.at("music")).await.expect("it scans");
            let list = player
                .create_playlist("kept".to_owned())
                .await
                .expect("made");
            let outside = outside.iter().map(|path| (*path).clone()).collect();
            player.append(list, outside).await.expect("added");
        }
    }

    /// Waits until the snapshot satisfies `condition`.
    async fn until(player: &Player, what: &str, condition: impl FnMut(&Snapshot) -> bool + Send) {
        let mut library = player.library();
        let mut condition = condition;
        timeout(PATIENCE, library.wait_for(|snapshot| condition(snapshot)))
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for {what}: {:?}",
                    files(&player.library().borrow())
                )
            })
            .expect("the player is running");
    }

    fn titled(snapshot: &Snapshot, path: &Path) -> bool {
        snapshot
            .get(path)
            .is_some_and(|track| track.tags.title().is_some())
    }

    #[tokio::test]
    async fn what_changed_in_a_folder_while_aeri_was_closed_is_noticed() {
        let world = World::new();
        let changed = world.put("music/changed.flac", "no-tags.flac");
        let moved = world.put("music/moved.mp3", "id3v24-multi-artist.mp3");
        let deleted = world.put("music/deleted.mp3", "no-tags.mp3");
        world.before(&[]).await;
        world.put("music/changed.flac", "flac-picard-totals.flac");
        let to = world.at("music/elsewhere.mp3");
        fs_err::rename(&moved, &to).expect("moved");
        fs_err::remove_file(&deleted).expect("removed");
        let added = world.put("music/new/added.flac", "no-tags.flac");
        let player = world.open();
        let id = player.library().borrow().id(&moved);
        assert!(id.is_some());

        player.rescan().expect("it starts");

        let wanted = sorted(&[&added, &changed, &to]);
        until(&player, "the folder", |snapshot| {
            files(snapshot) == wanted && titled(snapshot, &changed)
        })
        .await;
        assert_eq!(player.library().borrow().id(&to), id);
    }

    #[tokio::test]
    async fn a_file_outside_every_folder_is_read_again_or_marked_missing() {
        let world = World::new();
        let changed = world.put("downloads/changed.flac", "no-tags.flac");
        let gone = world.put("downloads/gone.flac", "no-tags.flac");
        let back = world.put("downloads/back.flac", "no-tags.flac");
        fs_err::remove_file(&back).expect("removed");
        world.before(&[&changed, &gone, &back]).await;
        world.put("downloads/changed.flac", "flac-picard-totals.flac");
        fs_err::remove_file(&gone).expect("removed");
        world.put("downloads/back.flac", "no-tags.flac");
        let player = world.open();
        assert_eq!(
            files(&player.library().borrow()),
            sorted(&[&changed, &gone])
        );

        player.rescan().expect("it starts");

        let wanted = sorted(&[&back, &changed]);
        until(&player, "the outside files", |snapshot| {
            files(snapshot) == wanted && titled(snapshot, &changed)
        })
        .await;
    }

    #[tokio::test]
    async fn a_file_outside_every_folder_whose_folder_is_not_there_is_not_marked_missing() {
        let world = World::new();
        let unplugged = world.put("disk/a.flac", "no-tags.flac");
        let emptied = world.put("mount/b.flac", "no-tags.flac");
        let changed = world.put("downloads/c.flac", "no-tags.flac");
        world.before(&[&unplugged, &emptied, &changed]).await;
        fs_err::remove_dir_all(world.at("disk")).expect("removed");
        fs_err::remove_file(&emptied).expect("removed");
        world.put("downloads/c.flac", "flac-picard-totals.flac");
        let player = world.open();

        player.rescan().expect("it starts");

        // One batch holds all three, so what was read of the last says that all are stored.
        until(&player, "the changed file", |snapshot| {
            titled(snapshot, &changed)
        })
        .await;
        assert_eq!(
            files(&player.library().borrow()),
            sorted(&[&unplugged, &emptied, &changed])
        );
    }

    #[tokio::test]
    async fn opening_a_player_starts_no_rescan() {
        let world = World::new();
        let old = world.put("music/old.flac", "no-tags.flac");
        world.before(&[]).await;
        world.put("music/new.flac", "no-tags.flac");

        let player = world.open();

        // A scan of another folder, which the writer would do after any rescan already asked for.
        let other = world.put("other/a.flac", "no-tags.flac");
        player.scan(world.at("other")).await.expect("it scans");
        assert_eq!(files(&player.library().borrow()), sorted(&[&old, &other]));
    }

    /// Holds every read under `folder` until the sender is dropped, and says of each that it
    /// started.
    fn hold_reads(folder: &Path) -> (Receiver<PathBuf>, Sender<()>) {
        let (started, reads) = channel();
        let (release, released) = channel::<()>();
        let released = Mutex::new(released);
        on_read_under(folder, move |path| {
            // The test may have stopped listening.
            let _ = started.send(path.to_owned());
            let _gone = released.lock().expect("not poisoned").recv();
        });
        (reads, release)
    }

    #[tokio::test]
    async fn an_edit_is_stored_and_a_track_plays_while_the_rescans_run() {
        let world = World::new();
        let outside = world.put("downloads/a.flac", "no-tags.flac");
        world.before(&[&outside]).await;
        let sine = world.put("music/sine.flac", "no-tags.flac");
        world.put("downloads/a.flac", "flac-picard-totals.flac");
        let (folder_reads, folder) = hold_reads(&world.at("music"));
        let (outside_reads, downloads) = hold_reads(&world.at("downloads"));
        let (player, observer) = world.open_observed();

        player.rescan().expect("it starts");
        folder_reads.recv_timeout(PATIENCE).expect("the scan reads");

        // The list is the player's, which hears of the scan as its files are already being read.
        let mut listed = player.jobs();
        let jobs = timeout(PATIENCE, listed.wait_for(|jobs| !jobs.is_empty()))
            .await
            .expect("the scan is listed")
            .expect("the player is running")
            .clone();
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        assert!(matches!(jobs[0].kind, JobKind::Scan { .. }), "{jobs:?}");
        assert_eq!(jobs[0].stopper, None);
        let list = player
            .create_playlist("during".to_owned())
            .await
            .expect("made");
        // A track the player's test decoder opens.
        let playable = Arc::new(Track::new(Source::File("sine.flac".into())));
        let entries = timeout(PATIENCE, player.append_tracks(list, vec![playable]))
            .await
            .expect("the edit is stored")
            .expect("added");
        timeout(PATIENCE, player.play_entry(list, entries[0]))
            .await
            .expect("it does not wait")
            .expect("it plays");
        observer.allow(5_000);
        let mut playback = player.playback();
        timeout(
            PATIENCE,
            playback.wait_for(|state| {
                matches!(
                    state,
                    aeri_core::PlaybackState::Active {
                        transport: Transport::Playing,
                        ..
                    }
                )
            }),
        )
        .await
        .expect("it plays")
        .expect("running");
        drop(folder);
        outside_reads
            .recv_timeout(PATIENCE)
            .expect("the outside file is read");
        timeout(PATIENCE, player.create_playlist("later".to_owned()))
            .await
            .expect("the edit is stored")
            .expect("made");
        drop(downloads);
        until(&player, "the rescans", |snapshot| {
            snapshot.get(&sine).is_some()
        })
        .await;
    }

    /// The files read under the folder that the quitting test's rescan has not got to.
    static SECOND: AtomicUsize = AtomicUsize::new(0);

    #[tokio::test]
    async fn quitting_does_not_wait_for_the_rescans() {
        let world = World::new();
        world.put("music/a/one.flac", "no-tags.flac");
        world.put("music/b/two.flac", "no-tags.flac");
        let player = world.open();
        player.scan(world.at("music/a")).await.expect("it scans");
        player.scan(world.at("music/b")).await.expect("it scans");
        drop(player);
        // Both folders now hold a file to read.
        world.put("music/a/new.flac", "no-tags.flac");
        world.put("music/b/new.flac", "no-tags.flac");
        let (first_reads, first) = hold_reads(&world.at("music/a"));
        on_read_under(&world.at("music/b"), |_| {
            SECOND.fetch_add(1, Ordering::SeqCst);
        });
        let player = world.open();
        player.rescan().expect("it starts");
        first_reads.recv_timeout(PATIENCE).expect("the scan reads");

        let (quit, has_quit) = channel();
        let quitting = std::thread::Builder::new()
            .name("test-quit".into())
            .spawn(move || {
                drop(player);
                let _ = quit.send(());
            })
            .expect("the thread starts");
        // The file being read is finished, and nothing after it.
        std::thread::sleep(Duration::from_millis(500));
        drop(first);

        has_quit.recv_timeout(PATIENCE).expect("it quits");
        quitting.join().expect("it did not panic");
        assert_eq!(SECOND.load(Ordering::SeqCst), 0);
    }
}
