//! What the player stores while a scan is held part-way.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    use aeri_core::{FieldName, FileChange, Source, Tags, Track};
    use aeri_engine::FakeSink;
    use aeri_library::{on_read_under, read_track};
    use aeri_player::{ChangeSet, FileStamp, Player, PlayerError, ScanReport};
    use rusqlite::Connection;
    use tempfile::TempDir;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(30);

    struct World {
        directory: TempDir,
        player: Player,
    }

    impl World {
        /// A player over a new database, with `names` in its music folder.
        fn new(names: &[&str]) -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            fs_err::create_dir(directory.path().join("music")).expect("the folder is made");
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/id3v24-multi-artist.mp3");
            for name in names {
                fs_err::copy(&fixture, directory.path().join("music").join(name))
                    .expect("the fixture is copied");
            }
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let player = Player::with_fake_sink(sink, 7, &directory.path().join("library.db"))
                .expect("the player opens");
            Self { directory, player }
        }

        fn music(&self) -> PathBuf {
            fs_err::canonicalize(self.directory.path().join("music")).expect("the folder resolves")
        }

        /// What `query` counts in the database, once it is `wanted`.
        fn counts(&self, query: &str, wanted: i64) {
            let database =
                Connection::open(self.directory.path().join("library.db")).expect("it opens");
            let deadline = Instant::now() + PATIENCE;
            loop {
                let found: i64 = database
                    .query_row(query, [], |row| row.get(0))
                    .expect("it counts");
                if found == wanted {
                    return;
                }
                assert!(Instant::now() < deadline, "{query} gives {found}");
                std::thread::yield_now();
            }
        }

        /// A scan held at the second file it reads, the first read and not yet handed over.
        async fn held_scan(&self) -> Held {
            let (first, at_first) = channel();
            let (release, released) = channel::<()>();
            let released: Mutex<Receiver<()>> = Mutex::new(released);
            let reads = AtomicUsize::new(0);
            let read = Mutex::new(PathBuf::new());
            on_read_under(&self.music(), move |path| {
                match reads.fetch_add(1, Ordering::SeqCst) {
                    0 => path.clone_into(&mut read.lock().expect("not poisoned")),
                    1 => {
                        let read = read.lock().expect("not poisoned").clone();
                        first.send(read).expect("the test listens");
                        // Until the test drops its end.
                        let _gone = released.lock().expect("not poisoned").recv();
                    }
                    _ => {}
                }
            });
            let player = self.player.clone();
            let music = self.music();
            let scan = tokio::spawn(async move { player.scan(music).await });
            // The runtime has one thread: without this, the scan is not sent while the test waits.
            tokio::task::yield_now().await;
            Held {
                first: at_first.recv_timeout(PATIENCE).expect("the scan reads"),
                scan,
                release,
            }
        }
    }

    struct Held {
        /// The file that was read before the scan stopped where it is.
        first: PathBuf,
        scan: JoinHandle<Result<ScanReport, PlayerError>>,
        release: Sender<()>,
    }

    impl Held {
        async fn finish(self) -> ScanReport {
            drop(self.release);
            timeout(PATIENCE, self.scan)
                .await
                .expect("the scan ends")
                .expect("joined")
                .expect("it scans")
        }
    }

    fn title_of(tracks: &[Arc<Track>], path: &Path) -> Option<String> {
        tracks
            .iter()
            .find(|track| track.source == Source::File(path.to_owned()))
            .expect("the track is there")
            .tags
            .title()
            .map(str::to_owned)
    }

    #[tokio::test]
    async fn playlists_and_the_queue_are_stored_before_the_scan_ends() {
        let world = World::new(&["a.mp3", "b.mp3"]);
        let held = world.held_scan().await;
        let list = world
            .player
            .create_playlist("during".to_owned())
            .await
            .expect("the player runs");
        let unscanned = Arc::new(Track::new(Source::File(held.first.clone())));

        let entries = world
            .player
            .append_tracks(list, vec![Arc::clone(&unscanned)])
            .await
            .expect("the playlist exists");
        world
            .player
            .enqueue(list, entries, None)
            .await
            .expect("the entry is there");

        world.counts("SELECT count(*) FROM playlist_entry", 1);
        world.counts("SELECT count(*) FROM queue", 1);
        assert!(!held.scan.is_finished());

        let first = held.first.clone();
        let report = held.finish().await;

        assert_eq!((report.added, report.unchanged), (2, 0));
        let mut state = world.player.subscribe();
        timeout(
            PATIENCE,
            state.wait_for(|state| {
                state.playlists.iter().any(|playlist| {
                    playlist
                        .entries()
                        .iter()
                        .any(|entry| entry.track.tags.title().is_some())
                })
            }),
        )
        .await
        .expect("the entry gets the tags of its file")
        .expect("the player runs");
        assert!(title_of(world.player.library().borrow().tracks(), &first).is_some());
    }

    #[tokio::test]
    async fn a_tag_write_reports_before_the_scan_ends_and_its_tags_stay() {
        let world = World::new(&["a.mp3", "b.mp3", "c.mp3"]);
        let held = world.held_scan().await;
        let path = held.first.clone();
        let before = read_track(&path).expect("it reads").track.tags;
        let after: Tags = std::iter::once((FieldName::from("TITLE"), Arc::from("New"))).collect();
        let stamp = FileStamp::of(&fs_err::metadata(&path).expect("it is there")).expect("timed");
        let change = FileChange::tags(path.clone(), stamp, before, after).expect("they differ");
        let changes = Arc::new(ChangeSet::new([change]).expect("one change"));

        let written = timeout(PATIENCE, world.player.apply(changes))
            .await
            .expect("it reports while the scan is held")
            .expect("the player runs");
        assert_eq!(written.applied.len(), 1, "{written:?}");
        assert!(!held.scan.is_finished());
        let report = held.finish().await;

        assert_eq!(report.added, 3);
        assert_eq!(
            title_of(world.player.library().borrow().tracks(), &path).as_deref(),
            Some("New")
        );
    }

    #[tokio::test]
    async fn files_are_added_to_a_playlist_before_the_scan_ends() {
        let world = World::new(&["a.mp3", "b.mp3"]);
        let held = world.held_scan().await;
        let list = world
            .player
            .create_playlist("during".to_owned())
            .await
            .expect("the player runs");
        let outside = world.directory.path().join("c.mp3");
        fs_err::copy(&held.first, &outside).expect("copied");

        let entries = timeout(
            PATIENCE,
            world.player.append(list, vec![held.first.clone(), outside]),
        )
        .await
        .expect("it answers while the scan is held")
        .expect("the playlist exists");

        assert_eq!(entries.len(), 2);
        assert!(!held.scan.is_finished());
        world.counts("SELECT count(*) FROM playlist_entry", 2);
        let report = held.finish().await;
        assert_eq!((report.added, report.unchanged), (1, 1));
    }
}
