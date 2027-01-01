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

    use aeri_core::{Change, FileChange, FolderNote, PlaybackState, Source};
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

        assert_done(&report, 1);
        assert!(!exists(&sine) && !exists(&other));
        assert_eq!(names(&world.trash()), ["alpha"]);
        assert_eq!(world.library(), Vec::<PathBuf>::new());
        assert_eq!(world.entries(list), both);
        assert_eq!(world.queued(), [Some(ids[1])]);

        let world = world.reopened();
        assert_eq!(world.library(), Vec::<PathBuf>::new());
        assert_eq!(world.entries(list), both);
        assert_eq!(world.queued(), [Some(ids[1])]);

        fs_err::rename(world.trash().join("alpha"), world.path("alpha")).expect("put back");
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
        fs_err::rename(world.trash().join("one"), world.path("one")).expect("put back");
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

    /// The items of a change set, each as its path under `music`, a folder ending in `/`.
    fn items(world: &World, changes: &ChangeSet) -> Vec<String> {
        changes
            .files()
            .iter()
            .map(|file| {
                let path = file
                    .path()
                    .strip_prefix(world.music())
                    .unwrap_or_else(|_| file.path());
                match file.change() {
                    Change::TrashFolder { .. } => format!("{}/", path.display()),
                    _ => path.display().to_string(),
                }
            })
            .collect()
    }

    /// The folders a change set says keep other files, under `music`.
    fn keeping(world: &World, changes: &ChangeSet) -> Vec<PathBuf> {
        changes
            .folders()
            .iter()
            .map(|note| match note {
                FolderNote::OthersStay(folder) => folder
                    .strip_prefix(world.music())
                    .unwrap_or(folder)
                    .to_owned(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn write(world: &World, file: &str) -> PathBuf {
        let to = world.path(file);
        fs_err::create_dir_all(to.parent().expect("a folder")).expect("a directory");
        fs_err::write(&to, file).expect("it is written");
        to
    }

    #[tokio::test]
    async fn a_whole_album_goes_as_one_and_comes_back_as_one() {
        let world = World::new();
        let one = world.put("artist/album/cd1/one.flac");
        let two = world.put("artist/album/cd2/two.mp3");
        write(&world, "artist/album/cover.jpg");
        write(&world, "artist/album/.hidden");
        write(&world, "artist/album/.DS_Store");
        write(&world, "artist/album/scans/booklet.pdf");
        // Audio that was not chosen keeps the artist.
        // Other audio than `one`'s, which would otherwise take over its entries.
        world.put_fixture("flac-picard-totals.flac", "artist/other/three.flac");
        world.scan().await;
        let (list, ids) = world.playlist("mine", &[&one, &two]).await;

        let changes = world.plan(&[&one, &two]).await;

        assert_eq!(items(&world, &changes), ["artist/album/"]);
        assert_eq!(keeping(&world, &changes), [PathBuf::from("artist")]);
        let shown = changes.to_string();
        let album = world.path("artist/album");
        assert!(
            shown.starts_with(&format!(
                "{album:?}\n  → Trash, with everything in it:\n    \".hidden\"\n    \"cd1/one.flac\"\n    \
                 \"cd2/two.mp3\"\n    \"cover.jpg\"\n    \"scans/booklet.pdf\"\n"
            )),
            "{shown}"
        );
        assert!(world.refusals(&changes).await.iter().all(Option::is_none));
        assert!(exists(&one), "a check moves nothing");

        assert_done(&world.apply(&changes).await, 1);

        assert!(!exists(&album));
        assert_eq!(
            names(&world.trash().join("album")),
            [".DS_Store", ".hidden", "cd1", "cd2", "cover.jpg", "scans"]
        );
        assert_eq!(world.library(), [world.path("artist/other/three.flac")]);
        assert_eq!(
            world.entries(list),
            [(ids[0], one.clone()), (ids[1], two.clone())]
        );

        fs_err::rename(world.trash().join("album"), &album).expect("put back");
        world.scan().await;

        assert_eq!(world.library().len(), 3);
        assert_eq!(world.entries(list), [(ids[0], one), (ids[1], two)]);
    }

    #[tokio::test]
    async fn leaving_out_a_refused_folder_keeps_the_rest_of_the_plan() {
        let world = World::new();
        let one = world.put("album/one.flac");
        let loose = world.put_fixture("flac-picard-totals.flac", "loose.flac");
        world.scan().await;
        let changes = world.plan(&[&one, &loose]).await;

        let rest = world
            .player
            .leave_out(changes, vec![world.path("album")])
            .await
            .expect("it is planned");

        assert_eq!(items(&world, &rest), ["loose.flac"]);
    }

    #[tokio::test]
    async fn an_artist_whose_albums_are_all_chosen_goes_as_one() {
        let world = World::new();
        let one = world.put("artist/first/one.flac");
        let two = world.put("artist/second/two.mp3");
        write(&world, "artist/artist.jpg");
        world.scan().await;

        let changes = world.plan(&[&one, &two]).await;

        assert_eq!(items(&world, &changes), ["artist/"]);
        assert!(changes.folders().is_empty(), "{:?}", changes.folders());
    }

    #[tokio::test]
    async fn audio_the_library_does_not_have_keeps_its_folder() {
        let world = World::new();
        let chosen = world.put("album/one.flac");
        write(&world, "album/cover.jpg");
        world.scan().await;
        world.put("album/extras/late.flac");

        let changes = world.plan(&[&chosen]).await;

        assert_eq!(items(&world, &changes), ["album/one.flac"]);
        assert_eq!(keeping(&world, &changes), [PathBuf::from("album")]);
    }

    #[tokio::test]
    async fn a_library_folder_never_goes_and_says_that_other_files_stay() {
        let world = World::new();
        let first = world.put("first/one.flac");
        write(&world, "first/cover.jpg");
        let second = world.put("second/one.mp3");
        write(&world, "second/cover.jpg");
        for folder in ["first", "second"] {
            world.player.scan(world.path(folder)).await.expect("scans");
        }

        let changes = world.plan(&[&first, &second]).await;

        assert_eq!(
            items(&world, &changes),
            ["first/one.flac", "second/one.mp3"]
        );
        assert_eq!(
            keeping(&world, &changes),
            [PathBuf::from("first"), "second".into()]
        );
    }

    #[tokio::test]
    async fn a_folder_outside_every_library_folder_does_not_go() {
        let world = World::new();
        let outside = world.directory.path().join("downloads");
        fs_err::create_dir(&outside).expect("made");
        let outside = fs_err::canonicalize(outside).expect("it exists");
        let file = outside.join("one.flac");
        fs_err::copy(world.put("spare.flac"), &file).expect("copied");
        fs_err::write(outside.join("taxes.pdf"), "mine").expect("written");
        world.playlist("mine", &[&file]).await;

        let changes = world.plan(&[&file]).await;

        assert_eq!(items(&world, &changes), [file.display().to_string()]);
        assert_eq!(keeping(&world, &changes), [outside]);
    }

    #[tokio::test]
    async fn a_folder_left_with_nothing_but_the_finders_file_has_no_note() {
        let world = World::new();
        // Outside every library folder, so its files go alone.
        let outside = world.directory.path().join("downloads");
        fs_err::create_dir(&outside).expect("made");
        let outside = fs_err::canonicalize(outside).expect("it exists");
        let file = outside.join("one.flac");
        fs_err::copy(world.put("spare.flac"), &file).expect("copied");
        fs_err::write(outside.join(".DS_Store"), "the finder's").expect("written");
        world.playlist("mine", &[&file]).await;

        let changes = world.plan(&[&file]).await;

        assert_eq!(items(&world, &changes), [file.display().to_string()]);
        assert_eq!(keeping(&world, &changes), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn a_track_not_named_as_audio_keeps_its_folder_until_it_is_chosen() {
        let world = World::new();
        let chosen = world.put("album/one.flac");
        let odd = world.put_fixture("flac-picard-totals.flac", "album/odd.bin");
        world.scan().await;
        world.playlist("mine", &[&odd]).await;

        let changes = world.plan(&[&chosen]).await;
        let both = world.plan(&[&chosen, &odd]).await;

        assert_eq!(items(&world, &changes), ["album/one.flac"]);
        assert_eq!(items(&world, &both), ["album/"]);
    }

    #[tokio::test]
    async fn a_folder_does_not_go_whole_when_a_chosen_file_is_no_longer_in_it() {
        let world = World::new();
        let one = world.put("album/one.flac");
        let gone = world.put_fixture("flac-picard-totals.flac", "album/two.flac");
        world.scan().await;
        let snapshot = world.player.library().borrow().clone();
        fs_err::remove_file(&gone).expect("removed");

        let changes = world
            .player
            .plan_trash(snapshot, vec![one, gone])
            .await
            .expect("it is planned");

        // The write then says that the file is not there, and does not leave it out unseen.
        assert_eq!(
            items(&world, &changes),
            ["album/one.flac", "album/two.flac"]
        );
    }

    #[tokio::test]
    async fn a_folder_reached_through_a_link_does_not_go() {
        let world = World::new();
        let track = world.put("artist/album/one.flac");
        world.scan().await;
        // The artist is moved out of the library folder after the scan, and linked from there.
        let elsewhere = world.directory.path().join("elsewhere");
        fs_err::rename(world.path("artist"), &elsewhere).expect("moved");
        symlink(&elsewhere, world.path("artist")).expect("linked");

        let changes = world.plan(&[&track]).await;

        assert_eq!(items(&world, &changes), ["artist/album/one.flac"]);
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_listed_whole_does_not_go() {
        let world = World::new();
        let chosen = world.put("album/one.flac");
        write(&world, "album/locked/scan.jpg");
        world.scan().await;
        let locked = world.path("album/locked");
        fs_err::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("locked");

        let changes = world.plan(&[&chosen]).await;
        fs_err::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlocked");

        assert_eq!(items(&world, &changes), ["album/one.flac"]);
        assert_eq!(keeping(&world, &changes), [PathBuf::from("album")]);
        assert_eq!(changes.staying().len(), 1);
        assert_eq!(changes.staying()[0].path, locked);
    }

    /// Something done to a folder, given one of its files.
    type Meddling<'a> = &'a dyn Fn(&Path);

    #[tokio::test]
    async fn a_folder_that_is_not_as_previewed_is_refused_whole() {
        let lock = |path: &Path| {
            fs_err::set_permissions(path, std::fs::Permissions::from_mode(0o444)).expect("locked");
        };
        let add = |path: &Path| {
            fs_err::write(path.with_file_name("new.txt"), "new").expect("written");
        };
        let remove = |path: &Path| fs_err::remove_file(path).expect("removed");
        let edit = |path: &Path| fs_err::write(path, "another length").expect("written");
        let link = |path: &Path| {
            symlink(path, path.with_file_name("link")).expect("linked");
        };
        let meddlings: [(&str, Meddling); 5] = [
            ("read-only", &lock),
            ("added", &add),
            ("removed", &remove),
            ("edited", &edit),
            ("linked", &link),
        ];
        for (what, meddle) in meddlings {
            let world = World::new();
            let track = world.put("album/one.flac");
            let cover = write(&world, "album/cover.jpg");
            world.scan().await;
            let changes = world.plan(&[&track]).await;
            meddle(&cover);

            let refused = world.refusals(&changes).await;
            let report = world.apply(&changes).await;

            assert!(
                matches!(refused.as_slice(), [Some(_)]),
                "{what}: {refused:?}"
            );
            assert!(report.failed.is_some(), "{what}");
            assert!(exists(&track), "{what}");
            assert!(!exists(&world.trash()), "{what}");
        }
    }
}
