//! What the player keeps across restarts: a player is closed by dropping it and
//! another is opened on the same database.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    use aeri_core::{FieldName, PlaybackState, ReplayGainMode, Source, Tags, Track, Volume};
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_player::{
        EntryId, Item, PlaybackOrder, Player, PlayerState, PlaylistId, Position, QueueId, Queued,
        ResumePoint, Seek,
    };
    use proptest::prelude::*;
    use proptest::sample::Index;
    use tempfile::TempDir;
    use tokio::sync::watch;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn song(file: &str) -> Arc<Track> {
        Arc::new(Track::new(Source::File(PathBuf::from(file))))
    }

    struct Session {
        player: Player,
        observer: FakeSinkObserver,
    }

    fn open(database: &Path) -> Session {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        let observer = sink.observer();
        observer.hold();
        let player = Player::with_fake_sink(sink, 7, database).expect("the player opens");
        Session { player, observer }
    }

    fn database(directory: &TempDir) -> PathBuf {
        directory.path().join("library.db")
    }

    fn state(player: &Player) -> PlayerState {
        player.subscribe().borrow().clone()
    }

    async fn until(player: &Player, what: &str, condition: impl FnMut(&PlayerState) -> bool) {
        let mut roster = player.subscribe();
        timeout(PATIENCE, roster.wait_for(condition))
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
            .expect("the player is running");
    }

    async fn until_active(playback: &mut watch::Receiver<PlaybackState>) -> Duration {
        let found = timeout(
            PATIENCE,
            playback.wait_for(|state| matches!(state, PlaybackState::Active { .. })),
        )
        .await
        .expect("playback started in time")
        .expect("the engine is running")
        .clone();
        match found {
            PlaybackState::Active { position, .. } => position,
            other => panic!("{other:?}"),
        }
    }

    /// A player with two playlists: `first` holds three entries and `second` one.
    async fn furnished(database: &Path) -> (Session, Vec<PlaylistId>, Vec<EntryId>) {
        let session = open(database);
        let first = session
            .player
            .create_playlist("first".to_owned())
            .await
            .expect("runs");
        let second = session
            .player
            .create_playlist("second".to_owned())
            .await
            .expect("runs");
        let mut entries = session
            .player
            .append_tracks(
                first,
                vec![song("sine.flac"), song("sine.mp3"), song("sine-48k.flac")],
            )
            .await
            .expect("exists");
        entries.extend(
            session
                .player
                .append_tracks(second, vec![song("sine-rg.flac")])
                .await
                .expect("exists"),
        );
        (session, vec![first, second], entries)
    }

    fn sources(state: &PlayerState, playlist: usize) -> Vec<Source> {
        state.playlists[playlist]
            .entries()
            .iter()
            .map(|entry| entry.track.source.clone())
            .collect()
    }

    fn entry_ids(state: &PlayerState, playlist: usize) -> Vec<EntryId> {
        state.playlists[playlist]
            .entries()
            .iter()
            .map(|entry| entry.id)
            .collect()
    }

    #[tokio::test]
    async fn an_inserted_track_keeps_its_place_after_a_restart() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;

        let inserted = session
            .player
            .insert_before(
                lists[0],
                Some(entries[1]),
                vec!["new.flac".into(), "newer.flac".into()],
            )
            .await
            .expect("inserted");
        drop(session);
        let reopened = open(&database(&directory));

        let state = state(&reopened.player);
        assert_eq!(
            entry_ids(&state, 0),
            [entries[0], inserted[0], inserted[1], entries[1], entries[2]]
        );
        assert_eq!(
            sources(&state, 0),
            [
                "sine.flac",
                "new.flac",
                "newer.flac",
                "sine.mp3",
                "sine-48k.flac"
            ]
            .map(|file| Source::File(file.into()))
        );
    }

    #[tokio::test]
    async fn an_insert_before_an_entry_that_has_gone_goes_at_the_end() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .remove(lists[0], vec![entries[0]])
            .await
            .expect("removed");

        let inserted = session
            .player
            .insert_before(lists[0], Some(entries[0]), vec!["new.flac".into()])
            .await
            .expect("inserted");
        drop(session);
        let reopened = open(&database(&directory));

        assert_eq!(
            entry_ids(&state(&reopened.player), 0),
            [entries[1], entries[2], inserted[0]]
        );
    }

    #[tokio::test]
    async fn a_new_database_opens_an_empty_player_with_the_defaults() {
        let directory = tempfile::tempdir().expect("a directory");

        let session = open(&database(&directory));

        let state = state(&session.player);
        assert_eq!(state.playlists.len(), 0);
        assert_eq!(state.queue.len(), 0);
        assert_eq!(state.active, None);
        assert_eq!(state.resume, None);
        assert_eq!(state.order, PlaybackOrder::default());
        assert_eq!(state.volume, Volume::UNITY);
        assert_eq!(state.replay_gain, ReplayGainMode::default());
    }

    #[tokio::test]
    async fn a_queued_entry_resumed_after_a_restart_leaves_the_order_and_the_active_playlist() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session.player.play().await.expect("plays");
        session
            .player
            .enqueue(lists[1], vec![entries[3]], None)
            .await
            .expect("exists");
        session.player.next().await.expect("plays the queued one");
        drop(session);

        let reopened = open(&database(&directory));
        reopened.player.play().await.expect("resumes");
        assert_eq!(state(&reopened.player).active, Some(lists[0]));
        reopened.player.next().await.expect("follows the order");

        let second = Item::Entry(Position {
            playlist: lists[0],
            entry: entries[1],
        });
        assert_eq!(state(&reopened.player).current, Some(second));
    }

    #[tokio::test]
    async fn playlists_entries_the_queue_the_order_the_volume_and_the_gain_survive_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        player
            .enqueue(lists[0], vec![entries[2]], None)
            .await
            .expect("exists");
        player
            .enqueue(lists[1], vec![entries[3]], None)
            .await
            .expect("exists");
        player
            .enqueue(lists[0], vec![entries[2]], None)
            .await
            .expect("exists");
        player
            .move_before(lists[0], entries[2], Some(entries[0]))
            .await
            .expect("exists");
        player.set_active(lists[1]).await.expect("exists");
        player
            .set_order(PlaybackOrder::RepeatPlaylist)
            .await
            .expect("runs");
        let quiet = Volume::from_linear(0.25).expect("a volume");
        player.set_volume(quiet).await.expect("runs");
        player
            .set_replay_gain(ReplayGainMode::Track)
            .await
            .expect("runs");
        let before = state(player);
        drop(session);

        let session = open(&database(&directory));
        let after = state(&session.player);

        assert_eq!(after.playlists.len(), 2);
        assert_eq!(after.playlists[0].name(), "first");
        assert_eq!(after.playlists[1].name(), "second");
        assert_eq!(entry_ids(&after, 0), entry_ids(&before, 0));
        assert_eq!(entry_ids(&after, 1), entry_ids(&before, 1));
        assert_eq!(entry_ids(&after, 0), [entries[2], entries[0], entries[1]]);
        assert_eq!(sources(&after, 0), sources(&before, 0));
        assert_eq!(queued_items(&after), queued_items(&before));
        assert_eq!(after.queue.len(), 3);
        assert_ne!(
            after.queue[0].id, after.queue[2].id,
            "one entry, two places"
        );
        assert_eq!(after.active, Some(lists[1]));
        assert_eq!(after.order, PlaybackOrder::RepeatPlaylist);
        assert_eq!(after.volume, quiet);
        assert_eq!(after.replay_gain, ReplayGainMode::Track);
    }

    #[tokio::test]
    async fn a_moved_queue_keeps_its_new_order_after_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .enqueue(lists[0], vec![entries[0], entries[1], entries[2]], None)
            .await
            .expect("exists");
        let queued = state(&session.player).queue;
        session
            .player
            .move_queued(vec![queued[2].id], Some(queued[0].id))
            .await
            .expect("runs");
        let before = state(&session.player);
        drop(session);

        let session = open(&database(&directory));
        let after = state(&session.player);

        assert_eq!(queued_items(&after), queued_items(&before));
        assert_eq!(queued_items(&after), [2, 0, 1].map(|at| &queued[at].item));
    }

    #[tokio::test]
    async fn a_removed_place_is_gone_after_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .enqueue(lists[0], vec![entries[1], entries[2]], None)
            .await
            .expect("exists");
        let front = state(&session.player).queue[0].id;

        session
            .player
            .remove_queued(vec![front])
            .await
            .expect("runs");
        drop(session);

        let third = Item::Entry(Position {
            playlist: lists[0],
            entry: entries[2],
        });
        let reopened = open(&database(&directory));
        assert_eq!(queued_items(&state(&reopened.player)), [&third]);
    }

    #[tokio::test]
    async fn a_taken_track_that_is_removed_is_not_queued_after_a_restart() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session.player.play().await.expect("plays");
        session
            .player
            .enqueue(lists[0], vec![entries[2]], None)
            .await
            .expect("exists");
        let queued = state(&session.player).queue[0].id;
        let length = 44_100;
        session.observer.allow(length - 100);
        until(&session.player, "the queued one to be taken", |s| {
            s.queue.is_empty()
        })
        .await;

        session
            .player
            .remove_queued(vec![queued])
            .await
            .expect("runs");
        drop(session);

        let reopened = open(&database(&directory));
        assert_eq!(queued_items(&state(&reopened.player)), Vec::<&Item>::new());
    }

    #[tokio::test]
    async fn a_place_played_now_is_not_queued_after_a_restart() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .enqueue(lists[0], vec![entries[1], entries[2]], None)
            .await
            .expect("exists");
        let back = state(&session.player).queue[1].id;

        session.player.play_queued(back).await.expect("plays");
        drop(session);

        let second = Item::Entry(Position {
            playlist: lists[0],
            entry: entries[1],
        });
        let reopened = open(&database(&directory));
        assert_eq!(queued_items(&state(&reopened.player)), [&second]);
    }

    /// One thing done to the queue, naming places by where they are.
    #[derive(Debug, Clone)]
    enum QueueEdit {
        Remove(Vec<Index>),
        Play(Index),
    }

    fn queue_edit() -> impl Strategy<Value = QueueEdit> {
        prop_oneof![
            prop::collection::vec(any::<Index>(), 1..4).prop_map(QueueEdit::Remove),
            any::<Index>().prop_map(QueueEdit::Play),
        ]
    }

    /// Queues the entries `picks` name, edits the queue, and says what is queued then and after
    /// reopening, with what a list edited the same way holds.
    async fn edited_queue(picks: &[Index], edits: &[QueueEdit]) -> [Vec<Item>; 3] {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let picked: Vec<EntryId> = picks.iter().map(|pick| entries[pick.index(3)]).collect();
        session
            .player
            .enqueue(lists[0], picked, None)
            .await
            .expect("they exist");
        let mut model: Vec<_> = state(&session.player).queue.to_vec();
        for edit in edits {
            if model.is_empty() {
                break;
            }
            match edit {
                QueueEdit::Remove(picks) => {
                    let gone: Vec<QueueId> = picks
                        .iter()
                        .map(|pick| model[pick.index(model.len())].id)
                        .collect();
                    model.retain(|queued| !gone.contains(&queued.id));
                    session.player.remove_queued(gone).await.expect("runs");
                }
                QueueEdit::Play(pick) => {
                    let played = model.remove(pick.index(model.len()));
                    session.player.play_queued(played.id).await.expect("plays");
                }
            }
        }
        let items = |queue: &[Queued]| queue.iter().map(|q| q.item.clone()).collect();
        let before = items(&state(&session.player).queue);
        drop(session);
        let reopened = open(&database(&directory));
        [before, items(&state(&reopened.player).queue), items(&model)]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn removing_and_playing_places_leaves_the_rest_across_a_restart(
            picks in prop::collection::vec(any::<Index>(), 1..8),
            edits in prop::collection::vec(queue_edit(), 1..6),
        ) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("a runtime");
            let [before, after, model] = runtime.block_on(edited_queue(&picks, &edits));

            prop_assert_eq!(&before, &model);
            prop_assert_eq!(&after, &model);
        }
    }

    fn queued_items(state: &PlayerState) -> Vec<&Item> {
        state.queue.iter().map(|place| &place.item).collect()
    }

    fn source(item: Option<&Item>) -> Option<&Source> {
        match item? {
            Item::Track(track) => Some(&track.source),
            Item::Entry(_) => None,
        }
    }

    #[tokio::test]
    async fn a_queued_file_the_one_playing_and_the_place_in_the_order_survive_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        player
            .play_entry(lists[0], entries[0])
            .await
            .expect("plays");
        player
            .enqueue_tracks(vec![song("sine-rg.flac"), song("sine-48k.flac")], None)
            .await
            .expect("runs");
        player.next().await.expect("skips");
        drop(session);

        let session = open(&database(&directory));
        let player = &session.player;
        let restored = state(player);
        let playing = Source::File("sine-rg.flac".into());
        assert_eq!(
            source(restored.resume.as_ref().map(|resume| &resume.item)),
            Some(&playing)
        );
        assert_eq!(restored.queue.len(), 1);
        assert_eq!(
            source(restored.queue.first().map(|place| &place.item)),
            Some(&Source::File("sine-48k.flac".into()))
        );

        player.play().await.expect("plays");
        assert_eq!(source(state(player).current.as_ref()), Some(&playing));
        player.next().await.expect("the queued one");
        player.next().await.expect("back to the order");

        assert_eq!(
            state(player).current,
            Some(Item::Entry(Position {
                playlist: lists[0],
                entry: entries[1]
            }))
        );
    }

    /// The schema as it was before a queue could hold a track of its own.
    const BEFORE_QUEUED_TRACKS: [&str; 8] = [
        include_str!("../../aeri-library/src/migrations/0001_tracks_and_playlists.sql"),
        include_str!("../../aeri-library/src/migrations/0002_player_state.sql"),
        include_str!("../../aeri-library/src/migrations/0003_autoplaylists.sql"),
        include_str!("../../aeri-library/src/migrations/0004_reread_mp3.sql"),
        include_str!("../../aeri-library/src/migrations/0005_reread_flac.sql"),
        include_str!("../../aeri-library/src/migrations/0006_audio_identity.sql"),
        include_str!("../../aeri-library/src/migrations/0007_dismissed_matches.sql"),
        include_str!("../../aeri-library/src/migrations/0008_reread_mp3_lengths.sql"),
    ];

    #[tokio::test]
    async fn a_database_from_before_queued_files_opens_with_its_queue_and_its_place() {
        let directory = tempfile::tempdir().expect("a directory");
        let old = rusqlite::Connection::open(database(&directory)).expect("opens");
        old.execute_batch(&BEFORE_QUEUED_TRACKS.concat())
            .expect("the old schema");
        old.execute_batch(
            "PRAGMA user_version = 8;
             INSERT INTO track (id, path, size, mtime_ns, missing)
                 VALUES (1, CAST('sine.flac' AS BLOB), 0, 0, 1),
                        (2, CAST('sine.mp3' AS BLOB), 0, 0, 1),
                        (3, CAST('sine-48k.flac' AS BLOB), 0, 0, 1);
             INSERT INTO playlist (id, name, position) VALUES (1, 'old', 0);
             INSERT INTO playlist_entry (id, playlist_id, position, track_id)
                 VALUES (1, 1, 0, 1), (2, 1, 1, 2), (3, 1, 2, 3);
             INSERT INTO queue (position, entry_id) VALUES (0, 3), (1, 1);
             INSERT INTO player_state (id, active_playlist, current_entry, position_ns,
                 playback_order, volume, replay_gain)
                 VALUES (1, 1, 1, 0, 'default', 1.0, 'album');",
        )
        .expect("the old rows");
        drop(old);

        let session = open(&database(&directory));
        let player = &session.player;

        let restored = state(player);
        assert_eq!(
            restored
                .queue
                .iter()
                .filter_map(|place| Some(place.item.entry()?.entry.get()))
                .collect::<Vec<_>>(),
            [3, 1]
        );
        player.play().await.expect("plays");
        for _ in 0..3 {
            player.next().await.expect("skips");
        }
        let current = state(player).current.and_then(|item| item.entry());
        assert_eq!(current.map(|at| at.entry.get()), Some(2));
    }

    #[tokio::test]
    async fn ids_made_after_reopening_do_not_collide_with_stored_ones() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        drop(session);

        let session = open(&database(&directory));
        let third = session
            .player
            .create_playlist("third".to_owned())
            .await
            .expect("runs");
        let added = session
            .player
            .append_tracks(lists[0], vec![song("new.flac")])
            .await
            .expect("exists");

        assert!(lists.iter().all(|list| *list != third));
        assert!(entries.iter().all(|entry| *entry != added[0]));
        assert!(third.get() > lists[1].get());
        assert!(added[0].get() > entries.iter().map(|entry| entry.get()).max().unwrap_or(0));
    }

    #[tokio::test]
    async fn a_removed_entry_does_not_come_back_and_leaves_the_queue() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .enqueue(lists[0], vec![entries[1]], None)
            .await
            .expect("exists");
        session
            .player
            .remove(lists[0], vec![entries[1]])
            .await
            .expect("exists");
        drop(session);

        let session = open(&database(&directory));
        let after = state(&session.player);

        assert_eq!(entry_ids(&after, 0), [entries[0], entries[2]]);
        assert_eq!(after.queue.len(), 0);
    }

    #[tokio::test]
    async fn a_reopened_player_resumes_the_entry_at_the_position_it_left() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        player
            .play_entry(lists[0], entries[0])
            .await
            .expect("plays");
        player
            .seek(Seek::To(Duration::from_millis(500)))
            .await
            .expect("seeks");
        player.toggle_pause().await.expect("pauses");
        drop(session);

        let session = open(&database(&directory));
        let restored = state(&session.player);
        let resume = ResumePoint {
            item: Item::Entry(Position {
                playlist: lists[0],
                entry: entries[0],
            }),
            at: Duration::from_millis(500),
        };
        assert_eq!(restored.resume, Some(resume.clone()));
        assert_eq!(restored.current, None);

        let mut playback = session.player.playback();
        session.player.play().await.expect("plays");
        let started = until_active(&mut playback).await;

        assert_eq!(started, Duration::from_millis(500));
        let now = state(&session.player);
        assert_eq!(now.current, Some(resume.item));
        assert_eq!(now.resume, None);
        let _ = &session.observer;
    }

    #[tokio::test]
    async fn where_a_lost_device_left_off_survives_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .play_entry(lists[0], entries[1])
            .await
            .expect("plays");
        session
            .player
            .seek(Seek::To(Duration::from_millis(500)))
            .await
            .expect("seeks");
        session.observer.lose();
        until(&session.player, "the failure", |state| {
            state.current.is_none()
        })
        .await;
        let interrupted = state(&session.player).resume.expect("a resume point");
        drop(session);

        let session = open(&database(&directory));

        assert_eq!(state(&session.player).resume, Some(interrupted.clone()));
        assert_eq!(
            interrupted.item.entry().map(|at| at.entry),
            Some(entries[1])
        );
        // At or a packet before the seek: what the fixture's decoder can land on.
        assert!(!interrupted.at.is_zero(), "{interrupted:?}");
    }

    #[tokio::test]
    async fn the_position_is_stored_when_the_player_is_dropped() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .play_entry(lists[0], entries[1])
            .await
            .expect("plays");
        session.observer.allow(2_048);
        let mut playback = session.player.playback();
        timeout(
            PATIENCE,
            playback.wait_for(|state| {
                matches!(state, PlaybackState::Active { position, .. } if !position.is_zero())
            }),
        )
        .await
        .expect("some of it played")
        .expect("the engine is running");
        drop(session);

        let session = open(&database(&directory));
        let resume = state(&session.player).resume.expect("a resume point");

        assert_eq!(resume.item.entry().map(|at| at.entry), Some(entries[1]));
        assert!(!resume.at.is_zero(), "{resume:?}");
    }

    #[tokio::test]
    async fn removing_the_entry_to_resume_takes_the_resume_point_away() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .play_entry(lists[0], entries[1])
            .await
            .expect("plays");
        drop(session);
        let session = open(&database(&directory));
        assert!(state(&session.player).resume.is_some());

        session
            .player
            .remove(lists[0], vec![entries[1]])
            .await
            .expect("exists");

        assert_eq!(state(&session.player).resume, None);
    }

    #[tokio::test]
    async fn a_selection_moved_together_lands_side_by_side_and_survives_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        let more = player
            .append_tracks(lists[0], vec![song("a.flac"), song("b.flac")])
            .await
            .expect("exists");
        let all: Vec<EntryId> = entries[..3].iter().chain(&more).copied().collect();

        player
            .move_entries_before(lists[0], vec![all[4], all[0], all[2]], Some(all[3]))
            .await
            .expect("exists");

        let expected = [all[1], all[0], all[2], all[4], all[3]];
        assert_eq!(entry_ids(&state(player), 0), expected);
        drop(session);
        let session = open(&database(&directory));
        assert_eq!(entry_ids(&state(&session.player), 0), expected);
    }

    #[tokio::test]
    async fn moving_a_selection_that_names_something_gone_changes_nothing() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;

        let result = player
            .move_entries_before(lists[0], vec![entries[0], entries[3]], None)
            .await;

        assert!(matches!(result, Err(aeri_player::PlayerError::Sequence(_))));
        assert_eq!(entry_ids(&state(player), 0), entries[..3]);
    }

    #[tokio::test]
    async fn a_sorted_playlist_is_reordered_itself_and_stays_so_after_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        let key = aeri_script::Key::parse("path", &player.fallbacks()).expect("a key");

        player
            .sort(
                lists[0],
                vec![aeri_script::SortKey::new(
                    key.clone(),
                    aeri_script::Direction::Descending,
                )],
            )
            .await
            .expect("sorts");

        let descending = entry_ids(&state(player), 0);
        assert_eq!(
            descending,
            [entries[1], entries[0], entries[2]],
            "sine.mp3, sine.flac, sine-48k.flac"
        );
        player
            .sort(
                lists[0],
                vec![aeri_script::SortKey::new(
                    key,
                    aeri_script::Direction::Ascending,
                )],
            )
            .await
            .expect("sorts");
        let ascending = entry_ids(&state(player), 0);
        assert_eq!(ascending, [entries[2], entries[0], entries[1]]);
        drop(session);
        let session = open(&database(&directory));
        assert_eq!(entry_ids(&state(&session.player), 0), ascending);
    }

    #[tokio::test]
    async fn a_renamed_playlist_keeps_its_new_name_after_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, _) = furnished(&database(&directory)).await;
        session
            .player
            .rename_playlist(lists[1], "renamed".to_owned())
            .await
            .expect("exists");
        assert_eq!(state(&session.player).playlists[1].name(), "renamed");
        drop(session);

        let session = open(&database(&directory));
        let after = state(&session.player);

        assert_eq!(after.playlists[0].name(), "first");
        assert_eq!(after.playlists[1].name(), "renamed");
    }

    #[tokio::test]
    async fn moving_a_playlist_changes_the_tab_order_and_it_survives_reopening() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, _) = furnished(&database(&directory)).await;
        let third = session
            .player
            .create_playlist("third".to_owned())
            .await
            .expect("runs");
        let order = |state: &PlayerState| -> Vec<PlaylistId> {
            state.playlists.iter().map(|list| list.id()).collect()
        };

        session
            .player
            .move_playlist_before(third, Some(lists[0]))
            .await
            .expect("exists");
        assert_eq!(order(&state(&session.player)), [third, lists[0], lists[1]]);
        session
            .player
            .move_playlist_before(lists[0], None)
            .await
            .expect("exists");
        assert_eq!(order(&state(&session.player)), [third, lists[1], lists[0]]);
        drop(session);

        let session = open(&database(&directory));

        assert_eq!(order(&state(&session.player)), [third, lists[1], lists[0]]);
    }

    #[tokio::test]
    async fn a_deleted_playlist_does_not_come_back_and_takes_its_queue_places() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        player
            .enqueue(lists[0], vec![entries[1]], None)
            .await
            .expect("exists");
        player
            .enqueue(lists[1], vec![entries[3]], None)
            .await
            .expect("exists");

        player.delete_playlist(lists[0]).await.expect("exists");

        let now = state(player);
        assert_eq!(now.playlists.len(), 1);
        assert_eq!(
            now.queue
                .iter()
                .filter_map(|at| Some(at.item.entry()?.entry))
                .collect::<Vec<_>>(),
            [entries[3]]
        );
        assert!(matches!(
            player.delete_playlist(lists[0]).await,
            Err(aeri_player::PlayerError::Sequence(_))
        ));
        drop(session);

        let session = open(&database(&directory));
        let after = state(&session.player);

        assert_eq!(after.playlists.len(), 1);
        assert_eq!(after.playlists[0].id(), lists[1]);
        assert_eq!(after.queue.len(), 1);
    }

    #[tokio::test]
    async fn deleting_the_active_playlist_leaves_none_active() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, _) = furnished(&database(&directory)).await;
        assert_eq!(state(&session.player).active, Some(lists[0]));

        session
            .player
            .delete_playlist(lists[0])
            .await
            .expect("exists");

        assert_eq!(state(&session.player).active, None);
    }

    #[tokio::test]
    async fn deleting_the_playlist_that_holds_the_current_entry_keeps_it_playing() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        let player = &session.player;
        let mut playback = player.playback();
        player
            .play_entry(lists[0], entries[0])
            .await
            .expect("plays");
        until_active(&mut playback).await;

        player.delete_playlist(lists[0]).await.expect("exists");

        assert!(matches!(*playback.borrow(), PlaybackState::Active { .. }));
        let now = state(player);
        assert_eq!(
            now.current,
            Some(Item::Entry(Position {
                playlist: lists[0],
                entry: entries[0]
            }))
        );
        assert_eq!(now.playlists.len(), 1);
        drop(session);

        let session = open(&database(&directory));
        assert_eq!(state(&session.player).resume, None);
    }

    /// The loudest sample of `entry` played through to the end.
    async fn loudest(session: &Session, list: PlaylistId, entry: EntryId) -> f32 {
        let mut playback = session.player.playback();
        session.player.play_entry(list, entry).await.expect("plays");
        session.observer.release();
        timeout(
            PATIENCE,
            playback.wait_for(|state| matches!(state, PlaybackState::Stopped)),
        )
        .await
        .expect("it finished in time")
        .expect("the engine is running");
        session
            .observer
            .played()
            .iter()
            .fold(0.0_f32, |loudest, sample| loudest.max(sample.abs()))
    }

    async fn one_track(database: &Path, file: &str) -> (Session, PlaylistId, EntryId) {
        let session = open(database);
        let list = session
            .player
            .create_playlist("list".to_owned())
            .await
            .expect("runs");
        let entries = session
            .player
            .append_tracks(list, vec![song(file)])
            .await
            .expect("exists");
        (session, list, entries[0])
    }

    #[tokio::test]
    async fn the_stored_volume_is_applied_to_the_engine_when_the_player_opens() {
        let loud = tempfile::tempdir().expect("a directory");
        let quiet = tempfile::tempdir().expect("a directory");
        let (session, ..) = one_track(&database(&quiet), "sine.flac").await;
        session
            .player
            .set_volume(Volume::from_linear(0.5).expect("a volume"))
            .await
            .expect("runs");
        drop(session);

        let (session, list, entry) = one_track_again(&database(&quiet));
        let halved = loudest(&session, list, entry).await;
        let (unity_session, list, entry) = one_track(&database(&loud), "sine.flac").await;
        let full = loudest(&unity_session, list, entry).await;

        assert!(halved > 0.0);
        assert!(halved < full * 0.6, "{halved} against {full}");
        assert!(halved > full * 0.4, "{halved} against {full}");
    }

    /// A player over a database that already holds one playlist with one entry.
    fn one_track_again(database: &Path) -> (Session, PlaylistId, EntryId) {
        let session = open(database);
        let state = state(&session.player);
        let list = state.playlists[0].id();
        let entry = state.playlists[0].entries()[0].id;
        (session, list, entry)
    }

    #[tokio::test]
    async fn the_stored_replay_gain_mode_is_applied_to_the_engine_when_the_player_opens() {
        let applied = tempfile::tempdir().expect("a directory");
        let stored = tempfile::tempdir().expect("a directory");
        let (session, ..) = one_track(&database(&stored), "sine-rg.flac").await;
        session
            .player
            .set_replay_gain(ReplayGainMode::Off)
            .await
            .expect("runs");
        drop(session);

        let (session, list, entry) = one_track_again(&database(&stored));
        let unchanged = loudest(&session, list, entry).await;
        let (default_session, list, entry) = one_track(&database(&applied), "sine-rg.flac").await;
        let attenuated = loudest(&default_session, list, entry).await;

        assert!(
            unchanged > attenuated * 1.2,
            "{unchanged} against {attenuated}"
        );
    }

    #[tokio::test]
    async fn a_stopped_player_has_nothing_to_resume() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .play_entry(lists[0], entries[1])
            .await
            .expect("plays");
        session.player.stop().await.expect("stops");
        drop(session);

        let session = open(&database(&directory));

        assert_eq!(state(&session.player).resume, None);
    }

    #[tokio::test]
    async fn a_restored_shuffled_session_resumes_the_same_entry() {
        let directory = tempfile::tempdir().expect("a directory");
        let (session, lists, entries) = furnished(&database(&directory)).await;
        session
            .player
            .set_order(PlaybackOrder::Shuffle)
            .await
            .expect("runs");
        session
            .player
            .play_entry(lists[0], entries[2])
            .await
            .expect("plays");
        drop(session);

        let session = open(&database(&directory));
        let restored = state(&session.player);
        assert_eq!(restored.order, PlaybackOrder::Shuffle);
        session.player.play().await.expect("plays");

        until(&session.player, "the entry to play", |state| {
            state
                .current
                .as_ref()
                .and_then(Item::entry)
                .is_some_and(|position| position.entry == entries[2])
        })
        .await;
    }

    #[tokio::test]
    async fn an_entry_whose_file_cannot_be_opened_is_kept_and_skipped() {
        let directory = tempfile::tempdir().expect("a directory");
        let session = open(&database(&directory));
        let list = session
            .player
            .create_playlist("list".to_owned())
            .await
            .expect("runs");
        let entries = session
            .player
            .append_tracks(list, vec![song("vanished.flac"), song("sine.flac")])
            .await
            .expect("exists");
        drop(session);

        let session = open(&database(&directory));
        assert_eq!(entry_ids(&state(&session.player), 0), entries);
        session.player.play().await.expect("the second entry plays");

        until(&session.player, "the second entry", |state| {
            state
                .current
                .as_ref()
                .and_then(Item::entry)
                .is_some_and(|position| position.entry == entries[1])
        })
        .await;
        assert_eq!(entry_ids(&state(&session.player), 0), entries);
    }

    #[tokio::test]
    async fn the_library_is_the_players_and_scans_through_it() {
        let directory = tempfile::tempdir().expect("a directory");
        let music = directory.path().join("music");
        fs_err::create_dir(&music).expect("a directory");
        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac"),
            music.join("a.flac"),
        )
        .expect("the fixture is copied");
        let session = open(&database(&directory));

        let report = session.player.scan(music).await.expect("scans");

        assert_eq!(report.added, 1);
        assert_eq!(session.player.library().borrow().tracks().len(), 1);
    }

    #[tokio::test]
    async fn appending_paths_reads_them_through_the_library() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("song.mp3");
        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/id3v23-utf16.mp3"),
            &file,
        )
        .expect("the fixture is copied");
        let session = open(&database(&directory));
        let list = session
            .player
            .create_playlist("list".to_owned())
            .await
            .expect("runs");

        let added = session
            .player
            .append(list, vec![file.clone(), directory.path().join("gone.mp3")])
            .await
            .expect("appends");
        drop(session);

        let session = open(&database(&directory));
        let after = state(&session.player);
        assert_eq!(entry_ids(&after, 0), added);
        let entries = after.playlists[0].entries();
        assert!(entries[0].track.tags.title().is_some());
        assert!(entries[1].track.tags.iter().next().is_none());
        let resolved = fs_err::canonicalize(directory.path()).expect("it is there");
        assert_eq!(
            entries[1].track.source,
            Source::File(resolved.join("gone.mp3"))
        );
    }

    /// The order `append` can meet: it has its tracks from the library, and the library reads a
    /// file again and publishes before the player thread is sent them.
    #[tokio::test]
    async fn an_added_entry_shows_the_newest_tags() {
        let directory = tempfile::tempdir().expect("a directory");
        let music = directory.path().join("music");
        fs_err::create_dir(&music).expect("a directory");
        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/id3v23-utf16.mp3"),
            music.join("a.mp3"),
        )
        .expect("the fixture is copied");
        let session = open(&database(&directory));
        session.player.scan(music).await.expect("scans");
        let newest = Arc::clone(&session.player.library().borrow().tracks()[0]);
        let older = Arc::new(Track::new(newest.source.clone()));
        let list = session
            .player
            .create_playlist("list".to_owned())
            .await
            .expect("runs");
        // `scan` answers before the library announces its snapshot. An append by path is
        // answered after it, so the player thread has seen the change before `older` arrives.
        session.player.append(list, Vec::new()).await.expect("runs");

        session
            .player
            .append_tracks(list, vec![older])
            .await
            .expect("exists");

        assert_eq!(
            state(&session.player).playlists[0].entries()[0].track,
            newest
        );
    }

    #[tokio::test]
    async fn an_added_entry_the_library_does_not_have_keeps_its_own_tags() {
        let directory = tempfile::tempdir().expect("a directory");
        let session = open(&database(&directory));
        let list = session
            .player
            .create_playlist("list".to_owned())
            .await
            .expect("runs");
        let own = Arc::new(Track {
            tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from("Own"))]),
            ..Track::new(Source::File(PathBuf::from("elsewhere.flac")))
        });

        session
            .player
            .append_tracks(list, vec![Arc::clone(&own)])
            .await
            .expect("exists");

        assert_eq!(state(&session.player).playlists[0].entries()[0].track, own);
    }

    #[test]
    fn dropping_every_handle_joins_the_library_too() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = database(&directory);
        let (done, finished) = channel();

        let dropper = thread::Builder::new()
            .name("test-dropper".into())
            .spawn(move || {
                let session = open(&path);
                let clone = session.player.clone();
                drop(session);
                drop(clone);
                done.send(()).expect("the test is listening");
            })
            .expect("the thread starts");

        finished
            .recv_timeout(PATIENCE)
            .expect("the drop returns once every thread has exited");
        dropper.join().expect("the dropper finishes");
    }

    #[test]
    fn a_player_over_a_fake_sink_hands_out_the_default_fallbacks() {
        let directory = tempfile::tempdir().expect("a directory");

        let session = open(&database(&directory));

        assert_eq!(
            session.player.fallbacks(),
            aeri_player::Fallbacks::defaults()
        );
        assert_eq!(
            session.player.clone().fallbacks(),
            session.player.fallbacks()
        );
    }
}
