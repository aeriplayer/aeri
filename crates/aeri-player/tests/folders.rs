//! The library folders never overlap: scanning inside one adds none, and scanning a parent
//! replaces those in it. Removing one hides the tracks nothing holds, and one whose disk is not
//! there loses none.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use aeri_core::{FieldName, JobKind};
    use aeri_engine::FakeSink;
    use aeri_library::on_read_under;
    use aeri_player::{
        EntryId, FileAction, Item, Player, PlaylistId, Query, ScanReport, Snapshot, TagEdits,
        TagSelection,
    };
    use aeri_script::Format;
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(30);

    fn player(database: &Path) -> Player {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        // Nothing plays to its end, so that what is current stays current.
        sink.observer().hold();
        Player::with_fake_sink(sink, 7, database).expect("the player opens")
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

    /// A database and a music folder, both removed when it goes out of scope.
    struct World {
        directory: TempDir,
        player: Player,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            fs_err::create_dir(directory.path().join("music")).expect("the folder is made");
            let player = player(&directory.path().join("library.db"));
            Self { directory, player }
        }

        /// The path of `below` in the music folder, resolved as the library stores it.
        fn at(&self, below: &str) -> PathBuf {
            let music = fs_err::canonicalize(self.directory.path().join("music"))
                .expect("the folder resolves");
            music
                .components()
                .chain(Path::new(below).components())
                .collect()
        }

        fn put(&self, below: &str) -> PathBuf {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac");
            let path = self.at(below);
            fs_err::create_dir_all(path.parent().expect("a parent")).expect("the folder is made");
            fs_err::copy(fixture, &path).expect("the fixture is copied");
            path
        }

        async fn scan(&self, below: &str) -> ScanReport {
            self.player.scan(self.at(below)).await.expect("it scans")
        }

        fn folders(&self) -> Vec<PathBuf> {
            self.player.library().borrow().folders().to_vec()
        }

        fn tracks(&self) -> Vec<PathBuf> {
            files(&self.player.library().borrow())
        }

        fn reopened(self) -> Self {
            let Self { directory, player } = self;
            drop(player);
            let player = self::player(&directory.path().join("library.db"));
            Self { directory, player }
        }

        /// Fails to scan `below` because `folder` is not there.
        async fn refused(&self, below: &str, folder: &str) {
            let refusal = self.player.scan(self.at(below)).await;

            let said = format!("{:?}", refusal.expect_err("it is not there"));
            let wanted = format!("NotThere {{ path: {:?} }}", self.at(folder));
            assert!(said.contains(&wanted), "{said} is not {wanted}");
        }

        fn absent(&self, below: &str) -> bool {
            let folder = self.at(below);
            self.player.library().borrow().is_absent(&folder)
        }

        async fn remove(&self, below: &str) {
            self.player
                .remove_folder(self.at(below))
                .await
                .expect("the folder is removed");
        }

        /// Waits until every job that began before this call has left the list of jobs. A
        /// job's own call can answer before the player has listed it, let alone taken it off.
        async fn until_no_jobs(&self) {
            // The player handles what it is told in order: its answer to this comes after it
            // has listed those jobs.
            self.player
                .create_playlist("a round trip".to_owned())
                .await
                .expect("the player answers");
            let mut jobs = self.player.jobs();
            timeout(PATIENCE, jobs.wait_for(|jobs| jobs.is_empty()))
                .await
                .expect("the jobs end")
                .expect("the player lives");
        }

        /// Waits until the snapshot's tracks are `wanted`.
        async fn until_tracks(&self, wanted: &[&PathBuf]) {
            let mut library = self.player.library();
            let mut wanted: Vec<PathBuf> = wanted.iter().map(|path| (*path).clone()).collect();
            wanted.sort();
            let found = timeout(
                PATIENCE,
                library.wait_for(|snapshot| files(snapshot) == wanted),
            )
            .await
            .is_ok();
            assert!(found, "{:?} is not {wanted:?}", self.tracks());
        }

        async fn playlist(&self, name: &str, paths: &[&PathBuf]) -> (PlaylistId, Vec<EntryId>) {
            let list = self
                .player
                .create_playlist(name.to_owned())
                .await
                .expect("made");
            let paths = paths.iter().map(|path| (*path).clone()).collect();
            let entries = self.player.append(list, paths).await.expect("added");
            (list, entries)
        }

        async fn everything(&self) -> PlaylistId {
            let query = Query::parse("", &self.player.fallbacks()).expect("parses");
            self.player
                .create_autoplaylist("all".to_owned(), query)
                .await
                .expect("made")
        }

        async fn until_listed(&self, list: PlaylistId, wanted: &[&PathBuf]) {
            let mut state = self.player.subscribe();
            let mut wanted: Vec<PathBuf> = wanted.iter().map(|path| (*path).clone()).collect();
            wanted.sort();
            let found = timeout(
                PATIENCE,
                state.wait_for(|state| {
                    let list = state.playlists.iter().find(|found| found.id() == list);
                    let mut paths: Vec<PathBuf> = list
                        .expect("the playlist")
                        .entries()
                        .iter()
                        .filter_map(|entry| entry.track.source.file().map(Path::to_owned))
                        .collect();
                    paths.sort();
                    paths == wanted
                }),
            )
            .await
            .is_ok();
            let state = self.player.subscribe().borrow().clone();
            assert!(
                found,
                "{:?}\n{:?} is not {wanted:?}",
                state.playlists,
                self.tracks()
            );
        }

        /// A file outside the library folder, in a folder that holds another file too.
        fn outside(&self, name: &str) -> PathBuf {
            let folder = self.directory.path().join("downloads");
            fs_err::create_dir_all(&folder).expect("the folder is made");
            let path = fs_err::canonicalize(folder).expect("resolves").join(name);
            fs_err::copy(self.put("fixture.flac"), &path).expect("copied");
            fs_err::remove_file(self.at("fixture.flac")).expect("removed");
            path
        }

        fn can_be_tagged(&self, path: &Path) -> bool {
            TagSelection::new(&self.player.library().borrow(), [path.to_owned()]).is_ok()
        }
    }

    #[tokio::test]
    async fn scanning_a_directory_inside_a_folder_updates_that_part_and_adds_no_folder() {
        let world = World::new();
        let gone_inside = world.put("rock/gone.flac");
        let gone_outside = world.put("jazz/gone.flac");
        world.scan("").await;
        fs_err::remove_file(&gone_inside).expect("removed");
        fs_err::remove_file(&gone_outside).expect("removed");
        let added = world.put("rock/new.flac");

        let report = world.scan("rock").await;

        assert_eq!((report.added + report.moved, report.unchanged), (1, 0));
        assert_eq!(world.folders(), [world.at("")]);
        // Only the part that was scanned is found to be missing.
        assert_eq!(world.tracks(), [gone_outside, added]);
    }

    #[tokio::test]
    async fn scanning_a_parent_replaces_the_folders_in_it_and_reads_no_unchanged_file_again() {
        let world = World::new();
        let first = world.put("jazz/a.flac");
        let second = world.put("rock/live/b.flac");
        world.scan("rock/live").await;
        world.scan("jazz").await;

        let report = world.scan("").await;

        assert_eq!((report.added, report.changed, report.unchanged), (0, 0, 2));
        assert_eq!(world.folders(), [world.at("")]);
        assert_eq!(world.tracks(), [first, second]);
    }

    #[tokio::test]
    async fn a_folder_is_not_inside_one_whose_name_begins_its_own() {
        let world = World::new();
        world.put("album/a.flac");
        world.put("album-live/b.flac");

        world.scan("album").await;
        world.scan("album-live").await;

        assert_eq!(world.folders(), [world.at("album"), world.at("album-live")]);
    }

    #[tokio::test]
    async fn a_parent_with_nothing_in_it_to_add_still_shows_in_place_of_its_folders() {
        let world = World::new();
        fs_err::create_dir(world.at("empty")).expect("the folder is made");
        world.scan("empty").await;

        world.scan("").await;

        assert_eq!(world.folders(), [world.at("")]);
    }

    #[tokio::test]
    async fn removing_a_folder_hides_what_nothing_holds_and_keeps_the_rest() {
        let world = World::new();
        // The fake decoder that plays it knows the file by its name.
        let listed = world.put("rock/sine.flac");
        let queued = world.put("rock/queued.flac");
        let unheld = world.put("rock/unheld.flac");
        let elsewhere = world.put("jazz/stays.flac");
        world.scan("rock").await;
        world.scan("jazz").await;
        let (mine, entries) = world.playlist("mine", &[&listed]).await;
        world
            .player
            .enqueue_files(vec![queued.clone()], None)
            .await
            .expect("queued");
        let all = world.everything().await;
        world
            .until_listed(all, &[&listed, &queued, &unheld, &elsewhere])
            .await;

        world.remove("rock").await;

        assert_eq!(world.folders(), [world.at("jazz")]);
        assert_eq!(
            world.tracks(),
            [elsewhere.clone(), queued.clone(), listed.clone()]
        );
        world
            .until_listed(all, &[&listed, &queued, &elsewhere])
            .await;
        world
            .player
            .play_entry(mine, entries[0])
            .await
            .expect("it plays");
        let selection = TagSelection::new(&world.player.library().borrow(), [listed.clone()])
            .expect("it can be tagged");
        let mut edits = TagEdits::default();
        edits.set(FieldName::from("TITLE"), vec!["Held".into()]);
        let report = world
            .player
            .apply(Arc::new(selection.plan(&edits)))
            .await
            .expect("written");
        assert!(report.failed.is_none(), "{report:?}");
        let snapshot = world.player.library().borrow().clone();
        assert_eq!(
            snapshot.get(&listed).expect("held").tags.title(),
            Some("Held")
        );

        let world = world.reopened();

        assert_eq!(world.tracks(), [elsewhere, queued, listed]);
        assert_eq!(world.folders(), [world.at("jazz")]);
    }

    #[tokio::test]
    async fn adding_a_removed_folder_again_reads_nothing_and_gives_the_same_tracks() {
        let world = World::new();
        let first = world.put("rock/a.flac");
        let second = world.put("rock/b.flac");
        world.scan("rock").await;
        let before = world.player.library().borrow().clone();
        world.remove("rock").await;
        assert_eq!(world.tracks(), Vec::<PathBuf>::new());

        let report = world.scan("rock").await;

        assert_eq!((report.added, report.changed, report.unchanged), (0, 0, 2));
        let after = world.player.library().borrow().clone();
        assert_eq!(files(&after), [first.clone(), second.clone()]);
        for path in [first, second] {
            assert_eq!(after.id(&path), before.id(&path));
        }
    }

    #[tokio::test]
    async fn an_outside_file_joins_with_its_first_entry_and_leaves_with_its_last() {
        let world = World::new();
        world.scan("").await;
        let file = world.outside("a.flac");
        let all = world.everything().await;

        let (first, entries) = world.playlist("first", &[&file]).await;
        assert!(world.can_be_tagged(&file), "as soon as it is added");
        let (second, _) = world.playlist("second", &[&file]).await;
        world.until_listed(all, &[&file]).await;

        world.player.remove(first, entries).await.expect("removed");
        // Another edit, so that the removal has been stored by the time it returns.
        let (_, entries) = world.playlist("third", &[&file]).await;
        assert_eq!(world.tracks(), std::slice::from_ref(&file));
        world.player.delete_playlist(second).await.expect("deleted");
        let third = world
            .player
            .subscribe()
            .borrow()
            .playlists
            .last()
            .expect("third")
            .id();
        world.player.remove(third, entries).await.expect("removed");

        world.until_tracks(&[]).await;
        world.until_listed(all, &[]).await;
    }

    #[tokio::test]
    async fn the_queue_holds_an_outside_file_until_it_leaves() {
        let world = World::new();
        world.scan("").await;
        let file = world.outside("a.flac");

        world
            .player
            .enqueue_files(vec![file.clone()], None)
            .await
            .expect("queued");
        assert!(world.can_be_tagged(&file), "as soon as it is queued");
        let world = world.reopened();
        assert_eq!(world.tracks(), [file]);

        let place = world.player.subscribe().borrow().queue[0].id;
        world
            .player
            .remove_queued(vec![place])
            .await
            .expect("removed");

        world.until_tracks(&[]).await;
    }

    #[tokio::test]
    async fn a_queued_outside_file_never_leaves_as_it_starts_to_play() {
        let world = World::new();
        world.scan("").await;
        let file = world.outside("sine.flac");
        world
            .player
            .enqueue_files(vec![file.clone()], None)
            .await
            .expect("queued");
        let mut library = world.player.library();
        library.mark_unchanged();

        world.player.play().await.expect("plays");
        world
            .player
            .seek(aeri_player::Seek::To(Duration::ZERO))
            .await
            .expect("seeks");
        // A later change, published after those of playing.
        let other = world.put("b.flac");
        world.scan("").await;

        assert_eq!(world.tracks(), [file.clone(), other]);
        let state = world.player.subscribe().borrow().clone();
        assert!(
            state.queue.is_empty(),
            "it is the current track, on its own"
        );
        assert!(matches!(state.current, Some(Item::Track(_))));
    }

    #[tokio::test]
    async fn opening_a_file_again_does_not_take_it_out_of_the_library() {
        let world = World::new();
        world.scan("").await;
        let file = world.outside("sine.flac");
        let turn = world.player.open_turn();
        world.player.play_paths(turn, vec![file.clone()]).await;
        assert!(world.can_be_tagged(&file), "as soon as it is opened");
        let mut library = world.player.library();
        library.mark_unchanged();

        let turn = world.player.open_turn();
        world.player.play_paths(turn, vec![file.clone()]).await;
        let other = world.put("b.flac");
        world.scan("").await;

        assert_eq!(world.tracks(), [file, other]);
    }

    /// An outside file playing from the only entry of a playlist, which is then taken away by
    /// removing the entry or by deleting the playlist.
    async fn playing_with_no_entry(world: &World, delete_the_playlist: bool) -> PathBuf {
        world.scan("").await;
        // The fake decoder that plays it knows the file by its name.
        let file = world.outside("sine.flac");
        let (list, entries) = world.playlist("mine", &[&file]).await;
        world
            .player
            .play_entry(list, entries[0])
            .await
            .expect("plays");
        if delete_the_playlist {
            world.player.delete_playlist(list).await.expect("deleted");
        } else {
            world.player.remove(list, entries).await.expect("removed");
        }
        file
    }

    #[tokio::test]
    async fn the_playing_track_stays_when_its_last_entry_is_removed() {
        let world = World::new();
        let file = playing_with_no_entry(&world, false).await;
        // A later change, published after those of the removal.
        let other = world.put("b.flac");
        world.scan("").await;

        assert_eq!(world.tracks(), [file.clone(), other]);
        assert!(world.can_be_tagged(&file));
    }

    #[tokio::test]
    async fn the_playing_track_stays_when_its_playlist_is_deleted_until_playback_stops() {
        let world = World::new();
        let file = playing_with_no_entry(&world, true).await;
        let other = world.put("b.flac");
        world.scan("").await;
        assert_eq!(world.tracks(), [file, other.clone()]);

        world.player.stop().await.expect("stops");

        world.until_tracks(&[&other]).await;
    }

    #[tokio::test]
    async fn the_playing_track_with_no_entry_leaves_once_another_is_current() {
        let world = World::new();
        playing_with_no_entry(&world, false).await;
        let other = world.put("sine.flac");
        world.scan("").await;
        let (list, entries) = world.playlist("next", &[&other]).await;

        world
            .player
            .play_entry(list, entries[0])
            .await
            .expect("plays");

        world.until_tracks(&[&other]).await;
    }

    #[tokio::test]
    async fn the_playing_track_with_no_entry_stays_when_its_file_is_moved() {
        let world = World::new();
        let file = playing_with_no_entry(&world, false).await;
        let snapshot = world.player.library().borrow().clone();
        let format = Format::parse("{filename}", &world.player.fallbacks()).expect("a format");
        let folder = world.directory.path().join("elsewhere");
        let to = FileAction::Move {
            to: Some(folder.clone()),
        };
        let plan = world
            .player
            .plan_files(snapshot, vec![file], to, format)
            .await
            .expect("planned");

        let report = world
            .player
            .apply(Arc::new(plan.changes))
            .await
            .expect("moved");

        assert!(report.failed.is_none(), "{report:?}");
        let moved = fs_err::canonicalize(folder)
            .expect("made")
            .join("sine.flac");
        // An edit of a playlist, after which what is held is worked out again.
        let other = world.put("b.flac");
        world.scan("").await;
        world.playlist("other", &[&other]).await;
        assert_eq!(world.tracks(), [moved, other]);
    }

    #[tokio::test]
    async fn what_a_restart_resumes_does_not_hold_a_track_whose_entry_was_removed() {
        let world = World::new();
        playing_with_no_entry(&world, false).await;

        let world = world.reopened();

        assert_eq!(world.tracks(), Vec::<PathBuf>::new());
        assert!(world.player.subscribe().borrow().resume.is_none());
    }

    /// A scan of `below`, held while it reads its second file.
    fn hold_reads(under: &Path) -> (Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (reached, at_second) = channel();
        let (release, released) = channel::<()>();
        let released = Mutex::new(released);
        let reads = AtomicUsize::new(0);
        on_read_under(under, move |_| {
            if reads.fetch_add(1, Ordering::SeqCst) == 1 {
                reached.send(()).expect("the test listens");
                // Until the test drops its end.
                let _gone = released.lock().expect("not poisoned").recv();
            }
        });
        (at_second, release)
    }

    #[tokio::test]
    async fn removing_a_folder_stops_its_scan_and_those_that_wait_for_it() {
        let world = World::new();
        for name in ["a", "b", "c"] {
            world.put(&format!("rock/{name}.flac"));
        }
        let kept = world.put("jazz/d.flac");
        world.scan("jazz").await;
        let (at_second, release) = hold_reads(&world.at("rock"));
        let player = world.player.clone();
        let (rock, jazz) = (world.at("rock"), world.at("jazz"));
        let running = tokio::spawn({
            let (player, rock) = (player.clone(), rock.clone());
            async move { player.scan(rock).await }
        });
        tokio::task::yield_now().await;
        at_second.recv_timeout(PATIENCE).expect("the scan reads");
        let waiting = tokio::spawn({
            let (player, rock) = (player.clone(), rock.clone());
            async move { player.scan(rock).await }
        });
        let other = tokio::spawn({
            let (player, jazz) = (player.clone(), jazz.clone());
            async move { player.scan(jazz).await }
        });
        tokio::task::yield_now().await;

        timeout(PATIENCE, player.remove_folder(rock))
            .await
            .expect("it does not wait for the scan")
            .expect("removed");
        drop(release);

        for stopped in [running, waiting] {
            let report = timeout(PATIENCE, stopped)
                .await
                .expect("ends")
                .expect("joined")
                .expect("it answers");
            assert!(report.stopped, "{report:?}");
        }
        let report = other.await.expect("joined").expect("it scans");
        assert_eq!((report.stopped, report.unchanged), (false, 1));
        assert_eq!(world.folders(), [jazz]);
        assert_eq!(world.tracks(), [kept]);
    }

    #[tokio::test]
    async fn a_change_under_a_removed_folder_starts_no_rescan() {
        let world = World::new();
        world.put("rock/a.flac");
        world.scan("rock").await;
        world.remove("rock").await;
        world.until_no_jobs().await;
        let mut jobs = world.player.jobs();

        world.put("rock/b.flac");

        // Twice the quiet the watcher waits for.
        let scanned = timeout(
            Duration::from_secs(4),
            jobs.wait_for(|jobs| {
                jobs.iter()
                    .any(|job| matches!(job.kind, JobKind::Scan { .. }))
            }),
        )
        .await
        .is_ok();
        assert!(!scanned, "a rescan started");
        assert_eq!(world.folders(), Vec::<PathBuf>::new());
        assert_eq!(world.tracks(), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn a_file_moved_from_a_removed_folder_into_another_is_reconnected() {
        let world = World::new();
        let old = world.put("rock/a.flac");
        fs_err::write(world.at("rock/note.txt"), "the folder is not empty").expect("written");
        fs_err::create_dir(world.at("jazz")).expect("made");
        world.scan("rock").await;
        world.scan("jazz").await;
        let id = world.player.library().borrow().id(&old);
        world.remove("rock").await;
        let new = world.at("jazz/a.flac");
        fs_err::rename(&old, &new).expect("moved");

        world.scan("jazz").await;

        world.until_tracks(&[&new]).await;
        assert_eq!(world.player.library().borrow().id(&new), id);
    }

    #[tokio::test]
    async fn moving_a_track_out_of_every_folder_takes_it_out_of_the_library() {
        let world = World::new();
        let track = world.put("rock/a.flac");
        world.scan("rock").await;
        let snapshot = world.player.library().borrow().clone();
        let format = Format::parse("{filename}", &world.player.fallbacks()).expect("a format");
        let to = FileAction::Move {
            to: Some(world.directory.path().join("downloads")),
        };
        let plan = world
            .player
            .plan_files(snapshot, vec![track], to, format)
            .await
            .expect("planned");

        let report = world
            .player
            .apply(Arc::new(plan.changes))
            .await
            .expect("moved");

        assert!(report.failed.is_none(), "{report:?}");
        assert_eq!(world.tracks(), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn a_folder_that_is_gone_can_be_removed_and_only_a_library_folder() {
        let world = World::new();
        world.put("rock/live/a.flac");
        world.scan("rock").await;

        for refused in ["rock/live", "jazz", ""] {
            let refusal = world.player.remove_folder(world.at(refused)).await;

            let message = format!("{:?}", refusal.expect_err("not a library folder"));
            assert!(message.contains("NotAFolder"), "{message}");
        }
        assert_eq!(world.folders(), [world.at("rock")]);

        let rock = world.at("rock");
        fs_err::remove_dir_all(&rock).expect("removed");
        world.player.remove_folder(rock).await.expect("removed");

        assert_eq!(world.folders(), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn a_scan_of_a_folder_that_is_empty_or_gone_fails_and_marks_nothing_missing() {
        let world = World::new();
        let (one, two) = (world.put("disk/one.flac"), world.put("disk/two.flac"));
        world.scan("disk").await;

        for gone in [false, true] {
            fs_err::remove_dir_all(world.at("disk")).expect("the folder is emptied");
            if !gone {
                fs_err::create_dir(world.at("disk")).expect("the folder is left empty");
            }

            world.refused("disk", "disk").await;

            world.until_tracks(&[&one, &two]).await;
            assert!(world.absent("disk"), "gone: {gone}");
            world.put("disk/one.flac");
            world.put("disk/two.flac");
        }

        let report = world.scan("disk").await;

        assert_eq!(report.missing, 0);
        assert!(!world.absent("disk"));
    }

    #[tokio::test]
    async fn a_folder_with_one_file_left_marks_the_others_missing() {
        let world = World::new();
        let (one, two) = (world.put("disk/one.flac"), world.at("disk/two.mp3"));
        // Of other audio than the one left, which it would else be taken to have moved to.
        let other = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/no-tags.mp3");
        fs_err::copy(other, &two).expect("copied");
        world.scan("disk").await;
        fs_err::remove_file(&two).expect("removed");

        let report = world.scan("disk").await;

        assert_eq!(report.missing, 1, "{report:?}");
        world.until_tracks(&[&one]).await;
    }

    #[tokio::test]
    async fn a_new_empty_folder_is_added_and_files_put_in_it_are_found() {
        let world = World::new();
        fs_err::create_dir(world.at("new")).expect("made");

        world.scan("new").await;

        assert_eq!(world.folders(), [world.at("new")]);
        assert!(!world.absent("new"));
        let one = world.put("new/one.flac");
        world.until_tracks(&[&one]).await;
    }

    #[tokio::test]
    async fn a_folder_stays_not_there_when_aeri_is_opened_again() {
        let world = World::new();
        world.put("disk/one.flac");
        world.scan("disk").await;
        fs_err::remove_dir_all(world.at("disk")).expect("gone");
        world.player.scan(world.at("disk")).await.expect_err("gone");

        let world = world.reopened();

        assert!(world.absent("disk"));
    }

    #[tokio::test]
    async fn a_part_of_a_folder_that_is_not_there_names_the_folder() {
        let world = World::new();
        world.put("disk/album/one.flac");
        world.scan("disk").await;
        fs_err::remove_dir_all(world.at("disk")).expect("gone");

        world.refused("disk/album", "disk").await;

        assert!(world.absent("disk"));
    }

    #[tokio::test]
    async fn a_directory_in_no_folder_that_is_empty_but_had_tracks_is_not_added() {
        let world = World::new();
        let one = world.put("disk/one.flac");
        world.scan("disk").await;
        world.playlist("keep", &[&one]).await;
        world.remove("disk").await;
        fs_err::remove_file(&one).expect("removed");

        world.refused("disk", "disk").await;

        assert_eq!(world.folders(), Vec::<PathBuf>::new());
        world.until_tracks(&[&one]).await;
    }

    #[tokio::test]
    async fn a_folder_that_was_not_there_when_aeri_opened_is_followed_after_a_rescan() {
        for empty_mount_point in [false, true] {
            let world = World::new();
            world.put("disk/one.flac");
            world.scan("disk").await;
            fs_err::remove_dir_all(world.at("disk")).expect("gone");
            if empty_mount_point {
                fs_err::create_dir(world.at("disk")).expect("left empty");
            }
            let world = world.reopened();
            // The disk comes back as another directory than the one that was watched.
            fs_err::remove_dir_all(world.at("disk")).ok();
            let one = world.put("disk/one.flac");
            world.scan("disk").await;

            let two = world.put("disk/two.flac");

            world.until_tracks(&[&one, &two]).await;
        }
    }

    #[tokio::test]
    async fn a_folder_that_could_not_be_watched_is_tried_again_by_a_scan_of_a_part_of_it() {
        let world = World::new();
        world.put("disk/album/one.flac");
        world.scan("disk").await;
        fs_err::remove_dir_all(world.at("disk")).expect("gone");
        let world = world.reopened();
        let one = world.put("disk/album/one.flac");

        world.scan("disk/album").await;

        let two = world.put("disk/two.flac");
        world.until_tracks(&[&one, &two]).await;
    }

    #[tokio::test]
    async fn a_stopped_scan_says_nothing_about_whether_the_folder_is_there() {
        let world = World::new();
        world.put("disk/one.flac");
        world.scan("disk").await;
        fs_err::remove_dir_all(world.at("disk")).expect("gone");
        world.player.scan(world.at("disk")).await.expect_err("gone");
        // Nothing watches a folder that was gone when aeri opened, so no rescan races the scan.
        let world = world.reopened();
        for name in ["two", "three", "four"] {
            world.put(&format!("disk/{name}.flac"));
        }
        let (at_second, release) = hold_reads(&world.at("disk"));
        let player = world.player.clone();
        let disk = world.at("disk");
        let scan = tokio::spawn(async move { player.scan(disk).await });
        tokio::task::yield_now().await;
        at_second.recv_timeout(PATIENCE).expect("the scan reads");

        let mut jobs = world.player.jobs();
        let running = timeout(PATIENCE, jobs.wait_for(|jobs| !jobs.is_empty()))
            .await
            .expect("it is listed")
            .expect("the player lives")
            .clone();
        running[0].stopper.as_ref().expect("a caller's").stop();
        drop(release);

        assert!(scan.await.expect("joins").expect("it answers").stopped);
        assert!(world.absent("disk"));
    }
}
