//! The player against the real engine over a fake sink. The tests decide
//! when the fake device plays (`hold`, `allow`, `release`), so no outcome depends on how fast
//! the threads run.

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::num::NonZeroUsize;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use aeri_core::{
        FieldName, PlaybackState, ReplayGainMode, Source, Tags, Track, Transport, Volume,
    };
    use aeri_engine::{EngineError, FakeSink, FakeSinkObserver, SinkCall};
    use aeri_player::{
        EntryId, Item, PlaybackOrder, Player, PlayerError, PlayerState, PlaylistId, Position,
        QueueId, Seek, Sequence,
    };
    use tokio::sync::watch;
    use tokio::time::timeout;

    const FRAMES: u64 = 44_100;
    const CAPACITY: usize = 4_096;
    const PATIENCE: Duration = Duration::from_secs(10);
    const SEED: u64 = 42;

    fn track(file: &str, title: &str) -> Arc<Track> {
        let path = PathBuf::from(file);
        Arc::new(Track {
            tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from(title.to_owned()))]),
            ..Track::new(Source::File(path))
        })
    }

    fn good(title: &str) -> Arc<Track> {
        track("sine.flac", title)
    }

    fn missing(title: &str) -> Arc<Track> {
        track("missing.flac", title)
    }

    struct Rig {
        _database: tempfile::TempDir,
        player: Player,
        observer: FakeSinkObserver,
        state: watch::Receiver<PlayerState>,
        playback: watch::Receiver<PlaybackState>,
        list: PlaylistId,
        ids: Vec<EntryId>,
    }

    impl Rig {
        fn at(&self, index: usize) -> Item {
            Item::Entry(Position {
                playlist: self.list,
                entry: self.ids[index],
            })
        }

        async fn current_is(&mut self, index: usize) -> PlayerState {
            let wanted = Some(self.at(index));
            until_state(&mut self.state, &format!("entry {index} to play"), |s| {
                s.current == wanted
            })
            .await
        }

        async fn stopped(&mut self) {
            until_state(&mut self.state, "no current entry", |s| s.current.is_none()).await;
            until_playback(&mut self.playback, "stopped", |s| {
                matches!(s, PlaybackState::Stopped)
            })
            .await;
        }
    }

    async fn rig(tracks: Vec<Arc<Track>>) -> Rig {
        let sink = FakeSink::new(NonZeroUsize::new(CAPACITY).expect("non-zero"));
        let observer = sink.observer();
        observer.hold();
        let database = tempfile::tempdir().expect("the temporary directory is created");
        let player = Player::with_fake_sink(sink, SEED, &database.path().join("library.db"))
            .expect("the threads start");
        let state = player.subscribe();
        let playback = player.playback();
        let list = player
            .create_playlist("list".to_owned())
            .await
            .expect("the player is running");
        let ids = player
            .append_tracks(list, tracks)
            .await
            .expect("the playlist exists");
        Rig {
            _database: database,
            player,
            observer,
            state,
            playback,
            list,
            ids,
        }
    }

    async fn until_state(
        state: &mut watch::Receiver<PlayerState>,
        what: &str,
        condition: impl FnMut(&PlayerState) -> bool,
    ) -> PlayerState {
        let found = match timeout(PATIENCE, state.wait_for(condition)).await {
            Ok(Ok(found)) => Some(found.clone()),
            Ok(Err(_)) => panic!("the player exited while waiting for {what}"),
            Err(_) => None,
        };
        found.unwrap_or_else(|| {
            panic!(
                "timed out waiting for {what}; current is {:?}",
                state.borrow().current
            )
        })
    }

    async fn until_playback(
        state: &mut watch::Receiver<PlaybackState>,
        what: &str,
        condition: impl FnMut(&PlaybackState) -> bool,
    ) -> PlaybackState {
        let found = match timeout(PATIENCE, state.wait_for(condition)).await {
            Ok(Ok(found)) => Some(found.clone()),
            Ok(Err(_)) => panic!("the engine exited while waiting for {what}"),
            Err(_) => None,
        };
        found.unwrap_or_else(|| {
            panic!(
                "timed out waiting for {what}; playback is {:?}",
                *state.borrow()
            )
        })
    }

    fn transport(state: &PlaybackState) -> Option<Transport> {
        match state {
            PlaybackState::Active { transport, .. } => Some(*transport),
            _ => None,
        }
    }

    fn position(state: &PlaybackState) -> Option<Duration> {
        match state {
            PlaybackState::Active { position, .. } => Some(*position),
            _ => None,
        }
    }

    fn configures(observer: &FakeSinkObserver) -> usize {
        observer
            .calls()
            .iter()
            .filter(|call| matches!(call, SinkCall::Configure { .. }))
            .count()
    }

    /// A restart (`engine.play`) flushes the output; a gapless change does not.
    fn flushes(observer: &FakeSinkObserver) -> usize {
        observer
            .calls()
            .iter()
            .filter(|call| matches!(call, SinkCall::Flush))
            .count()
    }

    fn frames(observer: &FakeSinkObserver) -> u64 {
        observer.played().len() as u64 / 2
    }

    // ---- 1: gapless across a playlist ----

    #[tokio::test]
    async fn three_same_spec_tracks_play_gaplessly_in_order_then_stop() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;

        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        rig.observer.allow(FRAMES + 500);
        rig.current_is(1).await;
        rig.observer.allow(FRAMES);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(configures(&rig.observer), 1);
        assert_eq!(
            flushes(&rig.observer),
            0,
            "a track restarted instead of following"
        );
        assert_eq!(frames(&rig.observer), 3 * FRAMES);
    }

    // ---- 2: the orders ----

    #[tokio::test]
    async fn repeat_track_plays_the_same_entry_again_and_again() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .set_order(PlaybackOrder::RepeatTrack)
            .await
            .expect("the player is running");

        rig.player.play().await.expect("the fixture plays");
        let third_pass = 2 * FRAMES + 1_000;
        rig.observer.allow(third_pass);
        // Every pass looks the same in the playback state, so count what the output played.
        until_playback(&mut rig.playback, "the third pass", |_| {
            frames(&rig.observer) >= third_pass
        })
        .await;

        assert_eq!(rig.state.borrow().current, Some(rig.at(0)));
        assert_eq!(frames(&rig.observer), third_pass);
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn repeat_playlist_goes_back_to_the_first_entry_after_the_last() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player
            .set_order(PlaybackOrder::RepeatPlaylist)
            .await
            .expect("the player is running");

        rig.player.play().await.expect("the fixture plays");
        rig.observer.allow(FRAMES + 500);
        rig.current_is(1).await;
        rig.observer.allow(FRAMES);
        rig.current_is(0).await;

        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn shuffle_plays_the_order_a_sequence_with_the_same_seed_gives() {
        let mut model = Sequence::new(SEED);
        let list = model.create_playlist("list".to_owned());
        let ids = model
            .append(list, vec![good("a"), good("b"), good("c"), good("d")])
            .expect("exists");
        model.set_order(PlaybackOrder::Shuffle);
        let expected: Vec<EntryId> = (0..4)
            .map(|_| {
                model
                    .advance()
                    .expect("shuffle never ends")
                    .item
                    .entry()
                    .expect("an entry")
                    .entry
            })
            .collect();

        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        assert_eq!(rig.ids, ids);
        rig.player
            .set_order(PlaybackOrder::Shuffle)
            .await
            .expect("the player is running");
        rig.player.play().await.expect("the fixture plays");

        for (index, entry) in expected.iter().enumerate() {
            let wanted = Some(Item::Entry(Position {
                playlist: rig.list,
                entry: *entry,
            }));
            until_state(&mut rig.state, "the next shuffled entry", |s| {
                s.current == wanted
            })
            .await;
            rig.observer
                .allow(FRAMES + if index == 0 { 500 } else { 0 });
        }
        rig.player.stop().await.expect("stop is answered");
    }

    // ---- 3: the queue ----

    #[tokio::test]
    async fn a_queued_entry_plays_second_and_then_the_order_resumes() {
        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[3]], None)
            .await
            .expect("the entry exists");
        assert_eq!(rig.state.borrow().queue.len(), 1);

        rig.observer.allow(FRAMES + 500);
        rig.current_is(3).await;
        assert_eq!(rig.state.borrow().queue.len(), 0);
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
        rig.observer.allow(FRAMES);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(
            flushes(&rig.observer),
            0,
            "a track restarted instead of following"
        );
        assert_eq!(frames(&rig.observer), 5 * FRAMES);
    }

    // ---- 4: stop after current ----

    fn loose(state: &PlayerState) -> Option<&str> {
        match &state.current {
            Some(Item::Track(track)) => track.tags.first("TITLE"),
            _ => None,
        }
    }

    #[tokio::test]
    async fn the_state_gives_the_track_of_an_entry() {
        let rig = rig(vec![good("a"), good("b")]).await;

        let state = rig.state.borrow().clone();
        let second = rig.at(1);
        let found = state.track(&second).expect("the entry is there");

        assert_eq!(found.tags.title(), Some("b"));
    }

    #[tokio::test]
    async fn a_queued_file_plays_next_and_then_the_order_resumes() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        rig.player
            .enqueue_tracks(vec![good("loose")], None)
            .await
            .expect("the player is running");

        rig.observer.allow(FRAMES + 500);
        let state = until_state(&mut rig.state, "the queued file", |s| {
            loose(s) == Some("loose")
        })
        .await;
        assert_eq!(state.queue.len(), 0);
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), 3 * FRAMES);
    }

    /// Playing `a`, the first of `a`, `b` and `c`, and then the queued file.
    async fn playing_a_queued_file_after_the_first() -> Rig {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        rig.player
            .enqueue_tracks(vec![good("loose")], None)
            .await
            .expect("the player is running");
        rig.player.next().await.expect("skips");
        assert_eq!(loose(&rig.state.borrow()), Some("loose"));
        rig
    }

    #[tokio::test]
    async fn previous_from_a_queued_file_goes_to_where_the_order_was() {
        let rig = playing_a_queued_file_after_the_first().await;

        rig.player.previous().await.expect("goes back");

        assert_eq!(rig.state.borrow().current, Some(rig.at(0)));
    }

    #[tokio::test]
    async fn skipping_a_queued_file_goes_on_from_where_the_order_was() {
        let rig = playing_a_queued_file_after_the_first().await;

        rig.player.next().await.expect("skips");

        assert_eq!(rig.state.borrow().current, Some(rig.at(1)));
    }

    #[tokio::test]
    async fn stop_after_current_stops_at_the_end_of_a_queued_file() {
        let mut rig = playing_a_queued_file_after_the_first().await;
        rig.player
            .set_stop_after_current(true)
            .await
            .expect("the player is running");

        rig.observer.release();
        rig.stopped().await;

        assert!(!rig.state.borrow().stop_after_current);
    }

    #[tokio::test]
    async fn a_queued_file_that_fails_is_skipped() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player
            .enqueue_tracks(vec![missing("gone"), good("loose")], None)
            .await
            .expect("the player is running");

        rig.player.play().await.expect("the next one plays");

        until_state(&mut rig.state, "the file after it", |s| {
            loose(s) == Some("loose")
        })
        .await;
    }

    #[tokio::test]
    async fn queued_files_play_with_no_playlist_at_all_past_one_that_fails() {
        let mut rig = rig(Vec::new()).await;
        rig.player
            .delete_playlist(rig.list)
            .await
            .expect("it exists");
        rig.player
            .enqueue_tracks(vec![missing("gone"), good("loose")], None)
            .await
            .expect("the player is running");

        rig.player.play().await.expect("the next one plays");

        until_state(&mut rig.state, "the file after it", |s| {
            loose(s) == Some("loose")
        })
        .await;
    }

    #[tokio::test]
    async fn stop_after_current_stops_at_the_end_of_the_track_and_the_flag_clears() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player.play().await.expect("the fixture plays");

        rig.player
            .set_stop_after_current(true)
            .await
            .expect("the player is running");
        assert!(rig.state.borrow().stop_after_current);
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), FRAMES);
        until_state(&mut rig.state, "the flag to clear", |s| {
            !s.stop_after_current
        })
        .await;
    }

    // ---- 5: removing the entry in the slot ----

    #[tokio::test]
    async fn removing_the_entry_in_the_slot_refills_it_with_the_one_after() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");

        rig.player
            .remove(rig.list, vec![rig.ids[1]])
            .await
            .expect("the entry exists");
        rig.observer.allow(FRAMES + 500);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(
            flushes(&rig.observer),
            0,
            "a track restarted instead of following"
        );
        assert_eq!(frames(&rig.observer), 2 * FRAMES);
    }

    #[tokio::test]
    async fn queuing_the_entry_that_is_next_anyway_plays_it_from_the_queue_and_then_from_the_order()
    {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player.play().await.expect("the fixture plays");

        rig.player
            .enqueue(rig.list, vec![rig.ids[1]], None)
            .await
            .expect("the entry exists");
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), 3 * FRAMES);
    }

    // ---- a seek back once the next track has been taken ----

    /// What is heard of the first track before the seek back.
    const BEFORE_SEEK: u64 = FRAMES - 1_000;

    /// Plays the first of `tracks` until the engine has taken the track after it and the
    /// first is still heard, then seeks back to its start. The device is left held.
    async fn sought_back(tracks: Vec<Arc<Track>>, queued: &[usize]) -> Rig {
        let mut rig = rig(tracks).await;
        rig.player.play().await.expect("the fixture plays");
        if !queued.is_empty() {
            let entries = queued.iter().map(|&index| rig.ids[index]).collect();
            rig.player
                .enqueue(rig.list, entries, None)
                .await
                .expect("the entries exist");
        }
        rig.observer.allow(BEFORE_SEEK);
        until_playback(&mut rig.playback, "nearly the end", |s| {
            position(s).is_some_and(|at| at >= Duration::from_millis(970))
        })
        .await;
        // The held device has room for more than is left of the first track, so the engine
        // goes on to take the next. Nothing says when it has, and it takes microseconds.
        tokio::time::sleep(Duration::from_millis(200)).await;
        rig.player
            .seek(Seek::To(Duration::ZERO))
            .await
            .expect("it seeks");
        rig
    }

    #[tokio::test]
    async fn stop_after_current_holds_after_a_seek_back_once_the_next_track_was_taken() {
        let mut rig = sought_back(vec![good("a"), good("b"), good("c")], &[2]).await;

        rig.player
            .set_stop_after_current(true)
            .await
            .expect("the player is running");
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), BEFORE_SEEK + FRAMES);
    }

    #[tokio::test]
    async fn a_taken_track_removed_after_a_seek_back_does_not_play() {
        let mut rig = sought_back(vec![good("a"), good("b"), good("c")], &[2]).await;

        rig.player
            .remove(rig.list, vec![rig.ids[2]])
            .await
            .expect("the entry exists");
        rig.observer.allow(FRAMES + 500);
        rig.current_is(1).await;
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), BEFORE_SEEK + 2 * FRAMES);
    }

    #[tokio::test]
    async fn a_track_queued_after_a_seek_back_comes_before_the_one_that_was_taken() {
        let mut rig = sought_back(vec![good("a"), good("b"), good("c")], &[]).await;

        rig.player
            .enqueue(rig.list, vec![rig.ids[2]], None)
            .await
            .expect("the entry exists");
        rig.observer.allow(FRAMES + 500);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;

        // Then the order goes on from where it was.
        assert_eq!(frames(&rig.observer), BEFORE_SEEK + 4 * FRAMES);
    }

    #[tokio::test]
    async fn an_order_set_after_a_seek_back_chooses_what_follows() {
        let mut rig = sought_back(vec![good("a"), good("b")], &[]).await;

        rig.player
            .set_order(PlaybackOrder::RepeatTrack)
            .await
            .expect("the player is running");
        // Into what follows the first track, where the device holds.
        rig.observer.allow(FRAMES + 500);
        let observer = rig.observer.clone();
        let state = until_playback(&mut rig.playback, "what follows", |s| {
            frames(&observer) == BEFORE_SEEK + FRAMES + 500
                && position(s).is_some_and(|at| {
                    (Duration::from_millis(1)..Duration::from_millis(20)).contains(&at)
                })
        })
        .await;

        assert!(
            matches!(&state, PlaybackState::Active { track, .. }
                if track.tags == good("a").tags),
            "{state:?}"
        );
    }

    #[tokio::test]
    async fn a_queued_track_put_back_by_a_seek_plays_once_and_the_order_resumes() {
        let mut rig = sought_back(vec![good("a"), good("b"), good("c")], &[2]).await;

        rig.observer.allow(FRAMES + 500);
        rig.current_is(2).await;
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
        rig.observer.release();
        rig.stopped().await;

        // a again, c from the queue, then b and c in the order.
        assert_eq!(frames(&rig.observer), BEFORE_SEEK + 4 * FRAMES);
        assert_eq!(flushes(&rig.observer), 1, "only the seek flushes");
    }

    // ---- 6: next and previous at the ends ----

    async fn playing(order: PlaybackOrder) -> Rig {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .set_order(order)
            .await
            .expect("the player is running");
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        rig
    }

    #[tokio::test]
    async fn default_order_has_no_entry_before_the_first_or_after_the_last() {
        let mut rig = playing(PlaybackOrder::Default).await;

        rig.player.previous().await.expect("nothing to do is fine");
        assert_eq!(rig.state.borrow().current, Some(rig.at(0)));
        rig.player.next().await.expect("next plays");
        rig.player.next().await.expect("next plays");
        rig.current_is(2).await;
        rig.player.next().await.expect("nothing to do is fine");
        assert_eq!(rig.state.borrow().current, Some(rig.at(2)));
        rig.player.previous().await.expect("previous plays");
        rig.current_is(1).await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn repeat_playlist_wraps_in_both_directions() {
        let mut rig = playing(PlaybackOrder::RepeatPlaylist).await;

        rig.player.previous().await.expect("previous plays");
        rig.current_is(2).await;
        rig.player.next().await.expect("next plays");
        rig.current_is(0).await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn repeat_track_skips_to_neighbors_but_does_not_wrap() {
        let mut rig = playing(PlaybackOrder::RepeatTrack).await;

        rig.player.previous().await.expect("nothing to do is fine");
        assert_eq!(rig.state.borrow().current, Some(rig.at(0)));
        rig.player.next().await.expect("next plays");
        rig.player.next().await.expect("next plays");
        rig.current_is(2).await;
        rig.player.next().await.expect("nothing to do is fine");
        assert_eq!(rig.state.borrow().current, Some(rig.at(2)));
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn shuffle_goes_back_within_the_pass_and_not_before_its_start() {
        let rig = playing(PlaybackOrder::Shuffle).await;
        let first = rig.state.borrow().current.clone().expect("playing");

        rig.player.previous().await.expect("nothing to do is fine");
        assert_eq!(rig.state.borrow().current, Some(first.clone()));
        rig.player.next().await.expect("next plays");
        let second = rig.state.borrow().current.clone().expect("playing");
        assert_ne!(first, second);
        rig.player.previous().await.expect("previous plays");
        assert_eq!(rig.state.borrow().current, Some(first.clone()));
        rig.player.stop().await.expect("stop is answered");
    }

    // ---- 7: skipping what cannot be played ----

    #[tokio::test]
    async fn a_missing_file_between_two_good_ones_is_skipped() {
        let mut rig = rig(vec![good("a"), missing("gone"), good("c")]).await;
        rig.player.play().await.expect("the first track plays");

        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), 2 * FRAMES);
        assert_eq!(configures(&rig.observer), 1);
        assert_eq!(
            flushes(&rig.observer),
            0,
            "the skip left a gap: the output was restarted"
        );
    }

    #[tokio::test]
    async fn a_missing_file_chosen_to_start_is_skipped_for_the_next() {
        let mut rig = rig(vec![missing("gone"), good("b")]).await;

        rig.player.play().await.expect("the second track plays");

        rig.current_is(1).await;
        rig.observer.release();
        rig.stopped().await;
        assert_eq!(frames(&rig.observer), FRAMES);
    }

    #[tokio::test]
    async fn a_playlist_of_only_missing_files_under_repeat_playlist_stops() {
        let rig = rig(vec![missing("one"), missing("two")]).await;
        rig.player
            .set_order(PlaybackOrder::RepeatPlaylist)
            .await
            .expect("the player is running");

        let result = timeout(PATIENCE, rig.player.play())
            .await
            .expect("it gave up instead of spinning");

        assert!(
            matches!(result, Err(PlayerError::CannotPlay { .. })),
            "{result:?}"
        );
        assert!(rig.state.borrow().current.is_none());
        assert!(matches!(*rig.playback.borrow(), PlaybackState::Stopped));
    }

    #[tokio::test]
    async fn failures_in_a_row_stop_a_repeating_playlist_that_loses_its_files_midway() {
        let mut rig = rig(vec![good("a"), missing("one"), missing("two")]).await;
        rig.player
            .set_order(PlaybackOrder::RepeatPlaylist)
            .await
            .expect("the player is running");
        rig.player.play().await.expect("the first track plays");

        rig.observer.allow(3 * FRAMES);
        rig.current_is(0).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(rig.state.borrow().current, Some(rig.at(0)));
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn a_player_over_the_fake_sink_does_not_fade() {
        let rig = rig(Vec::new()).await;

        assert_eq!(rig.player.fade(), Duration::ZERO);
    }

    #[tokio::test]
    async fn starting_from_stopped_plays_the_queue_first_and_uses_it_up() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player
            .enqueue(rig.list, vec![rig.ids[1]], None)
            .await
            .expect("it exists");

        rig.player.play().await.expect("the fixture plays");

        rig.current_is(1).await;
        assert_eq!(rig.state.borrow().queue.len(), 0);
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn exactly_as_many_failures_in_a_row_as_the_playlist_has_entries_stop_the_skipping() {
        let rig = rig(vec![missing("one"), missing("two")]).await;
        let other = rig
            .player
            .create_playlist("other".to_owned())
            .await
            .expect("it is created");
        let fine = rig
            .player
            .append_tracks(other, vec![good("fine")])
            .await
            .expect("it exists")[0];
        for entry in [rig.ids[0], rig.ids[1]] {
            rig.player
                .enqueue(rig.list, vec![entry], None)
                .await
                .expect("exists");
        }
        rig.player
            .enqueue(other, vec![fine], None)
            .await
            .expect("exists");

        let result = rig.player.play().await;

        assert!(
            matches!(result, Err(PlayerError::CannotPlay { .. })),
            "{result:?}"
        );
        assert!(rig.state.borrow().current.is_none());
        assert_eq!(
            rig.state.borrow().queue.len(),
            1,
            "the good entry was tried"
        );
        assert!(matches!(*rig.playback.borrow(), PlaybackState::Stopped));
    }

    #[tokio::test]
    async fn one_entry_and_one_file_queued_twice_have_places_of_their_own_that_keep_their_ids() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[2], rig.ids[2]], None)
            .await
            .expect("the entry exists");
        let loose = good("loose");
        rig.player
            .enqueue_tracks(vec![Arc::clone(&loose), loose], None)
            .await
            .expect("the player is running");
        let queued = Arc::clone(&rig.state.borrow().queue);
        let ids: HashSet<QueueId> = queued.iter().map(|queued| queued.id).collect();
        assert_eq!(ids.len(), 4, "{queued:?}");

        rig.observer.allow(FRAMES + 500);
        rig.current_is(2).await;

        assert_eq!(rig.state.borrow().queue[..], queued[1..]);
    }

    fn places(state: &watch::Receiver<PlayerState>) -> Vec<QueueId> {
        state
            .borrow()
            .queue
            .iter()
            .map(|queued| queued.id)
            .collect()
    }

    fn queued_entries(state: &watch::Receiver<PlayerState>) -> Vec<Item> {
        let state = state.borrow();
        state
            .queue
            .iter()
            .map(|queued| queued.item.clone())
            .collect()
    }

    #[tokio::test]
    async fn removing_one_of_two_equal_places_leaves_the_other_and_the_playlist() {
        let rig = rig(vec![good("a"), good("b")]).await;
        rig.player
            .enqueue(rig.list, vec![rig.ids[1], rig.ids[1]], None)
            .await
            .expect("it exists");
        let queued = places(&rig.state);

        rig.player
            .remove_queued(vec![queued[0]])
            .await
            .expect("the player is running");

        assert_eq!(places(&rig.state), queued[1..]);
        assert_eq!(rig.state.borrow().playlists[0].len(), 2);
    }

    #[tokio::test]
    async fn removing_the_front_of_the_queue_changes_what_follows_gaplessly() {
        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[3], rig.ids[2]], None)
            .await
            .expect("they exist");
        let front = places(&rig.state)[0];

        rig.player
            .remove_queued(vec![front])
            .await
            .expect("the player is running");
        rig.observer.allow(FRAMES + 500);

        rig.current_is(2).await;
        assert_eq!(flushes(&rig.observer), 0);
    }

    #[tokio::test]
    async fn a_place_that_has_gone_is_ignored_and_the_rest_are_removed() {
        let rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .enqueue(rig.list, rig.ids.clone(), None)
            .await
            .expect("they exist");
        let queued = places(&rig.state);
        rig.player
            .remove_queued(vec![queued[0]])
            .await
            .expect("the player is running");

        rig.player
            .remove_queued(vec![queued[0], queued[2]])
            .await
            .expect("the player is running");

        assert_eq!(queued_entries(&rig.state), [rig.at(1)]);
    }

    /// Playing `a`, the first of `a`, `b` and `c`, with `c` queued, taken by the engine and then
    /// removed, all before it is heard.
    async fn removed_once_taken() -> Rig {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[2]], None)
            .await
            .expect("it exists");
        let queued = places(&rig.state);
        heard(&mut rig, FRAMES - 100).await;
        until_state(&mut rig.state, "the queued one to be taken", |s| {
            s.queue.is_empty()
        })
        .await;
        rig.player
            .remove_queued(queued)
            .await
            .expect("the player is running");
        rig
    }

    #[tokio::test]
    async fn a_taken_track_that_is_removed_plays_once_and_the_order_stays_where_it_was() {
        let mut rig = removed_once_taken().await;

        rig.observer.allow(600);
        rig.current_is(2).await;
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
        rig.observer.release();
        rig.current_is(2).await;
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), 4 * FRAMES);
    }

    #[tokio::test]
    async fn a_taken_track_that_is_removed_does_not_come_back_when_playback_stops_first() {
        let rig = removed_once_taken().await;

        rig.player.stop().await.expect("stop is answered");

        assert_eq!(places(&rig.state), []);
    }

    fn queued_titles(state: &watch::Receiver<PlayerState>) -> Vec<String> {
        let state = state.borrow();
        state
            .queue
            .iter()
            .filter_map(|queued| state.track(&queued.item)?.tags.title().map(str::to_owned))
            .collect()
    }

    /// `a` and `b` queued, in that order, from a playlist of `a` to `e`.
    async fn two_queued() -> Rig {
        let rig = rig(["a", "b", "c", "d", "e"].map(good).to_vec()).await;
        rig.player
            .enqueue(rig.list, rig.ids[..2].to_vec(), None)
            .await
            .expect("they exist");
        rig
    }

    #[tokio::test]
    async fn entries_go_in_together_before_the_place_given() {
        let rig = two_queued().await;
        let second = places(&rig.state)[1];

        rig.player
            .enqueue(rig.list, rig.ids[2..4].to_vec(), Some(second))
            .await
            .expect("they exist");

        assert_eq!(queued_titles(&rig.state), ["a", "c", "d", "b"]);
    }

    #[tokio::test]
    async fn tracks_on_their_own_go_in_together_before_the_place_given() {
        let rig = two_queued().await;
        let first = places(&rig.state)[0];

        rig.player
            .enqueue_tracks(vec![good("y"), good("z")], Some(first))
            .await
            .expect("the player is running");

        assert_eq!(queued_titles(&rig.state), ["y", "z", "a", "b"]);
    }

    #[tokio::test]
    async fn before_a_place_that_has_gone_means_the_front() {
        let rig = two_queued().await;
        let gone = places(&rig.state)[1];
        rig.player
            .enqueue(rig.list, vec![rig.ids[4]], None)
            .await
            .expect("it exists");
        rig.player
            .remove_queued(vec![gone])
            .await
            .expect("the player is running");

        rig.player
            .enqueue(rig.list, vec![rig.ids[2]], Some(gone))
            .await
            .expect("it exists");

        assert_eq!(queued_titles(&rig.state), ["c", "a", "e"]);
    }

    #[tokio::test]
    async fn none_go_in_when_one_entry_does_not_exist() {
        let rig = two_queued().await;
        let queued = places(&rig.state);
        rig.player
            .remove(rig.list, vec![rig.ids[4]])
            .await
            .expect("it exists");

        let refused = rig
            .player
            .enqueue(rig.list, vec![rig.ids[2], rig.ids[4]], Some(queued[0]))
            .await;

        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(places(&rig.state), queued);
    }

    #[tokio::test]
    async fn a_track_put_at_the_front_follows_the_playing_one_gaplessly() {
        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[3]], None)
            .await
            .expect("it exists");
        let front = places(&rig.state)[0];

        rig.player
            .enqueue(rig.list, vec![rig.ids[2]], Some(front))
            .await
            .expect("it exists");
        rig.observer.allow(FRAMES + 500);

        rig.current_is(2).await;
        assert_eq!(flushes(&rig.observer), 0);
    }

    #[tokio::test]
    async fn playing_a_queued_place_leaves_those_ahead_of_it_and_the_order_where_it_was() {
        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[3], rig.ids[2]], None)
            .await
            .expect("they exist");
        let queued = places(&rig.state);

        rig.player
            .play_queued(queued[1])
            .await
            .expect("the fixture plays");

        assert_eq!(rig.state.borrow().current, Some(rig.at(2)));
        assert_eq!(places(&rig.state), queued[..1]);
        rig.observer.allow(FRAMES + 500);
        rig.current_is(3).await;
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
    }

    #[tokio::test]
    async fn playing_a_queued_place_from_stopped_starts_it() {
        let rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .enqueue(rig.list, vec![rig.ids[1], rig.ids[2]], None)
            .await
            .expect("they exist");
        let queued = places(&rig.state);

        rig.player
            .play_queued(queued[1])
            .await
            .expect("the fixture plays");

        assert_eq!(rig.state.borrow().current, Some(rig.at(2)));
        assert_eq!(places(&rig.state), queued[..1]);
    }

    #[tokio::test]
    async fn playing_a_queued_place_that_has_gone_does_nothing() {
        let rig = rig(vec![good("a"), good("b")]).await;
        rig.player
            .enqueue(rig.list, vec![rig.ids[1]], None)
            .await
            .expect("it exists");
        let queued = places(&rig.state);
        rig.player
            .remove_queued(queued.clone())
            .await
            .expect("the player is running");

        rig.player
            .play_queued(queued[0])
            .await
            .expect("there is nothing to do");

        assert_eq!(rig.state.borrow().current, None);
    }

    #[tokio::test]
    async fn a_taken_place_that_is_not_yet_heard_can_be_played_now() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[2]], None)
            .await
            .expect("it exists");
        let queued = places(&rig.state);
        heard(&mut rig, FRAMES - 100).await;
        until_state(&mut rig.state, "the queued one to be taken", |s| {
            s.queue.is_empty()
        })
        .await;

        rig.player
            .play_queued(queued[0])
            .await
            .expect("the fixture plays");

        assert_eq!(rig.state.borrow().current, Some(rig.at(2)));
        assert_eq!(places(&rig.state), []);
    }

    #[tokio::test]
    async fn moving_another_place_to_the_front_makes_it_play_next_gaplessly() {
        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[2], rig.ids[3]], None)
            .await
            .expect("they exist");
        let queued = places(&rig.state);

        rig.player
            .move_queued(vec![queued[1]], Some(queued[0]))
            .await
            .expect("the player is running");

        assert_eq!(places(&rig.state), [queued[1], queued[0]]);
        rig.observer.allow(FRAMES + 500);
        rig.current_is(3).await;
        rig.observer.allow(FRAMES);
        rig.current_is(2).await;
        assert_eq!(flushes(&rig.observer), 0);
    }

    /// Playing `a`, the first of `a`, `b` and `c`, with `c` and then `b` queued, `c` taken by the
    /// engine and then moved behind `b`, all before it is heard. Gives the places `c` and `b` had.
    async fn moved_once_taken() -> (Rig, Vec<QueueId>) {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[2], rig.ids[1]], None)
            .await
            .expect("they exist");
        let queued = places(&rig.state);
        heard(&mut rig, FRAMES - 100).await;
        until_state(&mut rig.state, "the front one to be taken", |s| {
            s.queue.len() == 1
        })
        .await;
        rig.player
            .move_queued(vec![queued[0]], None)
            .await
            .expect("the player is running");
        (rig, queued)
    }

    #[tokio::test]
    async fn a_taken_track_that_is_moved_plays_once() {
        let (mut rig, _) = moved_once_taken().await;

        rig.observer.allow(600);
        rig.current_is(2).await;
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
        // After the queue, the order goes on from where it was: `b` and then `c`.
        rig.observer.release();
        rig.stopped().await;

        assert_eq!(frames(&rig.observer), 5 * FRAMES);
    }

    #[tokio::test]
    async fn a_taken_track_that_is_moved_is_queued_once_when_playback_stops_first() {
        let (rig, queued) = moved_once_taken().await;

        rig.player.stop().await.expect("stop is answered");

        assert_eq!(places(&rig.state), queued);
    }

    #[tokio::test]
    async fn places_moved_before_one_that_has_gone_go_to_the_front() {
        let rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .enqueue(rig.list, rig.ids.clone(), None)
            .await
            .expect("they exist");
        let queued = places(&rig.state);
        rig.player
            .remove_queued(vec![queued[0]])
            .await
            .expect("the player is running");

        rig.player
            .move_queued(vec![queued[2]], Some(queued[0]))
            .await
            .expect("the player is running");

        assert_eq!(places(&rig.state), [queued[2], queued[1]]);
    }

    #[tokio::test]
    async fn entries_queued_together_keep_their_order_and_one_that_is_gone_queues_none() {
        let rig = rig(vec![good("a"), good("b"), good("c")]).await;

        rig.player
            .enqueue(rig.list, vec![rig.ids[2], rig.ids[0]], None)
            .await
            .expect("both exist");
        rig.player
            .remove(rig.list, vec![rig.ids[1]])
            .await
            .expect("it exists");
        let refused = rig
            .player
            .enqueue(rig.list, vec![rig.ids[0], rig.ids[1]], None)
            .await;

        assert!(
            matches!(refused, Err(PlayerError::Sequence(_))),
            "{refused:?}"
        );
        let queued: Vec<Item> = rig
            .state
            .borrow()
            .queue
            .iter()
            .map(|queued| queued.item.clone())
            .collect();
        assert_eq!(queued, [rig.at(2), rig.at(0)]);
    }

    // ---- 8: pause and seek ----

    #[tokio::test]
    async fn toggling_pause_twice_pauses_then_resumes() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.observer.allow(5_000);
        until_playback(&mut rig.playback, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;

        rig.player.toggle_pause().await.expect("pause is answered");
        assert_eq!(transport(&rig.playback.borrow()), Some(Transport::Paused));
        rig.player.toggle_pause().await.expect("resume is answered");
        until_playback(&mut rig.playback, "playing again", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn pause_only_pauses() {
        let mut rig = rig(vec![good("a")]).await;

        rig.player.pause().await.expect("answered when stopped");
        assert!(rig.state.borrow().current.is_none(), "it started playing");

        rig.player.play().await.expect("the fixture plays");
        rig.observer.allow(5_000);
        until_playback(&mut rig.playback, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;
        rig.player.pause().await.expect("pause is answered");
        rig.player
            .pause()
            .await
            .expect("a second pause is answered");
        assert_eq!(transport(&rig.playback.borrow()), Some(Transport::Paused));
    }

    #[tokio::test]
    async fn pause_pauses_a_track_that_is_not_yet_heard() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        until_playback(&mut rig.playback, "buffering", |s| {
            transport(s) == Some(Transport::Buffering)
        })
        .await;

        rig.player.pause().await.expect("pause is answered");

        assert_eq!(transport(&rig.playback.borrow()), Some(Transport::Paused));
    }

    // ---- the output device goes away ----

    /// Lets `frames` of the current track play, and waits until the player shows that much.
    async fn heard(rig: &mut Rig, frames: u64) -> Duration {
        let at = Duration::from_nanos(frames * 1_000_000_000 / FRAMES);
        rig.observer.allow(frames);
        until_playback(&mut rig.playback, "that much to be heard", |s| {
            position(s).is_some_and(|position| position >= at)
        })
        .await;
        at
    }

    #[tokio::test]
    async fn a_device_lost_while_playing_stops_and_the_next_play_carries_on_where_it_stopped() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        let at = heard(&mut rig, FRAMES / 2).await;

        rig.observer.lose();
        rig.stopped().await;

        assert_eq!(configures(&rig.observer), 1, "it carried on by itself");
        let resume = rig
            .state
            .borrow()
            .resume
            .clone()
            .expect("somewhere to continue");
        assert_eq!((resume.item, resume.at), (rig.at(0), at));

        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        assert_eq!(configures(&rig.observer), 2);
        rig.observer.allow(FRAMES / 2 + 500);
        rig.current_is(1).await;
        rig.observer.allow(FRAMES);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;
        assert_eq!(frames(&rig.observer), 3 * FRAMES);
    }

    /// Takes the device away once half of the second of `[a, b, c]` has been heard.
    async fn interrupted_in_the_second() -> Rig {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .play_entry(rig.list, rig.ids[1])
            .await
            .expect("the fixture plays");
        heard(&mut rig, FRAMES / 2).await;
        rig.observer.lose();
        rig.stopped().await;
        assert!(rig.state.borrow().resume.is_some());
        rig
    }

    #[tokio::test]
    async fn a_device_lost_while_paused_carries_on_where_it_was_paused() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        let at = heard(&mut rig, FRAMES / 4).await;
        rig.player.toggle_pause().await.expect("pause is answered");

        rig.observer.lose();
        rig.player.toggle_pause().await.expect("resume is answered");
        rig.stopped().await;

        assert_eq!(configures(&rig.observer), 1, "it carried on by itself");
        let resume = rig
            .state
            .borrow()
            .resume
            .clone()
            .expect("somewhere to continue");
        assert_eq!((resume.item, resume.at), (rig.at(0), at));
        rig.player.play().await.expect("the fixture plays");
        rig.observer.release();
        rig.stopped().await;
        assert_eq!(frames(&rig.observer), FRAMES);
    }

    #[tokio::test]
    async fn a_device_lost_after_the_next_track_was_taken_carries_on_with_the_one_heard() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        // Queued, so that the state shows when the engine takes it.
        rig.player
            .enqueue(rig.list, vec![rig.ids[1]], None)
            .await
            .expect("it exists");
        heard(&mut rig, FRAMES - 100).await;
        until_state(&mut rig.state, "the next to be taken", |s| {
            s.queue.is_empty()
        })
        .await;

        rig.observer.lose();
        rig.stopped().await;

        let resume = rig
            .state
            .borrow()
            .resume
            .clone()
            .expect("somewhere to continue");
        assert_eq!(resume.item, rig.at(0));
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;
        // The queued entry that was never heard plays from the queue, then the order goes on.
        rig.observer.allow(600);
        rig.current_is(1).await;
        rig.observer.allow(2 * FRAMES);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;
        // `a`, `b` from the queue, `b` from the order, `c`; one frame twice at most.
        assert!((4 * FRAMES..=4 * FRAMES + 1).contains(&frames(&rig.observer)));
    }

    #[tokio::test]
    async fn a_device_lost_after_the_next_pass_was_entered_unheard_still_plays_all_of_it() {
        let titles = ["a", "b", "c", "d"];
        let mut model = Sequence::new(SEED);
        let list = model.create_playlist("list".to_owned());
        model
            .append(list, titles.map(good).to_vec())
            .expect("exists");
        model.set_order(PlaybackOrder::Shuffle);
        let passes: Vec<Item> = std::iter::from_fn(|| model.advance().map(|next| next.item))
            .take(8)
            .collect();

        let mut rig = rig(titles.map(good).to_vec()).await;
        rig.player
            .set_order(PlaybackOrder::Shuffle)
            .await
            .expect("the player is running");
        rig.player.play().await.expect("the fixture plays");
        for _ in 1..titles.len() {
            rig.player.next().await.expect("the fixture plays");
        }
        rig.player
            .enqueue_tracks(vec![good("queued")], None)
            .await
            .expect("the player is running");
        rig.player.next().await.expect("the fixture plays");
        heard(&mut rig, FRAMES - 100).await;
        // Nothing published says that the engine took the first entry of the next pass. If it
        // has not yet, there is nothing to give back and the test passes all the same.
        tokio::time::sleep(Duration::from_millis(100)).await;

        rig.observer.lose();
        rig.stopped().await;
        rig.player.play().await.expect("the fixture plays");

        rig.observer.allow(600);
        for wanted in &passes[titles.len()..] {
            let wanted = Some(wanted.clone());
            until_state(&mut rig.state, "the next pass, in order", |s| {
                s.current == wanted
            })
            .await;
            rig.observer.allow(FRAMES);
        }
    }

    /// The last block is in the output and the decoder has nothing left.
    #[tokio::test]
    async fn a_device_lost_in_the_last_moments_of_a_track_plays_what_was_left_of_it() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        heard(&mut rig, FRAMES - 100).await;

        rig.observer.lose();
        rig.stopped().await;
        rig.player.play().await.expect("the fixture plays");
        rig.observer.release();
        rig.stopped().await;

        // One frame twice at most: a time in nanoseconds does not name a frame exactly.
        assert!((FRAMES..=FRAMES + 1).contains(&frames(&rig.observer)));
        assert_eq!(rig.state.borrow().resume, None);
    }

    #[tokio::test]
    async fn a_seek_forward_just_before_a_change_stays_in_the_track_heard() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player.play().await.expect("the fixture plays");
        // Queued, so that the state shows when the engine takes it.
        rig.player
            .enqueue(rig.list, vec![rig.ids[2]], None)
            .await
            .expect("it exists");
        heard(&mut rig, FRAMES - 2_000).await;
        until_state(&mut rig.state, "the next to be taken", |s| {
            s.queue.is_empty()
        })
        .await;

        rig.player
            .seek(Seek::Forward(Duration::from_millis(20)))
            .await
            .expect("it seeks");

        rig.current_is(0).await;
        // `a` from where the seek landed, then the queued `c`, and the order from `a` on.
        rig.observer.allow(2_000);
        rig.current_is(2).await;
        rig.observer.allow(FRAMES);
        rig.current_is(1).await;
        rig.observer.allow(FRAMES);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;
    }

    #[tokio::test]
    async fn next_plays_the_queued_track_already_taken() {
        let mut rig = rig(vec![good("a"), good("b"), good("c"), good("d")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[3]], None)
            .await
            .expect("it exists");
        heard(&mut rig, FRAMES - 100).await;
        until_state(&mut rig.state, "the queued track to be taken", |s| {
            s.queue.is_empty()
        })
        .await;

        rig.player.next().await.expect("skips");

        rig.current_is(3).await;
    }

    #[tokio::test]
    async fn stopping_after_a_lost_device_forgets_where_it_was() {
        let mut rig = interrupted_in_the_second().await;

        rig.player.stop().await.expect("stop is answered");

        assert_eq!(rig.state.borrow().resume, None);
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(2).await;
    }

    #[tokio::test]
    async fn choosing_another_entry_after_a_lost_device_forgets_where_it_was() {
        let mut rig = interrupted_in_the_second().await;

        rig.player
            .play_entry(rig.list, rig.ids[0])
            .await
            .expect("the fixture plays");

        rig.current_is(0).await;
        assert_eq!(rig.state.borrow().resume, None);
    }

    #[tokio::test]
    async fn next_and_previous_after_a_lost_device_move_from_the_interrupted_entry() {
        let mut rig = interrupted_in_the_second().await;
        rig.player.next().await.expect("the fixture plays");
        rig.current_is(2).await;
        assert_eq!(rig.state.borrow().resume, None);

        let mut rig = interrupted_in_the_second().await;
        rig.player.previous().await.expect("the fixture plays");
        rig.current_is(0).await;
        assert_eq!(rig.state.borrow().resume, None);
    }

    /// The device goes away while paused, when nothing writes to it, and none can be opened.
    async fn paused_on_the_second_with_no_output() -> Rig {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;
        rig.player
            .play_entry(rig.list, rig.ids[1])
            .await
            .expect("the fixture plays");
        heard(&mut rig, FRAMES / 2).await;
        rig.player.toggle_pause().await.expect("pause is answered");
        rig.observer.lose();
        rig.observer.refuse();
        rig
    }

    fn cannot_open_the_output(result: &Result<(), PlayerError>) {
        assert!(
            matches!(result, Err(PlayerError::Engine(EngineError::Output(_)))),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn skipping_when_the_output_cannot_be_opened_stops_with_no_current_track() {
        let mut rig = paused_on_the_second_with_no_output().await;
        cannot_open_the_output(&rig.player.next().await);
        assert_eq!(rig.state.borrow().current, None);
        rig.stopped().await;

        let mut rig = paused_on_the_second_with_no_output().await;
        cannot_open_the_output(&rig.player.previous().await);
        assert_eq!(rig.state.borrow().current, None);
        rig.stopped().await;
    }

    #[tokio::test]
    async fn playing_after_the_output_could_not_be_opened_starts_the_track_asked_for() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.observer.refuse();
        cannot_open_the_output(&rig.player.play().await);
        let resume = rig
            .state
            .borrow()
            .resume
            .clone()
            .expect("somewhere to continue");
        assert_eq!((resume.item, resume.at), (rig.at(0), Duration::ZERO));

        rig.observer.accept();
        rig.player.play().await.expect("the fixture plays");

        rig.current_is(0).await;
    }

    #[tokio::test]
    async fn playing_with_still_no_output_keeps_where_the_lost_device_left_off() {
        let mut rig = interrupted_in_the_second().await;
        let left_off = rig.state.borrow().resume.clone();
        rig.observer.refuse();

        cannot_open_the_output(&rig.player.play().await);

        assert_eq!(rig.state.borrow().resume, left_off);
        rig.stopped().await;
    }

    #[tokio::test]
    async fn choosing_a_track_that_cannot_be_decoded_keeps_the_current_one() {
        let mut rig = rig(vec![good("a"), missing("b")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.current_is(0).await;

        let result = rig.player.play_entry(rig.list, rig.ids[1]).await;

        assert!(
            matches!(
                &result,
                Err(PlayerError::CannotPlay {
                    track,
                    source: EngineError::Decode(_),
                }) if *track == missing("b").source
            ),
            "{result:?}"
        );

        assert_eq!(rig.state.borrow().current, Some(rig.at(0)));
        assert!(transport(&rig.playback.borrow()).is_some());
    }

    #[tokio::test]
    async fn playing_again_after_the_playlist_finished_starts_it_from_the_top() {
        let mut rig = rig(vec![good("a"), good("b")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.observer.release();
        rig.stopped().await;
        rig.observer.hold();

        rig.player.play().await.expect("it starts over");

        rig.current_is(0).await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn toggling_pause_when_stopped_starts_playing() {
        let mut rig = rig(vec![good("a")]).await;

        rig.player.toggle_pause().await.expect("it starts");

        rig.current_is(0).await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn play_while_paused_resumes_and_while_playing_does_nothing() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.observer.allow(5_000);
        until_playback(&mut rig.playback, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;

        rig.player.play().await.expect("playing already is fine");
        rig.player.toggle_pause().await.expect("pause is answered");
        rig.player.play().await.expect("resume is answered");

        until_playback(&mut rig.playback, "playing again", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;
        rig.player.stop().await.expect("stop is answered");
    }

    async fn landed_near(rig: &mut Rig, target: Duration) {
        let from = target.saturating_sub(Duration::from_millis(120));
        until_playback(&mut rig.playback, "the seek to land", |s| {
            position(s).is_some_and(|at| at >= from && at <= target)
        })
        .await;
    }

    #[tokio::test]
    async fn seek_to_forward_and_back_land_near_their_targets() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");

        rig.player
            .seek(Seek::To(Duration::from_millis(500)))
            .await
            .expect("the fixture seeks");
        landed_near(&mut rig, Duration::from_millis(500)).await;
        rig.player
            .seek(Seek::Forward(Duration::from_millis(200)))
            .await
            .expect("the fixture seeks");
        landed_near(&mut rig, Duration::from_millis(700)).await;
        rig.player
            .seek(Seek::Back(Duration::from_millis(400)))
            .await
            .expect("the fixture seeks");
        landed_near(&mut rig, Duration::from_millis(300)).await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn seeking_back_past_the_start_goes_to_the_start() {
        let mut rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .seek(Seek::To(Duration::from_millis(500)))
            .await
            .expect("the fixture seeks");

        rig.player
            .seek(Seek::Back(Duration::from_secs(3_600)))
            .await
            .expect("it clamps to the start");

        until_playback(&mut rig.playback, "the start", |s| {
            position(s) == Some(Duration::ZERO)
        })
        .await;
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn seeking_past_the_end_is_an_error_and_playback_carries_on() {
        let rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");

        let forward = rig
            .player
            .seek(Seek::Forward(Duration::from_secs(3_600)))
            .await;
        let to = rig.player.seek(Seek::To(Duration::from_secs(3_600))).await;

        assert!(
            matches!(forward, Err(PlayerError::Engine(_))),
            "{forward:?}"
        );
        assert!(matches!(to, Err(PlayerError::Engine(_))), "{to:?}");
        assert!(matches!(
            *rig.playback.borrow(),
            PlaybackState::Active { .. }
        ));
        rig.player.stop().await.expect("stop is answered");
    }

    #[tokio::test]
    async fn seeking_while_stopped_is_an_error() {
        let rig = rig(vec![good("a")]).await;

        let result = rig.player.seek(Seek::To(Duration::ZERO)).await;

        assert!(matches!(result, Err(PlayerError::Engine(_))), "{result:?}");
    }

    // ---- 9: shutdown ----

    #[tokio::test]
    async fn dropping_every_handle_joins_both_threads() {
        let rig = rig(vec![good("a")]).await;
        rig.player.play().await.expect("the fixture plays");
        let clone = rig.player.clone();
        let mut state = rig.state.clone();
        let mut playback = rig.playback.clone();
        let Rig { player, .. } = rig;
        drop(clone);

        timeout(PATIENCE, tokio::task::spawn_blocking(move || drop(player)))
            .await
            .expect("both threads joined in time")
            .expect("dropping the player did not panic");

        timeout(PATIENCE, async {
            while state.changed().await.is_ok() {}
            while playback.changed().await.is_ok() {}
        })
        .await
        .expect("the threads released their channels");
        assert!(matches!(*playback.borrow(), PlaybackState::Stopped));
    }

    // ---- everything else the handle does ----

    #[tokio::test]
    async fn a_command_naming_something_that_is_gone_is_an_error() {
        let rig = rig(vec![good("a")]).await;
        rig.player
            .remove(rig.list, vec![rig.ids[0]])
            .await
            .expect("it exists");

        let enqueue = rig.player.enqueue(rig.list, vec![rig.ids[0]], None).await;
        let play = rig.player.play_entry(rig.list, rig.ids[0]).await;
        let append = rig
            .player
            .append(
                {
                    let directory = tempfile::tempdir().expect("a directory");
                    let other = Player::with_fake_sink(
                        FakeSink::new(NonZeroUsize::new(CAPACITY).expect("non-zero")),
                        1,
                        &directory.path().join("library.db"),
                    )
                    .expect("starts");
                    other.create_playlist("x".to_owned()).await.expect("runs");
                    other.create_playlist("y".to_owned()).await.expect("runs")
                },
                vec![],
            )
            .await;

        assert!(
            matches!(enqueue, Err(PlayerError::Sequence(_))),
            "{enqueue:?}"
        );
        assert!(matches!(play, Err(PlayerError::Sequence(_))), "{play:?}");
        assert!(
            matches!(append, Err(PlayerError::Sequence(_))),
            "{append:?}"
        );
    }

    #[tokio::test]
    async fn playing_with_nothing_to_play_is_an_error() {
        let rig = rig(vec![]).await;

        let result = rig.player.play().await;

        assert!(
            matches!(result, Err(PlayerError::NothingToPlay)),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn play_entry_starts_that_entry_and_the_order_continues_from_it() {
        let mut rig = rig(vec![good("a"), good("b"), good("c")]).await;

        rig.player
            .play_entry(rig.list, rig.ids[1])
            .await
            .expect("the fixture plays");

        rig.current_is(1).await;
        rig.observer.allow(FRAMES + 500);
        rig.current_is(2).await;
        rig.observer.release();
        rig.stopped().await;
        assert_eq!(frames(&rig.observer), 2 * FRAMES);
    }

    #[tokio::test]
    async fn stopping_clears_what_is_playing_and_keeps_the_playlists_and_the_queue() {
        let rig = rig(vec![good("a"), good("b")]).await;
        rig.player.play().await.expect("the fixture plays");
        rig.player
            .enqueue(rig.list, vec![rig.ids[1]], None)
            .await
            .expect("it exists");

        rig.player.stop().await.expect("stop is answered");

        assert!(rig.state.borrow().current.is_none());
        assert_eq!(rig.state.borrow().queue.len(), 1);
        assert_eq!(rig.state.borrow().playlists.len(), 1);
        rig.observer.release();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(frames(&rig.observer), 0);
    }

    #[tokio::test]
    async fn volume_and_replaygain_reach_the_output_and_the_state() {
        let mut rig = rig(vec![good("a")]).await;
        let half = Volume::from_linear(0.5).expect("in range");

        rig.player.set_volume(half).await.expect("it is answered");
        rig.player
            .set_replay_gain(ReplayGainMode::Off)
            .await
            .expect("it is answered");
        rig.player.play().await.expect("the fixture plays");
        rig.observer.release();
        rig.stopped().await;

        let state = rig.state.borrow().clone();
        assert_eq!(state.volume, half);
        assert_eq!(state.replay_gain, ReplayGainMode::Off);
        let peak = rig
            .observer
            .played()
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(
            peak > 0.02 && peak < 0.05,
            "peak {peak} is not half of ~0.088"
        );
    }

    #[tokio::test]
    async fn the_state_shows_edits_as_soon_as_their_reply_arrives() {
        let rig = rig(vec![good("a"), good("b")]).await;

        rig.player
            .move_before(rig.list, rig.ids[1], Some(rig.ids[0]))
            .await
            .expect("both exist");
        let other = rig
            .player
            .create_playlist("other".to_owned())
            .await
            .expect("it is created");
        rig.player.set_active(other).await.expect("it exists");
        rig.player
            .set_order(PlaybackOrder::Shuffle)
            .await
            .expect("it is answered");

        let state = rig.state.borrow().clone();
        assert_eq!(state.playlists.len(), 2);
        assert_eq!(state.active, Some(other));
        assert_eq!(state.order, PlaybackOrder::Shuffle);
        let first = &state.playlists[0];
        assert_eq!(first.entries()[0].id, rig.ids[1]);
    }
}
