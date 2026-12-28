//! `Player::reconnect`: a track whose file was moved by another program takes the new path and
//! keeps its place everywhere.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use aeri_core::{PlaybackState, Source};
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_player::{EntryId, Player, PlayerError, PlayerState, PlaylistId, Query};
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    /// A player over a temporary database, and a music directory. Files are named as the fake
    /// decoder knows them, and told apart by the folder they are in.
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

        /// The path of `folder/name` under the music directory, whether or not it is there.
        fn path(&self, file: &str) -> PathBuf {
            self.music().join(file)
        }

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

        /// Moves a file as another program would.
        fn mv(&self, from: &str, to: &str) -> (PathBuf, PathBuf) {
            let (from, to) = (self.path(from), self.path(to));
            fs_err::create_dir_all(to.parent().expect("a folder")).expect("a directory");
            fs_err::rename(&from, &to).expect("renamed");
            (from, to)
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
    }

    /// The samples the sine fixture plays: one second in stereo at 44.1 kHz.
    const ONE_SINE: usize = 2 * 44_100;

    #[tokio::test]
    async fn a_moved_track_keeps_its_entries_everywhere_and_after_a_restart() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old, &old]).await;
        let auto = world.autoplaylist("auto", "sine").await;
        let auto_ids: Vec<EntryId> = world.entries(auto).iter().map(|entry| entry.0).collect();
        world
            .player
            .enqueue(list, vec![ids[1]], None)
            .await
            .expect("queued");
        world.player.play_entry(list, ids[0]).await.expect("plays");
        let (old, new) = world.mv("alpha/sine.flac", "beta/sine.flac");

        world
            .player
            .reconnect(old, new.clone())
            .await
            .expect("reconnects");

        let moved = vec![(ids[0], new.clone()), (ids[1], new.clone())];
        assert_eq!(world.entries(list), moved);
        assert_eq!(world.entries(auto), [(auto_ids[0], new.clone())]);
        assert_eq!(world.state().queue.len(), 1);
        assert_eq!(
            world.state().queue[0].item.entry().expect("an entry").entry,
            ids[1]
        );
        assert_eq!(
            world.state().current.and_then(|at| Some(at.entry()?.entry)),
            Some(ids[0])
        );

        let world = world.reopened();
        world
            .until("the autoplaylist", |state| {
                state.playlists.len() == 2 && state.playlists[1].len() == 1
            })
            .await;
        assert_eq!(world.entries(list), moved);
        assert_eq!(world.entries(auto), [(auto_ids[0], new)]);
        assert_eq!(
            world.state().queue[0].item.entry().expect("an entry").entry,
            ids[1]
        );
        assert_eq!(
            world
                .state()
                .resume
                .and_then(|resume| Some(resume.item.entry()?.entry)),
            Some(ids[0])
        );
    }

    #[tokio::test]
    async fn a_queued_file_that_is_in_no_playlist_follows_it_when_it_moves() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        world
            .player
            .enqueue_files(vec![old], None)
            .await
            .expect("queued");
        let (old, new) = world.mv("alpha/sine.flac", "beta/sine.flac");

        world
            .player
            .reconnect(old, new.clone())
            .await
            .expect("reconnects");

        let queued = |world: &World| {
            let state = world.state();
            let track = state
                .queue
                .first()
                .and_then(|place| state.track(&place.item));
            track.map(|track| track.source.clone())
        };
        assert_eq!(queued(&world), Some(Source::File(new.clone())));
        let world = world.reopened();
        assert_eq!(queued(&world), Some(Source::File(new)));
    }

    #[tokio::test]
    async fn a_queued_file_shows_the_tags_a_scan_reads_again() {
        let world = World::new();
        let entry = world.put("alpha/sine.mp3");
        let queued = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&entry]).await;
        world.player.play_entry(list, ids[0]).await.expect("plays");
        world
            .player
            .enqueue_files(vec![queued.clone()], None)
            .await
            .expect("queued");

        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/flac-picard-totals.flac"),
            &queued,
        )
        .expect("the fixture is copied");
        world.player.scan(world.music()).await.expect("scans");

        world
            .until("the queued file's new tags", |state| {
                let track = state
                    .queue
                    .first()
                    .and_then(|place| state.track(&place.item));
                track.is_some_and(|track| track.tags.iter().next().is_some())
            })
            .await;
    }

    #[tokio::test]
    async fn an_accepted_match_takes_its_entries_and_its_place_in_the_queue_along() {
        let world = World::new();
        let old = world.put("before/sine.flac");
        world
            .player
            .scan(world.path("before"))
            .await
            .expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        world
            .player
            .enqueue(list, vec![ids[0]], None)
            .await
            .expect("queued");
        // The library folder itself is renamed, so no scan can tell that it is not a disk
        // that was unplugged.
        fs_err::rename(world.path("before"), world.path("after")).expect("renamed");
        world.player.scan(world.path("after")).await.expect("scans");
        let new = world.path("after/sine.flac");

        let found = world.player.doubtful_matches().await.expect("lists");
        let asked: Vec<(PathBuf, PathBuf)> = vec![(old, new.clone())];
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].track.source, Source::File(asked[0].0.clone()));
        let moved = world.player.accept_matches(asked.clone()).await;

        assert_eq!(moved.expect("accepts"), asked);
        assert_eq!(world.entries(list), [(ids[0], new)]);
        assert_eq!(
            world.state().queue[0].item.entry().expect("an entry").entry,
            ids[0]
        );
    }

    #[tokio::test]
    async fn a_dismissed_match_stays_dismissed_after_a_restart() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.path("alpha")).await.expect("scans");
        world.playlist("mine", &[&old]).await;
        world.mv("alpha/sine.flac", "beta/sine.flac");
        world.player.scan(world.path("beta")).await.expect("scans");
        fs_err::remove_dir(world.path("alpha")).expect("removed");

        let dismissed = world.player.dismiss_matches(vec![old]).await;
        dismissed.expect("dismisses");

        let world = world.reopened();
        let found = world.player.doubtful_matches().await.expect("lists");
        assert_eq!(found.len(), 1);
        assert!(found[0].dismissed);
    }

    #[tokio::test]
    async fn a_row_already_at_the_new_path_joins_with_its_entries() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        // A copy, so that nothing reconnects by itself while both are there.
        let new = world.put("beta/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (other, other_ids) = world.playlist("other", &[&new]).await;
        fs_err::remove_file(&old).expect("removed");

        world
            .player
            .reconnect(old, new.clone())
            .await
            .expect("reconnects");

        assert_eq!(world.entries(list), [(ids[0], new.clone())]);
        assert_eq!(world.entries(other), [(other_ids[0], new.clone())]);
        assert_eq!(world.player.library().borrow().tracks().len(), 1);
        let world = world.reopened();
        assert_eq!(world.entries(list), [(ids[0], new.clone())]);
        assert_eq!(world.entries(other), [(other_ids[0], new)]);
    }

    #[tokio::test]
    async fn an_autoplaylist_that_holds_both_keeps_the_older_entry_and_its_places() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let auto = world.autoplaylist("auto", "sine").await;
        let older = world.entries(auto)[0].0;
        // A copy, so that reading it reconnects nothing by itself.
        let new = world.put("beta/sine.flac");
        world.playlist("other", &[&new]).await;
        world
            .until("the second match", |state| state.playlists[0].len() == 2)
            .await;
        let newer = world.entries(auto)[1].0;
        world
            .player
            .enqueue(auto, vec![newer], None)
            .await
            .expect("queued");
        world.player.play_entry(auto, newer).await.expect("plays");
        fs_err::remove_file(&old).expect("removed");

        world
            .player
            .reconnect(old, new.clone())
            .await
            .expect("reconnects");

        assert_eq!(world.entries(auto), [(older, new.clone())]);
        let state = world.state();
        assert_eq!(
            state.current.and_then(|at| Some(at.entry()?.entry)),
            Some(older)
        );
        assert_eq!(
            state
                .queue
                .iter()
                .filter_map(|at| Some(at.item.entry()?.entry))
                .collect::<Vec<_>>(),
            [older]
        );
        let world = world.reopened();
        assert_eq!(world.entries(auto), [(older, new)]);
        assert_eq!(
            world
                .state()
                .queue
                .iter()
                .filter_map(|at| Some(at.item.entry()?.entry))
                .collect::<Vec<_>>(),
            [older]
        );
        assert_eq!(
            world
                .state()
                .resume
                .and_then(|resume| Some(resume.item.entry()?.entry)),
            Some(older)
        );
    }

    #[tokio::test]
    async fn a_dropped_entry_that_was_to_play_next_does_not_play() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let auto = world.autoplaylist("auto", "sine").await;
        let new = world.put("beta/sine.flac");
        world.playlist("other", &[&new]).await;
        world
            .until("the second match", |state| state.playlists[0].len() == 2)
            .await;
        let older = world.entries(auto)[0].0;
        world.player.play_entry(auto, older).await.expect("plays");
        fs_err::remove_file(&old).expect("removed");

        world.player.reconnect(old, new).await.expect("reconnects");
        world.observer.release();

        world
            .until("playback to end", |state| state.current.is_none())
            .await;
        assert_eq!(world.observer.played().len(), ONE_SINE);
    }

    #[tokio::test]
    async fn an_append_that_names_the_old_path_ends_on_the_moved_track() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let (old, new) = world.mv("alpha/sine.flac", "beta/sine.flac");
        world
            .player
            .reconnect(old.clone(), new.clone())
            .await
            .expect("reconnects");

        let added = world.player.append(list, vec![old]).await.expect("appends");

        let both = [(ids[0], new.clone()), (added[0], new)];
        assert_eq!(world.entries(list), both);
        assert_eq!(world.reopened().entries(list), both);
    }

    #[tokio::test]
    async fn a_new_file_at_the_old_path_is_its_own_track() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let (old, new) = world.mv("alpha/sine.flac", "beta/sine.flac");
        world
            .player
            .reconnect(old.clone(), new.clone())
            .await
            .expect("reconnects");
        world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");

        let added = world
            .player
            .append(list, vec![old.clone()])
            .await
            .expect("appends");

        assert_eq!(world.entries(list), [(ids[0], new), (added[0], old)]);
    }

    #[tokio::test]
    async fn a_change_of_case_alone_can_be_reconnected() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let (old, new) = world.mv("alpha/sine.flac", "alpha/Sine.flac");

        world
            .player
            .reconnect(old, new.clone())
            .await
            .expect("reconnects");

        assert_eq!(world.entries(list), [(ids[0], new)]);
    }

    #[tokio::test]
    async fn the_next_track_is_played_from_where_it_moved_to() {
        let world = World::new();
        let first = world.put("alpha/sine.flac");
        let second = world.put("alpha/sine.mp3");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&first, &second]).await;
        world.player.play_entry(list, ids[0]).await.expect("plays");
        let (old, new) = world.mv("alpha/sine.mp3", "beta/sine.mp3");

        world
            .player
            .reconnect(old, new.clone())
            .await
            .expect("reconnects");
        world.observer.release();

        let mut playback = world.player.playback();
        let heard = timeout(
            PATIENCE,
            playback.wait_for(|state| match state {
                PlaybackState::Active { track, .. } => track.source.file() != Some(&first),
                _ => false,
            }),
        )
        .await
        .expect("the second track starts in time")
        .expect("the engine is running")
        .clone();
        let PlaybackState::Active { track, .. } = heard else {
            panic!("{heard:?}");
        };
        assert_eq!(track.source.file(), Some(new.as_path()));
    }

    /// What a refusal must leave alone.
    fn kept(world: &World, list: PlaylistId) -> (Vec<(EntryId, PathBuf)>, usize) {
        (
            world.entries(list),
            world.player.library().borrow().tracks().len(),
        )
    }

    #[tokio::test]
    async fn a_reconnect_is_refused_and_changes_nothing() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        let other = world.put("beta/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, _) = world.playlist("mine", &[&old]).await;
        let before = kept(&world, list);

        let still_there = world.player.reconnect(old.clone(), other.clone()).await;
        let same = world.player.reconnect(old.clone(), old.clone()).await;
        fs_err::remove_file(&old).expect("removed");
        let unknown = world
            .player
            .reconnect(world.path("alpha/never.flac"), other)
            .await;
        let unreadable = world
            .player
            .reconnect(old, world.path("beta/gone.flac"))
            .await;

        for (refused, why) in [
            (still_there, "there is still a file at"),
            (same, "there is still a file at"),
            (unknown, "the library has no track at"),
            (unreadable, "cannot read"),
        ] {
            let Err(PlayerError::Library(error)) = refused else {
                panic!("{why}: {refused:?}");
            };
            assert!(error.to_string().starts_with(why), "{error}");
        }
        assert_eq!(kept(&world, list), before);
    }

    #[tokio::test]
    async fn a_scan_after_a_folder_is_renamed_keeps_its_tracks_everywhere() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let auto = world.autoplaylist("auto", "sine").await;
        let in_auto = world.entries(auto)[0].0;
        world
            .player
            .enqueue(auto, vec![in_auto], None)
            .await
            .expect("queued");
        world.player.play_entry(list, ids[0]).await.expect("plays");
        let new = world.path("beta/sine.flac");
        fs_err::rename(world.path("alpha"), world.path("beta")).expect("renamed");

        let report = world.player.scan(world.music()).await.expect("scans");

        assert_eq!((report.added, report.missing, report.moved), (0, 0, 1));
        world
            .until("the new path", |state| {
                state.playlists.iter().all(|list| {
                    list.entries()
                        .iter()
                        .all(|entry| entry.track.source == Source::File(new.clone()))
                })
            })
            .await;
        assert_eq!(world.entries(list), [(ids[0], new.clone())]);
        assert_eq!(world.entries(auto), [(in_auto, new)]);
        assert_eq!(world.state().queue.len(), 1);
        assert_eq!(
            world.state().queue[0].item.entry().expect("an entry").entry,
            in_auto
        );
        assert_eq!(
            world.state().current.and_then(|at| Some(at.entry()?.entry)),
            Some(ids[0])
        );
    }

    #[tokio::test]
    async fn adding_a_moved_file_before_a_scan_reconnects_its_track() {
        let world = World::new();
        let old = world.put("alpha/sine.flac");
        world.player.scan(world.music()).await.expect("scans");
        let (list, ids) = world.playlist("mine", &[&old]).await;
        let (_, new) = world.mv("alpha/sine.flac", "beta/sine.flac");

        let (other, other_ids) = world.playlist("other", &[&new]).await;

        world
            .until("the new path", |state| {
                state.playlists[0].entries()[0].track.source == Source::File(new.clone())
            })
            .await;
        assert_eq!(world.entries(list), [(ids[0], new.clone())]);
        assert_eq!(world.entries(other), [(other_ids[0], new)]);
        assert_eq!(world.player.library().borrow().tracks().len(), 1);
    }
}
