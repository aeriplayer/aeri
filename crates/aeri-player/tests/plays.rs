//! What is counted as a play, heard through `FakeSink` and read back from the library.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use aeri_core::{PlaybackState, Source, Track};
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_player::{PlaybackOrder, Player, PlayerState, PlaylistId, Query, Seek};
    use tempfile::TempDir;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);
    /// The frames in each fixture at 44.1 kHz: a second of audio.
    const SECOND: u64 = 44_100;

    /// A player over a temporary database, with a playlist of one-second tracks, each in a
    /// folder of its own.
    struct World {
        directory: TempDir,
        player: Player,
        observer: FakeSinkObserver,
        list: PlaylistId,
    }

    fn open(database: &Path) -> (Player, FakeSinkObserver) {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        let observer = sink.observer();
        observer.hold();
        let player = Player::with_fake_sink(sink, 1, database).expect("the player opens");
        (player, observer)
    }

    impl World {
        async fn new(names: &[&str]) -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            let music = directory.path().join("music");
            fs_err::create_dir(&music).expect("a directory");
            for (at, name) in names.iter().enumerate() {
                let folder = music.join(at.to_string());
                fs_err::create_dir_all(&folder).expect("a directory");
                let from = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../aeri-decode/tests/fixtures")
                    .join(name);
                fs_err::copy(from, folder.join(name)).expect("the fixture is copied");
            }
            let (player, observer) = open(&directory.path().join("library.db"));
            player.scan(music.clone()).await.expect("scans");
            let list = player
                .create_playlist("all".to_owned())
                .await
                .expect("creates");
            let files: Vec<PathBuf> = names
                .iter()
                .enumerate()
                .map(|(at, name)| music.join(at.to_string()).join(name))
                .collect();
            player.append(list, files).await.expect("appends");
            Self {
                directory,
                player,
                observer,
                list,
            }
        }

        /// Quits and starts again, which stores every play first.
        fn reopened(self) -> Self {
            let Self {
                directory,
                player,
                list,
                ..
            } = self;
            drop(player);
            let (player, observer) = open(&directory.path().join("library.db"));
            Self {
                directory,
                player,
                observer,
                list,
            }
        }

        /// The play count of each track of the playlist, in order, after a restart.
        fn counts(self) -> Vec<u64> {
            let world = self.reopened();
            counts(&world.player.subscribe().borrow(), world.list)
        }

        /// Lets the device play until `millis` of the current track have been heard.
        async fn hear(&self, millis: u64) {
            self.observer.allow(SECOND * millis / 1_000);
            self.reach(Duration::from_millis(millis)).await;
        }

        async fn reach(&self, at: Duration) {
            let mut playback = self.player.playback();
            timeout(
                PATIENCE,
                playback.wait_for(|state| {
                    matches!(state, PlaybackState::Active { position, .. } if *position >= at)
                }),
            )
            .await
            .expect("that much is heard")
            .expect("the engine is running");
        }

        async fn until_stopped(&self) {
            let mut playback = self.player.playback();
            timeout(
                PATIENCE,
                playback.wait_for(|state| *state == PlaybackState::Stopped),
            )
            .await
            .expect("playback stops")
            .expect("the engine is running");
        }

        async fn until(&self, what: &str, condition: impl FnMut(&PlayerState) -> bool) {
            let mut state = self.player.subscribe();
            timeout(PATIENCE, state.wait_for(condition))
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
                .expect("the player is running");
        }
    }

    fn counts(state: &PlayerState, list: PlaylistId) -> Vec<u64> {
        state
            .playlists
            .iter()
            .find(|playlist| playlist.id() == list)
            .map_or_default(|playlist| {
                playlist
                    .entries()
                    .iter()
                    .map(|entry| entry.track.play_count())
                    .collect()
            })
    }

    /// The folder of a track, which says which track of the world it is.
    fn folder(track: &Track) -> Option<String> {
        let Source::File(path) = &track.source else {
            return None;
        };
        Some(path.parent()?.file_name()?.to_string_lossy().into_owned())
    }

    /// The folder of the track playing.
    fn playing(state: &PlayerState) -> Option<String> {
        let current = state.current.as_ref()?.entry()?;
        let playlist = state
            .playlists
            .iter()
            .find(|p| p.id() == current.playlist)?;
        let entry = playlist.entries().iter().find(|e| e.id == current.entry)?;
        folder(&entry.track)
    }

    #[tokio::test]
    async fn a_track_played_through_counts_once() {
        let world = World::new(&["sine.flac"]).await;
        world.player.play().await.expect("plays");

        world.observer.release();
        world.until_stopped().await;

        assert_eq!(world.counts(), [1]);
    }

    #[tokio::test]
    async fn a_track_skipped_or_stopped_counts_once_half_of_it_was_heard() {
        for (millis, count) in [(600, 1), (400, 0)] {
            let world = World::new(&["sine.flac", "sine.flac"]).await;
            world.player.play().await.expect("plays");
            world.hear(millis).await;
            world.player.next().await.expect("skips");
            world.hear(millis).await;
            world.player.stop().await.expect("stops");

            assert_eq!(world.counts(), [count, count], "after {millis} ms of each");
        }
    }

    #[tokio::test]
    async fn pausing_and_seeking_ahead_add_nothing() {
        let world = World::new(&["sine.flac"]).await;
        world.player.play().await.expect("plays");
        world.hear(200).await;
        world.player.toggle_pause().await.expect("pauses");
        world.observer.release();
        // A span in which a device that had not paused would have played to the end.
        tokio::time::sleep(Duration::from_millis(50)).await;
        world.observer.hold();
        world.player.toggle_pause().await.expect("resumes");

        world
            .player
            .seek(Seek::To(Duration::from_millis(900)))
            .await
            .expect("seeks");
        world.observer.release();
        world.until_stopped().await;

        assert_eq!(world.counts(), [0]);
    }

    #[tokio::test]
    async fn repeating_a_track_counts_each_pass() {
        let world = World::new(&["sine.flac"]).await;
        world
            .player
            .set_order(PlaybackOrder::RepeatTrack)
            .await
            .expect("sets the order");
        world.player.play().await.expect("plays");

        world.observer.allow(2 * SECOND + SECOND * 6 / 10);
        world
            .until("the third pass", |state| counts(state, world.list) == [2])
            .await;
        world.reach(Duration::from_millis(600)).await;
        world.player.stop().await.expect("stops");

        assert_eq!(world.counts(), [3]);
    }

    #[tokio::test]
    async fn a_gapless_change_and_a_change_of_format_both_count() {
        let world = World::new(&["sine.flac", "sine.mp3", "sine-48k.flac"]).await;
        world.player.play().await.expect("plays");

        world.observer.release();
        world
            .until("three plays", |state| {
                counts(state, world.list) == [1, 1, 1]
            })
            .await;

        assert_eq!(world.counts(), [1, 1, 1]);
    }

    #[tokio::test]
    async fn quitting_counts_what_was_heard() {
        for (millis, count) in [(600, 1), (400, 0)] {
            let world = World::new(&["sine.flac"]).await;
            world.player.play().await.expect("plays");
            world.hear(millis).await;

            assert_eq!(world.counts(), [count], "after {millis} ms");
        }
    }

    #[tokio::test]
    async fn a_file_outside_the_library_counts_too() {
        let world = World::new(&[]).await;
        let file = world.directory.path().join("sine.flac");
        let from =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../aeri-decode/tests/fixtures/sine.flac");
        fs_err::copy(from, &file).expect("the fixture is copied");
        world
            .player
            .append(world.list, vec![file])
            .await
            .expect("appends");
        let world = world.reopened();
        world
            .player
            .set_active(world.list)
            .await
            .expect("activates");
        world.player.play().await.expect("plays");
        world.hear(600).await;
        world.player.stop().await.expect("stops");
        world
            .until("the play", |state| counts(state, world.list) == [1])
            .await;

        assert_eq!(world.counts(), [1]);
    }

    #[tokio::test]
    async fn an_output_failure_counts_what_was_heard() {
        let world = World::new(&["sine.flac"]).await;
        world.player.play().await.expect("plays");
        world.hear(600).await;

        world.observer.lose();
        world.until_stopped().await;

        assert_eq!(world.counts(), [1]);
    }

    /// Plays the autoplaylist of `query` over three tracks from its first entry, one track at
    /// a time. Says the order it lists them in before any play, which is the order a scan found
    /// them in and so differs between systems, and the tracks heard, up to the first `most`.
    async fn heard_in(query: &str, most: usize) -> (Vec<String>, Vec<String>) {
        let world = World::new(&["sine.flac", "sine.flac", "sine.flac"]).await;
        let query = Query::parse(query, &world.player.fallbacks()).expect("parses");
        let list = world
            .player
            .create_autoplaylist("auto".to_owned(), query)
            .await
            .expect("creates");
        let listed: Vec<String> = world
            .player
            .subscribe()
            .borrow()
            .playlists
            .iter()
            .find(|playlist| playlist.id() == list)
            .expect("it is there")
            .entries()
            .iter()
            .filter_map(|entry| folder(&entry.track))
            .collect();
        assert_eq!(listed.len(), 3);
        world.player.set_active(list).await.expect("activates");
        world.player.play().await.expect("plays");
        let mut heard = vec![playing(&world.player.subscribe().borrow()).expect("playing")];
        // A second and a little, so that each step ends early in the next track.
        world.observer.allow(SECOND + 2_000);
        let mut playback = world.player.playback();
        while heard.len() < most {
            let before = heard.last().cloned();
            let mut state = world.player.subscribe();
            let next = timeout(PATIENCE, async {
                tokio::select! {
                    found = state.wait_for(|state| playing(state) != before) => {
                        playing(&found.expect("the player is running"))
                    }
                    stopped = playback.wait_for(|state| *state == PlaybackState::Stopped) => {
                        stopped.expect("the engine is running");
                        None
                    }
                }
            })
            .await
            .expect("another track, or the end");
            let Some(next) = next else { break };
            heard.push(next);
            // The play of the track before reorders the list; let that arrive.
            tokio::time::sleep(Duration::from_millis(100)).await;
            world.observer.allow(SECOND);
        }
        (listed, heard)
    }

    #[tokio::test]
    async fn an_autoplaylist_of_the_unplayed_plays_each_once_in_order() {
        let (listed, heard) = heard_in("play_count:=0", 6).await;
        assert_eq!(heard, listed);
    }

    #[tokio::test]
    async fn an_autoplaylist_with_the_most_played_first_plays_each_once_in_order() {
        let (listed, heard) = heard_in("sort:-play_count", 6).await;
        assert_eq!(heard, listed);
    }

    #[tokio::test]
    async fn an_autoplaylist_with_the_last_played_first_plays_each_once_in_order() {
        let (listed, heard) = heard_in("sort:-last_played", 6).await;
        assert_eq!(heard, listed);
    }

    #[tokio::test]
    async fn an_autoplaylist_with_the_least_played_first_plays_each_once_then_goes_round() {
        let (listed, heard) = heard_in("sort:play_count", 3).await;
        assert_eq!(heard, listed);
    }
}
