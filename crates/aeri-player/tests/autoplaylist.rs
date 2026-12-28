//! Playlists over a scanned library: autoplaylists, whose entries are a query's result, and how
//! ordinary ones take the tags the library reads again.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use aeri_core::Source;
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_library::{Edit, Library, LibraryEvent};
    use aeri_player::{EntryId, Player, PlayerError, PlayerState, PlaylistId, Query};
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    /// A player over a temporary database, and a music directory it can scan. Files are named
    /// as the fake decoder knows them, and told apart by the directory they are in.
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

        /// Closes the player and opens another over the same database.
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
            self.directory.path().join("music")
        }

        fn put(&self, folder: &str, name: &str) -> PathBuf {
            let from = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures")
                .join(
                    if Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
                    {
                        "no-tags.mp3"
                    } else {
                        "no-tags.flac"
                    },
                );
            let folder = self.music().join(folder);
            fs_err::create_dir_all(&folder).expect("a directory");
            let to = folder.join(name);
            fs_err::copy(from, &to).expect("the fixture is copied");
            to
        }

        async fn scan(&self) {
            self.player.scan(self.music()).await.expect("scans");
        }

        fn query(&self, source: &str) -> Query {
            Query::parse(source, &self.player.fallbacks()).expect("the query parses")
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

        /// The playlist's files as `folder/name`, in order.
        fn files(&self, playlist: PlaylistId) -> Vec<String> {
            files(&self.state(), playlist)
        }
    }

    fn files(state: &PlayerState, playlist: PlaylistId) -> Vec<String> {
        state
            .playlists
            .iter()
            .find(|list| list.id() == playlist)
            .map_or_default(|list| {
                list.entries()
                    .iter()
                    .map(|entry| match &entry.track.source {
                        Source::File(path) => {
                            let folder = path.parent().and_then(Path::file_name);
                            format!(
                                "{}/{}",
                                folder.and_then(|name| name.to_str()).unwrap_or("?"),
                                path.file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or("?")
                            )
                        }
                        other => format!("{other:?}"),
                    })
                    .collect()
            })
    }

    fn entry_ids(state: &PlayerState, playlist: PlaylistId) -> Vec<EntryId> {
        state
            .playlists
            .iter()
            .find(|list| list.id() == playlist)
            .map_or_default(|list| list.entries().iter().map(|entry| entry.id).collect())
    }

    fn titles(state: &PlayerState, playlist: PlaylistId) -> Vec<Option<String>> {
        state
            .playlists
            .iter()
            .find(|list| list.id() == playlist)
            .map_or_default(|list| {
                list.entries()
                    .iter()
                    .map(|entry| entry.track.tags.title().map(str::to_owned))
                    .collect()
            })
    }

    async fn scanned_world() -> World {
        let world = World::new();
        world.put("alpha", "sine.flac");
        world.put("alpha", "sine.mp3");
        world.put("beta", "sine.flac");
        world.scan().await;
        world
    }

    #[tokio::test]
    async fn an_autoplaylist_is_filled_with_the_matches_in_query_order_when_it_is_created() {
        let world = scanned_world().await;

        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha sort:-path"))
            .await
            .expect("creates");

        assert_eq!(world.files(list), ["alpha/sine.mp3", "alpha/sine.flac"]);
        let state = world.state();
        let playlist = &state.playlists[0];
        assert!(playlist.is_autoplaylist());
        assert_eq!(playlist.query_source(), Some("alpha sort:-path"));
    }

    #[tokio::test]
    async fn an_ordinary_playlist_has_no_query() {
        let world = World::new();

        world
            .player
            .create_playlist("plain".to_owned())
            .await
            .expect("creates");

        let state = world.state();
        assert!(!state.playlists[0].is_autoplaylist());
        assert_eq!(state.playlists[0].query_source(), None);
    }

    #[tokio::test]
    async fn an_autoplaylist_follows_a_scan_that_adds_and_removes_matching_files() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha sort:path"))
            .await
            .expect("creates");
        let before = entry_ids(&world.state(), list);
        assert_eq!(before.len(), 2);

        world.put("alpha", "sine-48k.flac");
        fs_err::remove_file(world.music().join("alpha").join("sine.flac")).expect("removed");
        world.scan().await;

        world
            .until("the autoplaylist to follow the scan", |state| {
                files(state, list) == ["alpha/sine-48k.flac", "alpha/sine.mp3"]
            })
            .await;
        let after = entry_ids(&world.state(), list);
        assert_eq!(
            after[1], before[1],
            "the entry that still matches keeps its id"
        );
        assert!(!before.contains(&after[0]), "the new file has a new entry");
    }

    #[tokio::test]
    async fn an_entry_that_still_matches_keeps_its_id_when_the_order_changes() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha sort:path"))
            .await
            .expect("creates");
        let before = entry_ids(&world.state(), list);

        world
            .player
            .set_query(list, world.query("alpha sort:-path"))
            .await
            .expect("changes the query");

        let after = entry_ids(&world.state(), list);
        assert_eq!(after, [before[1], before[0]]);
    }

    #[tokio::test]
    async fn a_new_query_replaces_the_entries_that_no_longer_match() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("some".to_owned(), world.query("alpha"))
            .await
            .expect("creates");

        world
            .player
            .set_query(list, world.query("sine -alpha"))
            .await
            .expect("changes the query");

        assert_eq!(world.files(list), ["beta/sine.flac"]);
        assert_eq!(
            world.state().playlists[0].query_source(),
            Some("sine -alpha")
        );
    }

    #[tokio::test]
    async fn an_autoplaylist_keeps_its_entries_ids_and_query_across_a_restart() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha sort:-path"))
            .await
            .expect("creates");
        let before = entry_ids(&world.state(), list);

        let world = world.reopened();

        let state = world.state();
        assert_eq!(entry_ids(&state, list), before);
        assert_eq!(state.playlists[0].query_source(), Some("alpha sort:-path"));
        assert!(state.playlists[0].is_autoplaylist());
    }

    #[tokio::test]
    async fn the_entries_of_an_autoplaylist_cannot_be_edited_by_hand() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha"))
            .await
            .expect("creates");
        let entries = entry_ids(&world.state(), list);
        let file = world.music().join("beta").join("sine.flac");

        assert!(matches!(
            world
                .player
                .insert_before(list, Some(entries[0]), vec![file.clone()])
                .await,
            Err(PlayerError::ReadOnly(id)) if id == list
        ));
        assert!(matches!(
            world.player.append(list, vec![file]).await,
            Err(PlayerError::ReadOnly(id)) if id == list
        ));
        assert!(matches!(
            world.player.remove(list, vec![entries[0]]).await,
            Err(PlayerError::ReadOnly(id)) if id == list
        ));
        assert!(matches!(
            world
                .player
                .move_before(list, entries[1], Some(entries[0]))
                .await,
            Err(PlayerError::ReadOnly(id)) if id == list
        ));
        assert!(matches!(
            world
                .player
                .move_entries_before(list, vec![entries[1]], Some(entries[0]))
                .await,
            Err(PlayerError::ReadOnly(id)) if id == list
        ));
        let key = aeri_script::Key::parse("title", &world.player.fallbacks()).expect("a key");
        assert!(matches!(
            world
                .player
                .sort(
                    list,
                    vec![aeri_script::SortKey::new(
                        key,
                        aeri_script::Direction::Descending
                    )]
                )
                .await,
            Err(PlayerError::ReadOnly(id)) if id == list
        ));
        assert_eq!(entry_ids(&world.state(), list), entries);
    }

    #[tokio::test]
    async fn only_an_autoplaylist_has_a_query_to_change() {
        let world = scanned_world().await;
        let plain = world
            .player
            .create_playlist("plain".to_owned())
            .await
            .expect("creates");

        assert!(matches!(
            world.player.set_query(plain, world.query("alpha")).await,
            Err(PlayerError::NotAnAutoplaylist(id)) if id == plain
        ));
    }

    #[tokio::test]
    async fn the_playing_entry_survives_a_refresh_that_keeps_it() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha sort:path"))
            .await
            .expect("creates");
        let entries = entry_ids(&world.state(), list);
        world
            .player
            .play_entry(list, entries[1])
            .await
            .expect("starts the second entry");
        let playing = world.state().current;

        world.put("alpha", "sine-rg.flac");
        world.scan().await;
        world
            .until("the new file to appear", |state| {
                files(state, list).len() == 3
            })
            .await;

        assert_eq!(world.state().current, playing);
        assert_eq!(
            world
                .state()
                .current
                .and_then(|item| Some(item.entry()?.entry)),
            Some(entries[1])
        );
        drop(world.observer);
    }

    #[tokio::test]
    async fn a_refresh_that_removes_the_queued_entry_takes_it_out_of_the_queue() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha"))
            .await
            .expect("creates");
        let entries = entry_ids(&world.state(), list);
        world
            .player
            .enqueue(list, vec![entries[0]], None)
            .await
            .expect("queues");
        assert_eq!(world.state().queue.len(), 1);

        world
            .player
            .set_query(list, world.query("beta"))
            .await
            .expect("changes the query");

        assert!(world.state().queue.is_empty());
    }

    #[tokio::test]
    async fn a_stored_query_that_no_longer_parses_keeps_its_playlist_and_entries() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha"))
            .await
            .expect("creates");
        let before = entry_ids(&world.state(), list);
        let database = world.directory.path().join("library.db");
        let World {
            directory, player, ..
        } = world;
        drop(player);
        let library = Library::open(
            &database,
            tokio::sync::mpsc::unbounded_channel::<LibraryEvent>().0,
        )
        .expect("the library opens");
        library
            .edit(Edit::SetQuery {
                playlist: list.get(),
                query: Some("alpha (".to_owned()),
            })
            .expect("queued");
        drop(library);

        let (player, _observer) = World::open(&directory);

        let state = player.subscribe().borrow().clone();
        assert_eq!(entry_ids(&state, list), before);
        assert!(state.playlists[0].is_autoplaylist());
        assert_eq!(state.playlists[0].query_source(), Some("alpha ("));
    }

    #[tokio::test]
    async fn a_refresh_is_stored_as_the_removals_additions_and_order_it_made() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("alpha".to_owned(), world.query("alpha sort:path"))
            .await
            .expect("creates");
        world.put("alpha", "sine-48k.flac");
        fs_err::remove_file(world.music().join("alpha").join("sine.flac")).expect("removed");
        world.scan().await;
        world
            .until("the autoplaylist to follow the scan", |state| {
                files(state, list) == ["alpha/sine-48k.flac", "alpha/sine.mp3"]
            })
            .await;
        let expected = entry_ids(&world.state(), list);
        let database = world.directory.path().join("library.db");
        let World { player, .. } = world;
        drop(player);

        let library = Library::open(
            &database,
            tokio::sync::mpsc::unbounded_channel::<LibraryEvent>().0,
        )
        .expect("the library opens");
        let stored = library.session().expect("loads");

        let ids: Vec<u64> = stored.playlists[0].entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, expected.iter().map(|id| id.get()).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn two_queries_set_at_once_leave_the_playlist_with_the_second() {
        let world = scanned_world().await;
        let list = world
            .player
            .create_autoplaylist("both".to_owned(), world.query("alpha"))
            .await
            .expect("creates");

        let (first, second) = tokio::join!(
            world.player.set_query(list, world.query("beta")),
            world.player.set_query(list, world.query("alpha sort:path")),
        );

        first.expect("the first is answered");
        second.expect("the second is answered");
        assert_eq!(world.files(list), ["alpha/sine.flac", "alpha/sine.mp3"]);
        assert_eq!(
            world.state().playlists[0].query_source(),
            Some("alpha sort:path")
        );
    }

    #[tokio::test]
    async fn an_entry_of_an_ordinary_playlist_shows_the_tags_a_scan_reads_again() {
        let world = World::new();
        // The path a scan stores: macOS reaches the temporary directory through a symlink.
        let file =
            fs_err::canonicalize(world.put("alpha", "sine.flac")).expect("the file is there");
        world.scan().await;
        let list = world
            .player
            .create_playlist("plain".to_owned())
            .await
            .expect("creates");
        world
            .player
            .append(list, vec![file.clone()])
            .await
            .expect("appends");
        let before = entry_ids(&world.state(), list);
        assert_eq!(titles(&world.state(), list), [None]);

        let tagged = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/cover-embedded.flac");
        fs_err::copy(tagged, &file).expect("the file is replaced");
        world.scan().await;

        world
            .until("the entry to take the new title", |state| {
                titles(state, list) == [Some("Covered".to_owned())]
            })
            .await;
        assert_eq!(entry_ids(&world.state(), list), before);
    }

    #[tokio::test]
    async fn an_entry_added_through_a_symlinked_directory_is_the_scanned_track() {
        let world = World::new();
        let file = world.put("alpha", "sine.flac");
        let link = world.directory.path().join("link");
        fs_err::os::unix::fs::symlink(world.music(), &link).expect("linked");
        world.scan().await;
        let list = world
            .player
            .create_playlist("plain".to_owned())
            .await
            .expect("creates");
        world
            .player
            .append(list, vec![link.join("alpha").join("sine.flac")])
            .await
            .expect("appends");

        let tagged = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/cover-embedded.flac");
        fs_err::copy(tagged, &file).expect("the file is replaced");
        world.scan().await;

        world
            .until("the entry to take the new title", |state| {
                titles(state, list) == [Some("Covered".to_owned())]
            })
            .await;
    }
}
