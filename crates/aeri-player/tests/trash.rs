//! A change set that moves files to the Trash: their tracks keep their places.
//!
//! A test's player has a folder beside its database for a Trash, never the tester's own.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use aeri_core::{FileChange, PlaybackState, Source};
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_player::{
        ApplyError, ApplyReport, ChangeSet, EntryId, FileStamp, Item, Player, PlayerError,
        PlayerState, PlaylistId, WriteError,
    };
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn entry_of(item: &Item) -> Option<EntryId> {
        item.entry().map(|position| position.entry)
    }

    struct World {
        directory: TempDir,
        player: Player,
        observer: FakeSinkObserver,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            fs_err::create_dir(directory.path().join("music")).expect("a directory");
            let (player, observer) = Self::open(&directory);
            Self {
                directory,
                player,
                observer,
            }
        }

        fn open(directory: &TempDir) -> (Player, FakeSinkObserver) {
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let observer = sink.observer();
            observer.hold();
            let player = Player::with_fake_sink(sink, 1, &directory.path().join("library.db"))
                .expect("the player opens");
            (player, observer)
        }

        fn reopened(self) -> Self {
            let Self {
                directory, player, ..
            } = self;
            drop(player);
            let (player, observer) = Self::open(&directory);
            Self {
                directory,
                player,
                observer,
            }
        }

        fn music(&self) -> PathBuf {
            fs_err::canonicalize(self.directory.path().join("music")).expect("it exists")
        }

        fn path(&self, file: &str) -> PathBuf {
            self.music().join(file)
        }

        /// The folder that is this player's Trash.
        fn trash(&self) -> PathBuf {
            self.directory.path().join("library.db.trash")
        }

        /// A file the fake decoder knows by its name.
        fn put(&self, file: &str) -> PathBuf {
            let to = self.path(file);
            let fixture = if to.extension().is_some_and(|ext| ext == "mp3") {
                "no-tags.mp3"
            } else {
                "no-tags.flac"
            };
            self.put_fixture(fixture, file)
        }

        fn put_fixture(&self, fixture: &str, file: &str) -> PathBuf {
            let to = self.path(file);
            fs_err::create_dir_all(to.parent().expect("a folder")).expect("a directory");
            fs_err::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../aeri-library/tests/fixtures")
                    .join(fixture),
                &to,
            )
            .expect("the fixture is copied");
            to
        }

        async fn scan(&self) {
            self.player.scan(self.music()).await.expect("scans");
        }

        fn state(&self) -> PlayerState {
            self.player.subscribe().borrow().clone()
        }

        async fn until(&self, what: &str, condition: impl FnMut(&PlayerState) -> bool) {
            let mut roster = self.player.subscribe();
            timeout(PATIENCE, roster.wait_for(condition))
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
                .expect("the player is running");
        }

        async fn playlist(&self, name: &str, paths: &[&Path]) -> (PlaylistId, Vec<EntryId>) {
            let list = self
                .player
                .create_playlist(name.to_owned())
                .await
                .expect("creates");
            let paths = paths.iter().map(|path| path.to_path_buf()).collect();
            let entries = self.player.append(list, paths).await.expect("appends");
            (list, entries)
        }

        fn entries(&self, playlist: PlaylistId) -> Vec<(EntryId, PathBuf)> {
            self.state()
                .playlists
                .iter()
                .find(|list| list.id() == playlist)
                .map_or_default(|list| {
                    list.entries()
                        .iter()
                        .map(|entry| match &entry.track.source {
                            Source::File(path) => (entry.id, path.clone()),
                            other => panic!("{other:?}"),
                        })
                        .collect()
                })
        }

        fn queued(&self) -> Vec<Option<EntryId>> {
            self.state()
                .queue
                .iter()
                .map(|place| entry_of(&place.item))
                .collect()
        }

        /// The paths of the tracks whose files the library has, in order.
        fn library(&self) -> Vec<PathBuf> {
            let mut paths: Vec<PathBuf> = self
                .player
                .library()
                .borrow()
                .tracks()
                .iter()
                .filter_map(|track| track.source.file().map(Path::to_owned))
                .collect();
            paths.sort();
            paths
        }

        async fn plan(&self, paths: &[&Path]) -> Arc<ChangeSet> {
            let snapshot = self.player.library().borrow().clone();
            let paths = paths.iter().map(|path| path.to_path_buf()).collect();
            Arc::new(
                self.player
                    .plan_trash(snapshot, paths)
                    .await
                    .expect("it is planned"),
            )
        }

        async fn apply(&self, changes: &Arc<ChangeSet>) -> ApplyReport {
            self.player
                .apply(Arc::clone(changes))
                .await
                .expect("it is applied")
        }

        async fn refusals(&self, changes: &Arc<ChangeSet>) -> Vec<Option<ApplyError>> {
            let report = self
                .player
                .check(Arc::clone(changes))
                .await
                .expect("it is checked");
            report
                .files
                .into_iter()
                .map(|file| file.result.err())
                .collect()
        }
    }

    fn exists(path: &Path) -> bool {
        fs_err::symlink_metadata(path).is_ok()
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs_err::read_dir(folder)
            .expect("it lists")
            .map(|entry| {
                let name = entry.expect("it lists").file_name();
                name.to_string_lossy().into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn assert_done(report: &ApplyReport, trashed: usize) {
        assert!(report.failed.is_none(), "{:?}", report.failed);
        assert_eq!(report.applied.len(), trashed);
        assert!(report.not_attempted.is_empty());
    }

    #[tokio::test]
    async fn a_path_the_library_does_not_have_is_not_planned() {
        let world = World::new();
        let never_scanned = world.put("a.flac");
        let snapshot = world.player.library().borrow().clone();

        let refused = world
            .player
            .plan_trash(snapshot, vec![never_scanned.clone()])
            .await;

        assert!(
            matches!(&refused, Err(PlayerError::Unplannable(error)) if *error.paths == [never_scanned]),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn trashed_files_go_and_their_tracks_keep_their_places_until_they_are_back() {
        let world = World::new();
        let sine = world.put("alpha/sine.flac");
        let other = world.put("alpha/sine.mp3");
        world.scan().await;
        let (list, ids) = world.playlist("mine", &[&sine, &other]).await;
        world
            .player
            .enqueue(list, vec![ids[1]], None)
            .await
            .expect("queued");
        let both = [(ids[0], sine.clone()), (ids[1], other.clone())];
        let changes = world.plan(&[&sine, &other, &sine]).await;

        assert!(world.refusals(&changes).await.iter().all(Option::is_none));
        assert!(exists(&sine) && exists(&other), "a check moves nothing");
        let report = world.apply(&changes).await;

        assert_done(&report, 2);
        assert!(!exists(&sine) && !exists(&other));
        assert_eq!(names(&world.trash()), ["sine.flac", "sine.mp3"]);
        assert_eq!(world.library(), Vec::<PathBuf>::new());
        assert_eq!(world.entries(list), both);
        assert_eq!(world.queued(), [Some(ids[1])]);

        let world = world.reopened();
        assert_eq!(world.library(), Vec::<PathBuf>::new());
        assert_eq!(world.entries(list), both);
        assert_eq!(world.queued(), [Some(ids[1])]);

        for (file, path) in [("sine.flac", &sine), ("sine.mp3", &other)] {
            fs_err::rename(world.trash().join(file), path).expect("put back");
        }
        world.scan().await;

        assert_eq!(world.library(), [sine.clone(), other.clone()]);
        assert_eq!(world.entries(list), both);
        assert_eq!(world.queued(), [Some(ids[1])]);
    }

    #[tokio::test]
    async fn a_kept_copy_takes_over_the_entries_at_once() {
        let world = World::new();
        let one = world.put("one/sine.flac");
        let two = world.put("two/sine.flac");
        world.scan().await;
        let (list, ids) = world.playlist("mine", &[&one]).await;
        world
            .player
            .enqueue(list, vec![ids[0]], None)
            .await
            .expect("queued");

        let report = world.apply(&world.plan(&[&one]).await).await;

        assert_done(&report, 1);
        assert_eq!(world.entries(list), [(ids[0], two.clone())]);
        assert_eq!(world.queued(), [Some(ids[0])]);
        assert_eq!(world.library(), std::slice::from_ref(&two));
        let world = world.reopened();
        assert_eq!(world.entries(list), [(ids[0], two.clone())]);

        // The copy put back is then a track of its own, and the entry stays where it went.
        fs_err::rename(world.trash().join("sine.flac"), &one).expect("put back");
        world.scan().await;
        assert_eq!(world.library(), [one, two.clone()]);
        assert_eq!(world.entries(list), [(ids[0], two)]);
    }

    #[tokio::test]
    async fn trashing_both_copies_leaves_both_missing() {
        let world = World::new();
        let one = world.put("one/sine.flac");
        let two = world.put("two/other.flac");
        // Something stays, so that the library folder is seen to be there.
        world.put("sine.mp3");
        world.scan().await;
        let (list, ids) = world.playlist("mine", &[&one, &two]).await;

        let report = world.apply(&world.plan(&[&one, &two]).await).await;

        assert_done(&report, 2);
        assert_eq!(world.entries(list), [(ids[0], one), (ids[1], two)]);
        assert_eq!(world.library(), [world.path("sine.mp3")]);
    }

    #[tokio::test]
    async fn a_read_only_file_is_refused_and_still_there() {
        let world = World::new();
        let locked = world.put("a.flac");
        world.scan().await;
        let changes = world.plan(&[&locked]).await;
        fs_err::set_permissions(&locked, std::fs::Permissions::from_mode(0o444)).expect("locked");

        let refused = world.refusals(&changes).await;
        let report = world.apply(&changes).await;

        assert!(
            matches!(refused.as_slice(), [Some(ApplyError::ReadOnlyFile { .. })]),
            "{refused:?}"
        );
        assert!(matches!(
            report.failed.map(|failed| failed.error),
            Some(ApplyError::ReadOnlyFile { .. })
        ));
        assert!(exists(&locked));
    }

    #[tokio::test]
    async fn a_symlink_is_refused_and_still_there() {
        let world = World::new();
        let target = world.directory.path().join("elsewhere.flac");
        fs_err::copy(world.put("spare.flac"), &target).expect("copied");
        let link = world.path("link.flac");
        symlink(&target, &link).expect("linked");
        let stamp = FileStamp::of(&fs_err::metadata(&link).expect("there")).expect("has a time");
        let changes = [FileChange::trashed(link.clone(), stamp)];
        let changes = Arc::new(ChangeSet::new(changes).expect("one change"));

        let refused = world.refusals(&changes).await;
        let report = world.apply(&changes).await;

        assert!(
            matches!(refused.as_slice(), [Some(ApplyError::Symlink { .. })]),
            "{refused:?}"
        );
        assert_eq!(report.applied.len(), 0);
        assert!(exists(&link) && exists(&target));
    }

    #[tokio::test]
    async fn a_file_changed_since_it_was_read_is_refused_and_still_there() {
        let world = World::new();
        let edited = world.put("a.flac");
        world.scan().await;
        let changes = world.plan(&[&edited]).await;
        let mut contents = fs_err::read(&edited).expect("it reads");
        contents.push(0);
        fs_err::write(&edited, contents).expect("it is written");

        let refused = world.refusals(&changes).await;
        let report = world.apply(&changes).await;

        assert!(
            matches!(
                refused.as_slice(),
                [Some(ApplyError::Write(WriteError::Changed { .. }))]
            ),
            "{refused:?}"
        );
        assert_eq!(report.applied.len(), 0);
        assert!(exists(&edited));
    }

    #[tokio::test]
    async fn a_write_that_fails_part_way_has_stored_what_went() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("b.mp3");
        // Other audio than `a`'s, which would otherwise take over its entries.
        let c = world.put_fixture("flac-picard-totals.flac", "c.flac");
        world.scan().await;
        let (list, ids) = world.playlist("mine", &[&a, &b, &c]).await;
        let changes = world.plan(&[&a, &b, &c]).await;
        // The test's Trash takes no second file of one name.
        fs_err::create_dir_all(world.trash()).expect("made");
        fs_err::write(world.trash().join("b.mp3"), "in the way").expect("written");

        let report = world.apply(&changes).await;

        assert_eq!(report.applied.len(), 1);
        assert!(
            matches!(
                &report.failed,
                Some(failed) if failed.path == b && matches!(failed.error, ApplyError::Trash { .. })
            ),
            "{:?}",
            report.failed
        );
        assert_eq!(report.not_attempted.as_ref(), std::slice::from_ref(&c));
        assert!(!exists(&a) && exists(&b) && exists(&c));
        assert_eq!(world.library(), [b.clone(), c.clone()]);
        let expected = [(ids[0], a), (ids[1], b.clone()), (ids[2], c.clone())];
        assert_eq!(world.entries(list), expected);
        let world = world.reopened();
        assert_eq!(world.entries(list), expected);
        assert_eq!(world.library(), [b, c]);
    }

    #[tokio::test]
    async fn the_track_playing_plays_on() {
        let world = World::new();
        let playing = world.put("sine.flac");
        world.scan().await;
        let (list, ids) = world.playlist("mine", &[&playing]).await;
        world.player.play_entry(list, ids[0]).await.expect("plays");

        let report = world.apply(&world.plan(&[&playing]).await).await;
        world.observer.allow(500);

        assert_done(&report, 1);
        assert!(matches!(
            &*world.player.playback().borrow(),
            PlaybackState::Active { track, .. } if track.source.file() == Some(&playing)
        ));
        world
            .until("the entry still playing", |state| {
                state.current.as_ref().and_then(entry_of) == Some(ids[0])
            })
            .await;
    }
}
