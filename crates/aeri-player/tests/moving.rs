//! A change set that moves files: each track keeps its place.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use aeri_core::{FileChange, PlaybackState, Source};
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_player::{
        ApplyError, ApplyReport, ChangeSet, EntryId, FileAction, FileStamp, Item, Player,
        PlayerState, PlaylistId, Query, StayReason, StayingFile,
    };
    use aeri_script::Format;
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    /// The entry `item` is, unless it is a track on its own.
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

        /// A file the fake decoder knows by its name, with contents of its own length.
        fn put(&self, file: &str) -> PathBuf {
            let to = self.path(file);
            let fixture = if to.extension().is_some_and(|ext| ext == "mp3") {
                "no-tags.mp3"
            } else {
                "no-tags.flac"
            };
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

        async fn autoplaylist(&self, name: &str, query: &str) -> PlaylistId {
            let query = Query::parse(query, &self.player.fallbacks()).expect("parses");
            self.player
                .create_autoplaylist(name.to_owned(), query)
                .await
                .expect("creates")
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

        /// The paths the library has, in order.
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

        async fn apply(&self, changes: ChangeSet) -> ApplyReport {
            self.player
                .apply(Arc::new(changes))
                .await
                .expect("it is applied")
        }

        async fn refusals(&self, changes: ChangeSet) -> Vec<Option<ApplyError>> {
            let report = self
                .player
                .check(Arc::new(changes))
                .await
                .expect("it is checked");
            report
                .files
                .into_iter()
                .map(|file| file.result.err())
                .collect()
        }
    }

    fn moved(from: &Path, to: &Path) -> FileChange {
        let stamp =
            FileStamp::of(&fs_err::metadata(from).expect("it is there")).expect("it has a time");
        FileChange::moved(from.to_owned(), stamp, to.to_owned()).expect("another path")
    }

    fn moves<const N: usize>(pairs: [(&Path, &Path); N]) -> ChangeSet {
        ChangeSet::new(pairs.map(|(from, to)| moved(from, to))).expect("one change per file")
    }

    fn exists(path: &Path) -> bool {
        fs_err::symlink_metadata(path).is_ok()
    }

    fn assert_done(report: &ApplyReport, moved: usize) {
        assert!(report.failed.is_none(), "{:?}", report.failed);
        assert_eq!(report.applied.len(), moved);
        assert!(report.not_attempted.is_empty());
    }

    #[tokio::test]
    async fn a_moved_file_keeps_its_entries_everywhere_and_after_a_restart() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old, &old]).await;
        let auto = world.autoplaylist("auto", "sine").await;
        let in_auto = world.entries(auto)[0].0;
        world
            .player
            .enqueue(list, vec![ids[1]], None)
            .await
            .expect("queued");
        world.player.play_entry(list, ids[0]).await.expect("plays");
        let new = world.path("beta/deeper/sine.flac");

        let report = world.apply(moves([(&old, &new)])).await;

        assert_done(&report, 1);
        assert!(exists(&new) && !exists(&old));
        let moved = vec![(ids[0], new.clone()), (ids[1], new.clone())];
        assert_eq!(world.entries(list), moved);
        assert_eq!(
            world
                .state()
                .queue
                .first()
                .and_then(|place| entry_of(&place.item)),
            Some(ids[1])
        );
        assert_eq!(
            world.state().current.as_ref().and_then(entry_of),
            Some(ids[0])
        );
        assert_eq!(world.library(), std::slice::from_ref(&new));
        world
            .until("the autoplaylist", |state| {
                state.playlists[1].entries()[0].track.source == Source::File(new.clone())
            })
            .await;
        assert_eq!(world.entries(auto), [(in_auto, new.clone())]);

        let world = world.reopened();
        world
            .until("the autoplaylist", |state| {
                state.playlists.len() == 2 && state.playlists[1].len() == 1
            })
            .await;
        assert_eq!(world.entries(list), moved);
        assert_eq!(world.entries(auto), [(in_auto, new)]);
        assert_eq!(
            world
                .state()
                .queue
                .first()
                .and_then(|place| entry_of(&place.item)),
            Some(ids[1])
        );
        assert_eq!(
            world
                .state()
                .resume
                .and_then(|resume| entry_of(&resume.item)),
            Some(ids[0])
        );
    }

    #[tokio::test]
    async fn a_playing_track_plays_on_and_the_next_one_plays_from_its_new_path() {
        let world = World::new();
        let first = world.put("alpha/sine.flac");
        let second = world.put("alpha/sine.mp3");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&first, &second]).await;
        world.player.play_entry(list, ids[0]).await.expect("plays");
        let new_first = world.path("beta/sine.flac");
        let new_second = world.path("beta/sine.mp3");

        let report = world
            .apply(moves([(&first, &new_first), (&second, &new_second)]))
            .await;
        // Past the end of the one-second first track, and held within the second.
        world.observer.allow(44_100 + 500);

        assert_done(&report, 2);
        let mut playback = world.player.playback();
        // What `wait_for` returns holds the channel's lock, which the engine needs to go on.
        let heard = timeout(
            PATIENCE,
            playback.wait_for(|state| match state {
                PlaybackState::Active { track, .. } => track.source.file() == Some(&new_second),
                _ => false,
            }),
        )
        .await
        .map(|state| state.map(drop));
        assert!(
            matches!(heard, Ok(Ok(()))),
            "the second track did not start"
        );
        // The engine says what it plays before the player has heard of it.
        world
            .until("the second entry", |state| {
                state.current.as_ref().and_then(entry_of) == Some(ids[1])
            })
            .await;
    }

    #[tokio::test]
    async fn an_existing_destination_is_refused_and_unchanged() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        let taken = world.put("alpha/sine.mp3");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let before = fs_err::read(&taken).expect("it reads");

        let refused = world.refusals(moves([(&old, &taken)])).await;
        let report = world.apply(moves([(&old, &taken)])).await;

        assert!(
            matches!(refused.as_slice(), [Some(ApplyError::Exists { path })] if *path == taken),
            "{refused:?}"
        );
        assert!(matches!(
            report.failed.map(|failed| failed.error),
            Some(ApplyError::Exists { .. })
        ),);
        assert_eq!(fs_err::read(&taken).expect("it reads"), before);
        assert!(exists(&old));
        assert_eq!(world.entries(list), [(ids[0], old)]);
    }

    #[tokio::test]
    async fn a_change_of_case_alone_moves_the_file() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let new = world.path("alpha/Sine.flac");

        assert!(world.refusals(moves([(&old, &new)])).await[0].is_none());
        let report = world.apply(moves([(&old, &new)])).await;

        assert_done(&report, 1);
        let names: Vec<_> = fs_err::read_dir(world.path("alpha"))
            .expect("it lists")
            .map(|entry| entry.expect("it lists").file_name())
            .collect();
        assert_eq!(names, ["Sine.flac"]);
        assert_eq!(world.entries(list), [(ids[0], new.clone())]);
        assert_eq!(world.library(), [new]);
    }

    #[tokio::test]
    async fn a_chain_of_moves_frees_each_place_first() {
        let world = World::new();
        // In path order each move's destination is still taken when its turn comes.
        let a = world.put("a.flac");
        let b = world.put("b.mp3");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&a, &b]).await;
        let c = world.path("c.mp3");

        let refused = world.refusals(moves([(&a, &b), (&b, &c)])).await;
        let report = world.apply(moves([(&a, &b), (&b, &c)])).await;

        assert!(refused.iter().all(Option::is_none), "{refused:?}");
        assert_done(&report, 2);
        assert_eq!(
            report
                .applied
                .iter()
                .map(|file| &file.path)
                .collect::<Vec<_>>(),
            [&b, &a]
        );
        assert!(!exists(&a));
        let moved = [(ids[0], b.clone()), (ids[1], c.clone())];
        assert_eq!(world.entries(list), moved);
        assert_eq!(world.library(), [b, c]);
        let durations = |world: &World| {
            world.state().playlists[0]
                .entries()
                .iter()
                .map(|entry| entry.track.properties.codec)
                .collect::<Vec<_>>()
        };
        let codecs = durations(&world);
        let world = world.reopened();
        assert_eq!(world.entries(list), moved);
        assert_eq!(durations(&world), codecs);
    }

    #[tokio::test]
    async fn a_move_whose_place_is_not_freed_is_refused_too() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("b.flac");
        let c = world.put("c.flac");

        let refused = world.refusals(moves([(&a, &b), (&b, &c)])).await;
        let report = world.apply(moves([(&a, &b), (&b, &c)])).await;

        assert!(
            matches!(
                refused.as_slice(),
                [Some(ApplyError::Exists { path: first }), Some(ApplyError::Exists { path: second })]
                    if *first == b && *second == c
            ),
            "{refused:?}"
        );
        assert_eq!(report.applied.len(), 0);
        assert_eq!(report.failed.map(|failed| failed.path), Some(b.clone()));
        assert_eq!(report.not_attempted.as_ref(), std::slice::from_ref(&a));
        assert!(exists(&a) && exists(&b) && exists(&c));
    }

    #[tokio::test]
    async fn two_files_swapping_places_are_refused() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("b.flac");

        let refused = world.refusals(moves([(&a, &b), (&b, &a)])).await;
        let report = world.apply(moves([(&a, &b), (&b, &a)])).await;

        assert!(
            matches!(
                refused.as_slice(),
                [
                    Some(ApplyError::Cycle { .. }),
                    Some(ApplyError::Cycle { .. })
                ]
            ),
            "{refused:?}"
        );
        assert_eq!(report.applied.len(), 0);
        assert!(matches!(
            report.failed.map(|failed| failed.error),
            Some(ApplyError::Cycle { .. })
        ));
        assert!(exists(&a) && exists(&b));
    }

    #[tokio::test]
    async fn two_moves_to_one_destination_are_refused_naming_both() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("b.flac");
        let one = world.path("new/One.flac");
        let other = world.path("new/one.flac");

        let refused = world.refusals(moves([(&a, &one), (&b, &other)])).await;
        let report = world.apply(moves([(&a, &one), (&b, &other)])).await;

        let [
            Some(ApplyError::SameDestination { other: of_a, .. }),
            Some(ApplyError::SameDestination { other: of_b, .. }),
        ] = refused.as_slice()
        else {
            panic!("{refused:?}");
        };
        assert_eq!((of_a, of_b), (&b, &a));
        assert_eq!(report.applied.len(), 0);
        assert!(!exists(&world.path("new")));
    }

    #[tokio::test]
    async fn destinations_that_differ_only_in_unicode_form_are_one() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("b.flac");
        let composed = world.path("new/Mot\u{f6}rhead.flac");
        let decomposed = world.path("new/moto\u{308}rhead.flac");

        let refused = world
            .refusals(moves([(&a, &composed), (&b, &decomposed)]))
            .await;

        let [
            Some(ApplyError::SameDestination { other: of_a, .. }),
            Some(ApplyError::SameDestination { other: of_b, .. }),
        ] = refused.as_slice()
        else {
            panic!("{refused:?}");
        };
        assert_eq!((of_a, of_b), (&b, &a));
    }

    #[tokio::test]
    async fn an_accent_keeps_two_destinations_apart() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("b.flac");
        let with = world.path("new/Mot\u{f6}rhead.flac");
        let without = world.path("new/Motorhead.flac");

        let refused = world.refusals(moves([(&a, &with), (&b, &without)])).await;

        assert!(refused.iter().all(Option::is_none), "{refused:?}");
    }

    #[tokio::test]
    async fn a_move_that_fails_part_way_has_stored_every_file_it_moved() {
        let world = World::new();
        let a = world.put("a.flac");
        let b = world.put("locked/b.flac");
        let c = world.put("z.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&a, &b, &c]).await;
        let (new_a, new_b, new_c) = (
            world.path("new/a.flac"),
            world.path("new/b.flac"),
            world.path("new/c.flac"),
        );
        let changes = moves([(&a, &new_a), (&b, &new_b), (&c, &new_c)]);
        let locked = world.path("locked");
        fs_err::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).expect("locked");

        let report = world.apply(changes).await;
        fs_err::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlocked");

        assert_eq!(report.applied.len(), 1);
        assert_eq!(report.failed.map(|failed| failed.path), Some(b.clone()));
        assert_eq!(report.not_attempted.as_ref(), std::slice::from_ref(&c));
        let expected = [(ids[0], new_a), (ids[1], b), (ids[2], c)];
        assert_eq!(world.entries(list), expected);
        assert_eq!(world.reopened().entries(list), expected);
    }

    #[tokio::test]
    async fn a_file_moved_but_not_stored_is_back_in_its_playlists_after_a_scan() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let new = world.path("beta/sine.flac");
        let world = {
            let World {
                directory, player, ..
            } = world;
            drop(player);
            // What a crash between the rename and the store leaves.
            fs_err::create_dir(directory.path().join("music/beta")).expect("a directory");
            fs_err::rename(&old, &new).expect("renamed");
            let (player, observer) = World::open(&directory);
            World {
                directory,
                player,
                observer,
            }
        };

        world.player.scan(world.music()).await.expect("scans");

        world
            .until("the new path", |state| {
                state.playlists[0].entries()[0].track.source == Source::File(new.clone())
            })
            .await;
        assert_eq!(world.entries(list), [(ids[0], new)]);
    }

    const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0 a cover";

    impl World {
        /// Scans the music folder and plans the move of the tracks `query` matches to `New/`.
        async fn planned(&self, query: &str) -> ChangeSet {
            self.player.scan(self.music()).await.expect("scans");
            let fallbacks = self.player.fallbacks();
            let query = Query::parse(query, &fallbacks).expect("parses");
            let snapshot = self.player.library().borrow().clone();
            let paths = aeri_script::search(&query, snapshot.tracks())
                .iter()
                .filter_map(|track| track.source.file().map(Path::to_owned))
                .collect();
            let format = Format::parse("New/{filename}", &fallbacks).expect("a format");
            self.player
                .plan_files(snapshot, paths, FileAction::Move { to: None }, format)
                .await
                .expect("planned")
                .changes
        }

        fn image(&self, file: &str) -> PathBuf {
            let path = self.path(file);
            fs_err::write(&path, JPEG).expect("the image");
            path
        }
    }

    #[tokio::test]
    async fn a_moved_album_takes_its_cover_and_leaves_no_folder() {
        let world = World::new();
        world.put("Artist/Old/a.flac");
        world.put("Artist/Old/b.flac");
        world.image("Artist/Old/cover.jpg");
        world.image("Artist/Old/.DS_Store");

        let plan = world.planned("").await;
        let report = world.apply(plan).await;

        assert_done(&report, 3);
        assert!(!exists(&world.path("Artist")));
        assert!(exists(&world.music()));
        let snapshot = world.player.library().borrow().clone();
        let track = snapshot
            .get(&world.path("New/a.flac"))
            .expect("the track is there");
        let cover = world.player.cover(track).await.expect("looks");
        assert_eq!(cover.expect("a cover").bytes.as_ref(), JPEG);
    }

    #[tokio::test]
    async fn a_move_that_fails_removes_no_folder_that_still_holds_a_file() {
        let world = World::new();
        world.put("one/a.flac");
        let second = world.put("two/b.flac");
        let plan = world.planned("").await;
        // Changed since it was planned.
        fs_err::write(&second, "another").expect("written");

        let report = world.apply(plan).await;

        assert!(report.failed.is_some(), "{report:?}");
        assert!(!exists(&world.path("one")), "it was emptied");
        assert!(exists(&second));
    }

    #[tokio::test]
    async fn moving_the_only_file_of_a_folder_outside_the_library_leaves_the_folder() {
        let world = World::new();
        let outside = world.directory.path().join("downloads/a.flac");
        fs_err::create_dir_all(outside.parent().expect("a folder")).expect("the folder");
        fs_err::copy(world.put("in/a.flac"), &outside).expect("copied");
        world.player.scan(world.music()).await.expect("scans");
        let outside = fs_err::canonicalize(outside).expect("it is there");
        world.playlist("mine", &[&outside]).await;
        let snapshot = world.player.library().borrow().clone();
        let fallbacks = world.player.fallbacks();
        let format = Format::parse("New/{filename}", &fallbacks).expect("a format");
        let to = FileAction::Move {
            to: Some(world.music()),
        };
        let plan = world
            .player
            .plan_files(snapshot, vec![outside.clone()], to, format)
            .await
            .expect("planned");

        let report = world.apply(plan.changes).await;

        assert_done(&report, 1);
        assert!(exists(outside.parent().expect("a folder")));
    }

    #[tokio::test]
    async fn a_track_left_out_keeps_the_cover_in_place() {
        let world = World::new();
        let kept = world.put("Old/a.flac");
        world.put("Old/b.flac");
        let cover = world.image("Old/cover.jpg");
        let plan = world.planned("").await;
        assert_eq!(plan.files().len(), 3);

        let rest = world
            .player
            .leave_out(Arc::new(plan), vec![kept.clone()])
            .await
            .expect("planned again");

        let report = world.apply(rest).await;
        assert_done(&report, 1);
        assert!(exists(&kept) && exists(&cover));
        assert!(exists(&world.path("New/b.flac")));
    }

    #[tokio::test]
    async fn a_file_that_goes_along_can_be_left_out() {
        let world = World::new();
        world.put("Old/a.flac");
        let cover = world.image("Old/cover.jpg");
        let plan = world.planned("").await;

        let rest = world
            .player
            .leave_out(Arc::new(plan), vec![cover.clone()])
            .await
            .expect("planned again");

        assert_eq!(rest.folders(), []);
        let report = world.apply(rest).await;
        assert_done(&report, 1);
        assert!(exists(&cover));
    }

    #[tokio::test]
    async fn covers_that_would_share_a_place_stay_and_the_tracks_move() {
        let world = World::new();
        world.put("Old/CD1/a.flac");
        world.put("Old/CD2/b.flac");
        let one = world.image("Old/CD1/cover.jpg");
        let two = world.image("Old/CD2/cover.jpg");

        let plan = world.planned("").await;

        assert_eq!(plan.folders(), []);
        let shown = plan.to_string();
        for cover in [&one, &two] {
            let line = format!(
                "\"{}\"\n  stays: another file would also move to \"{}\"\n",
                cover.display(),
                world.path("New/cover.jpg").display()
            );
            assert!(shown.contains(&line), "{shown}");
        }
        let report = world.apply(plan).await;
        assert_done(&report, 2);
        assert!(exists(&one) && exists(&two));
        assert!(exists(&world.path("New/a.flac")) && exists(&world.path("New/b.flac")));
    }

    #[tokio::test]
    async fn an_album_that_has_a_cover_takes_the_tracks_and_both_covers_stay_as_they_are() {
        let world = World::new();
        world.put("Old/a.flac");
        let coming = world.image("Old/cover.jpg");
        fs_err::create_dir(world.path("New")).expect("the folder");
        let there = world.path("New/cover.jpg");
        fs_err::write(&there, "the album's own").expect("written");

        let plan = world.planned("").await;

        assert_eq!(
            plan.staying(),
            [StayingFile {
                path: coming.clone(),
                reason: StayReason::Taken(there.clone()),
            }]
        );
        assert_eq!(plan.folders(), []);
        let report = world.apply(plan).await;
        assert_done(&report, 1);
        assert_eq!(fs_err::read(&coming).expect("it reads"), JPEG);
        assert_eq!(fs_err::read(&there).expect("it reads"), b"the album's own");
        assert!(exists(&world.path("New/a.flac")));
    }

    #[tokio::test]
    async fn a_link_and_a_read_only_file_stay_and_the_others_go_along() {
        let world = World::new();
        world.put("Old/a.flac");
        let link = world.path("Old/link.jpg");
        let shut = world.image("Old/shut.jpg");
        world.image("Old/cover.jpg");
        fs_err::os::unix::fs::symlink(&shut, &link).expect("linked");
        fs_err::set_permissions(&shut, std::fs::Permissions::from_mode(0o444)).expect("shut");

        let plan = world.planned("").await;

        assert_eq!(
            plan.staying(),
            [
                StayingFile {
                    path: link.clone(),
                    reason: StayReason::Symlink,
                },
                StayingFile {
                    path: shut.clone(),
                    reason: StayReason::ReadOnly,
                },
            ]
        );
        assert_eq!(plan.folders(), []);
        let report = world.apply(plan).await;
        assert_done(&report, 2);
        assert!(exists(&link) && exists(&shut));
        assert!(exists(&world.path("New/a.flac")) && exists(&world.path("New/cover.jpg")));
    }

    #[tokio::test]
    async fn a_file_in_a_folder_that_cannot_be_searched_stays_and_is_named() {
        let world = World::new();
        world.put("Old/a.flac");
        world.image("Old/cover.jpg");
        fs_err::create_dir(world.path("Old/Scans")).expect("the folder");
        let scan = world.image("Old/Scans/p1.jpg");
        let shut = world.path("Old/Scans");
        let set_mode = |mode| {
            fs_err::set_permissions(&shut, std::fs::Permissions::from_mode(mode)).expect("set");
        };
        set_mode(0o444);

        let plan = world.planned("").await;
        let shown = plan.to_string();
        let folders = plan.folders().to_vec();
        let report = world.apply(plan).await;
        set_mode(0o755);

        let line = format!(
            "\"{}\"\n  stays: it cannot be looked at: permission denied\n",
            scan.display()
        );
        assert!(shown.contains(&line), "{shown}");
        assert_eq!(folders, []);
        assert_done(&report, 2);
        assert!(exists(&scan));
        assert!(exists(&world.path("New/a.flac")) && exists(&world.path("New/cover.jpg")));
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_listed_is_named_as_why_the_other_files_stay() {
        let world = World::new();
        world.put("Old/a.flac");
        let cover = world.image("Old/cover.jpg");
        fs_err::create_dir(world.path("Old/Scans")).expect("the folder");
        let shut = world.path("Old/Scans");
        let set_mode = |mode| {
            fs_err::set_permissions(&shut, std::fs::Permissions::from_mode(mode)).expect("set");
        };
        set_mode(0o000);

        let plan = world.planned("").await;
        let shown = plan.to_string();
        let report = world.apply(plan).await;
        set_mode(0o755);

        let line = format!(
            "\"{}\"\n  stays: it cannot be looked at: permission denied\n",
            shut.display()
        );
        assert!(shown.contains(&line), "{shown}");
        assert_done(&report, 1);
        assert!(exists(&cover));
    }

    #[tokio::test]
    async fn two_tracks_planned_to_one_place_are_still_refused_naming_both() {
        let world = World::new();
        let one = world.put("CD1/a.flac");
        let two = world.put("CD2/a.flac");

        let plan = world.planned("").await;

        assert_eq!(plan.staying(), []);
        let refused = world.refusals(plan).await;
        assert!(
            matches!(
                refused.as_slice(),
                [
                    Some(ApplyError::SameDestination { other: of_one, .. }),
                    Some(ApplyError::SameDestination { other: of_two, .. })
                ] if *of_one == two && *of_two == one
            ),
            "{refused:?}"
        );
    }

    impl World {
        /// Plans the move of every track the library has, naming each by `format`.
        async fn plan_all(&self, format: &str) -> ChangeSet {
            let snapshot = self.player.library().borrow().clone();
            let format = Format::parse(format, &self.player.fallbacks()).expect("a format");
            self.player
                .plan_files(
                    snapshot,
                    self.library(),
                    FileAction::Move { to: None },
                    format,
                )
                .await
                .expect("planned")
                .changes
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_folder_the_format_spells_in_another_case_is_another_folder_here() {
        let world = World::new();
        let old = world.put("nails/a.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;

        let plan = world.plan_all("Nails/{filename}").await;
        let report = world.apply(plan).await;

        assert_done(&report, 1);
        assert_eq!(world.entries(list), [(ids[0], world.path("Nails/a.flac"))]);
    }

    /// The disk ignores case here: `nails` and `Nails` are one folder.
    #[cfg(target_os = "macos")]
    mod one_folder_for_both_cases {
        use aeri_player::{FolderNote, KeepReason};

        use super::*;

        impl World {
            /// The names in the folder `file`, as the disk spells them.
            fn names(&self, file: &str) -> Vec<String> {
                let mut names: Vec<_> = fs_err::read_dir(self.path(file))
                    .expect("it lists")
                    .map(|entry| {
                        let name = entry.expect("it lists").file_name();
                        name.into_string().expect("UTF-8")
                    })
                    .collect();
                names.sort();
                names
            }
        }

        #[tokio::test]
        async fn a_folder_takes_its_new_case_and_its_tracks_keep_their_places() {
            let world = World::new();
            let first = world.put("nails/old/sine.flac");
            let second = world.put("nails/old/sine.mp3");
            world.image("nails/cover.jpg");
            world.player.scan(world.music()).await.expect("scans");
            let (list, ids) = world.playlist("mine", &[&first, &second]).await;
            world
                .player
                .enqueue(list, vec![ids[1]], None)
                .await
                .expect("queued");
            world.player.play_entry(list, ids[0]).await.expect("plays");

            let plan = world.plan_all("Nails/Old/{filename}").await;
            let report = world.apply(plan).await;

            assert_done(&report, 2);
            assert_eq!(world.names(""), ["Nails"]);
            assert_eq!(world.names("Nails"), ["Old", "cover.jpg"]);
            assert_eq!(world.names("Nails/Old"), ["sine.flac", "sine.mp3"]);
            let moved = [
                (ids[0], world.path("Nails/Old/sine.flac")),
                (ids[1], world.path("Nails/Old/sine.mp3")),
            ];
            assert_eq!(world.entries(list), moved);
            assert_eq!(
                world
                    .state()
                    .queue
                    .first()
                    .and_then(|place| entry_of(&place.item)),
                Some(ids[1])
            );
            assert_eq!(
                world.state().current.as_ref().and_then(entry_of),
                Some(ids[0])
            );
            // Past the end of the one-second first track, and held within the second.
            world.observer.allow(44_100 + 500);
            world
                .until("the second entry", |state| {
                    state.current.as_ref().and_then(entry_of) == Some(ids[1])
                })
                .await;

            let world = world.reopened();
            assert_eq!(world.entries(list), moved);
            assert_eq!(
                world
                    .state()
                    .resume
                    .and_then(|resume| entry_of(&resume.item)),
                Some(ids[1])
            );
        }

        #[tokio::test]
        async fn a_folder_with_a_file_the_library_does_not_have_keeps_its_name() {
            let world = World::new();
            world.put("nails/a.flac");
            world.put("in/b.flac");
            world.player.scan(world.music()).await.expect("scans");
            world.put("nails/later.flac");

            let plan = world
                .plan_all("{if(eq(filename, \"a\"), \"Nails\", \"out\")}/{filename}")
                .await;

            assert_eq!(
                plan.folders()
                    .iter()
                    .filter(|note| matches!(note, FolderNote::KeepsName(..)))
                    .collect::<Vec<_>>(),
                [&FolderNote::KeepsName(
                    world.path("nails"),
                    KeepReason::NotAllMove
                )]
            );
            assert_done(&world.apply(plan).await, 1);
            assert_eq!(world.names(""), ["nails", "out"]);
        }

        #[tokio::test]
        async fn a_folder_renamed_but_not_stored_is_followed_by_a_scan() {
            let world = World::new();
            let old = world.put("nails/sine.flac");
            world.player.scan(world.music()).await.expect("scans");
            let (list, ids) = world.playlist("mine", &[&old]).await;
            let new = world.path("Nails/sine.flac");
            let world = {
                let World {
                    directory, player, ..
                } = world;
                drop(player);
                // What a crash between the rename and the store leaves.
                let music = directory.path().join("music");
                fs_err::rename(music.join("nails"), music.join("Nails")).expect("renamed");
                let (player, observer) = World::open(&directory);
                World {
                    directory,
                    player,
                    observer,
                }
            };

            world.player.scan(world.music()).await.expect("scans");

            world
                .until("the new path", |state| {
                    state.playlists[0].entries()[0].track.source == Source::File(new.clone())
                })
                .await;
            assert_eq!(world.entries(list), [(ids[0], new)]);
        }
    }
}
