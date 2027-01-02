use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{PlaybackOrder, ReplayGainMode, Source, Volume};

use super::*;
use crate::testing::World;

fn playlist(world: &World, id: u64, name: &str) {
    world
        .library
        .edit(Edit::CreatePlaylist {
            id,
            name: name.to_owned(),
        })
        .expect("queued");
}

fn append(world: &World, playlist: u64, entries: &[(u64, &PathBuf)]) {
    world
        .library
        .edit(Edit::Insert {
            playlist,
            before: None,
            entries: entries
                .iter()
                .map(|(id, path)| (*id, (*path).clone()))
                .collect(),
        })
        .expect("queued");
}

fn ids(world: &World, playlist: usize) -> Vec<u64> {
    let session = world.library.session().expect("loads");
    session.playlists[playlist]
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect()
}

/// A playlist 1 holding entries 10, 11, 12 and 13 over three files that the library has read.
async fn four_entries() -> (World, Vec<PathBuf>) {
    let world = World::new();
    let paths = vec![
        world.put("no-tags.flac", "a.flac"),
        world.put("no-tags.mp3", "b.mp3"),
        world.put("id3v23-utf16.mp3", "c.mp3"),
    ];
    world.library.tracks(paths.clone()).await.expect("resolves");
    playlist(&world, 1, "main");
    append(
        &world,
        1,
        &[
            (10, &paths[0]),
            (11, &paths[1]),
            (12, &paths[2]),
            (13, &paths[0]),
        ],
    );
    (world, paths)
}

fn state() -> State<PathBuf> {
    State {
        active: Some(1),
        cursor: Some(12),
        resume: Some(Resume {
            item: StoredItem::Entry(12),
            position: Duration::from_millis(83_500),
        }),
        order: PlaybackOrder::RepeatPlaylist,
        volume: Volume::from_linear(0.5).expect("a volume"),
        replay_gain: ReplayGainMode::Track,
    }
}

fn entries(ids: &[u64]) -> Vec<StoredItem<PathBuf>> {
    ids.iter().copied().map(StoredItem::Entry).collect()
}

/// The queued entries; a track on its own is not one.
fn entry_queue(session: &Session) -> Vec<u64> {
    session
        .queue
        .iter()
        .filter_map(|item| match item {
            StoredItem::Entry(id) => Some(*id),
            StoredItem::Track(_) => None,
        })
        .collect()
}

fn queued(world: &World) -> Vec<u64> {
    entry_queue(&world.library.session().expect("loads"))
}

/// The stored state with a track on its own named by its path, as it is written.
fn stored_state(session: &Session) -> Option<State<PathBuf>> {
    let state = session.state.clone()?;
    Some(State {
        active: state.active,
        cursor: state.cursor,
        resume: state.resume.map(|resume| Resume {
            item: match resume.item {
                StoredItem::Entry(id) => StoredItem::Entry(id),
                StoredItem::Track(track) => {
                    StoredItem::Track(track.source.file().expect("a file").to_owned())
                }
            },
            position: resume.position,
        }),
        order: state.order,
        volume: state.volume,
        replay_gain: state.replay_gain,
    })
}

#[test]
fn nothing_stored_is_an_empty_session() {
    let world = World::new();

    let session = world.library.session().expect("loads");

    assert_eq!(session.playlists.len(), 0);
    assert_eq!(session.queue.len(), 0);
    assert!(session.state.is_none());
}

#[test]
fn playlists_come_back_in_the_order_they_were_created_with_their_ids_and_names() {
    let world = World::new();
    playlist(&world, 7, "made first");
    playlist(&world, 3, "made second");

    let session = world.library.session().expect("loads");

    let found: Vec<_> = session
        .playlists
        .iter()
        .map(|list| (list.id, list.name.as_str()))
        .collect();
    assert_eq!(found, [(7, "made first"), (3, "made second")]);
}

#[tokio::test]
async fn entries_come_back_in_order_with_their_ids_and_tracks() {
    let (world, paths) = four_entries().await;

    let session = world.library.session().expect("loads");

    let entries = &session.playlists[0].entries;
    assert_eq!(ids(&world, 0), [10, 11, 12, 13]);
    assert_eq!(entries[0].track.source, Source::File(paths[0].clone()));
    assert_eq!(entries[2].track.source, Source::File(paths[2].clone()));
    assert!(entries[2].track.tags.title().is_some());
}

#[tokio::test]
async fn an_entry_for_a_file_that_is_present_shares_the_snapshots_track() {
    let (world, _) = four_entries().await;

    let session = world.library.session().expect("loads");

    let shared = world
        .snapshot()
        .iter()
        .filter(|track| {
            session.playlists[0]
                .entries
                .iter()
                .any(|entry| Arc::ptr_eq(&entry.track, track))
        })
        .count();
    assert_eq!(shared, 3);
}

#[tokio::test]
async fn two_entries_for_one_file_share_one_track() {
    let (world, _) = four_entries().await;

    let session = world.library.session().expect("loads");

    let entries = &session.playlists[0].entries;
    assert!(Arc::ptr_eq(&entries[0].track, &entries[3].track));
}

#[tokio::test]
async fn an_entry_for_a_file_that_is_gone_keeps_the_tags_it_had() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world.library.scan(world.music()).await.expect("scans");
    playlist(&world, 1, "main");
    append(&world, 1, &[(5, &path)]);
    world.keep_music_there();
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(world.snapshot().len(), 0);

    let session = world.library.session().expect("loads");

    assert_eq!(session.playlists[0].entries.len(), 1);
    assert!(session.playlists[0].entries[0].track.tags.title().is_some());
}

#[test]
fn an_entry_for_a_path_the_library_never_saw_is_kept_with_no_tags() {
    let world = World::new();
    let path = world.music().join("never.flac");
    playlist(&world, 1, "main");
    append(&world, 1, &[(5, &path)]);

    let session = world.library.session().expect("loads");

    let track = &session.playlists[0].entries[0].track;
    assert_eq!(track.source, Source::File(path));
    assert!(track.tags.iter().next().is_none());
    assert_eq!(world.snapshot().len(), 0);
}

#[tokio::test]
async fn appending_twice_puts_the_second_batch_after_the_first() {
    let (world, paths) = four_entries().await;

    append(&world, 1, &[(14, &paths[1])]);

    assert_eq!(ids(&world, 0), [10, 11, 12, 13, 14]);
}

#[tokio::test]
async fn an_entry_moved_before_another_goes_just_before_it() {
    let (world, _) = four_entries().await;

    world
        .library
        .edit(Edit::MoveBefore {
            playlist: 1,
            entry: 13,
            before: Some(11),
        })
        .expect("queued");

    assert_eq!(ids(&world, 0), [10, 13, 11, 12]);
}

#[tokio::test]
async fn an_entry_moved_before_the_first_becomes_the_first() {
    let (world, _) = four_entries().await;

    world
        .library
        .edit(Edit::MoveBefore {
            playlist: 1,
            entry: 12,
            before: Some(10),
        })
        .expect("queued");

    assert_eq!(ids(&world, 0), [12, 10, 11, 13]);
}

#[tokio::test]
async fn an_entry_moved_to_no_entry_goes_to_the_end() {
    let (world, _) = four_entries().await;

    world
        .library
        .edit(Edit::MoveBefore {
            playlist: 1,
            entry: 10,
            before: None,
        })
        .expect("queued");

    assert_eq!(ids(&world, 0), [11, 12, 13, 10]);
}

#[tokio::test]
async fn entries_removed_leave_the_rest_in_order() {
    let (world, _) = four_entries().await;

    world
        .library
        .edit(Edit::Remove {
            playlist: 1,
            entries: vec![11, 13],
        })
        .expect("queued");

    assert_eq!(ids(&world, 0), [10, 12]);
}

#[tokio::test]
async fn removing_an_entry_removes_it_from_the_queue() {
    let (world, _) = four_entries().await;
    world
        .library
        .edit(Edit::SetQueue(entries(&[12, 10, 12])))
        .expect("queued");

    world
        .library
        .edit(Edit::Remove {
            playlist: 1,
            entries: vec![12],
        })
        .expect("queued");

    assert_eq!(queued(&world), [10]);
}

#[tokio::test]
async fn the_queue_is_replaced_whole_and_may_hold_an_entry_twice() {
    let (world, _) = four_entries().await;

    world
        .library
        .edit(Edit::SetQueue(entries(&[13, 10, 13])))
        .expect("queued");
    assert_eq!(queued(&world), [13, 10, 13]);

    world
        .library
        .edit(Edit::SetQueue(entries(&[11])))
        .expect("queued");
    assert_eq!(queued(&world), [11]);

    world
        .library
        .edit(Edit::SetQueue(Vec::new()))
        .expect("queued");
    assert_eq!(world.library.session().expect("loads").queue.len(), 0);
}

#[tokio::test]
async fn the_state_comes_back_as_it_was_written() {
    let (world, _) = four_entries().await;

    world.library.edit(Edit::SetState(state())).expect("queued");

    assert_eq!(
        stored_state(&world.library.session().expect("loads")),
        Some(state())
    );
}

#[tokio::test]
async fn a_state_with_nothing_to_resume_comes_back_so() {
    let (world, _) = four_entries().await;
    let state = State {
        active: None,
        resume: None,
        ..state()
    };

    world
        .library
        .edit(Edit::SetState(state.clone()))
        .expect("queued");

    assert_eq!(
        stored_state(&world.library.session().expect("loads")),
        Some(state)
    );
}

#[tokio::test]
async fn writing_the_state_again_replaces_it() {
    let (world, _) = four_entries().await;
    world.library.edit(Edit::SetState(state())).expect("queued");
    let later = State {
        order: PlaybackOrder::Shuffle,
        ..state()
    };

    world
        .library
        .edit(Edit::SetState(later.clone()))
        .expect("queued");

    assert_eq!(
        stored_state(&world.library.session().expect("loads")),
        Some(later)
    );
    let rows: i64 = world
        .raw()
        .query_row("SELECT COUNT(*) FROM player_state", [], |row| row.get(0))
        .expect("counted");
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn a_state_with_names_this_version_does_not_know_falls_back_to_the_defaults() {
    let (world, _) = four_entries().await;
    world.library.edit(Edit::SetState(state())).expect("queued");
    world.library.session().expect("the edit is written");
    world
        .raw()
        .execute(
            "UPDATE player_state SET playback_order = 'sideways', replay_gain = 'loud', volume = 7.0",
            [],
        )
        .expect("updated");

    let loaded = world
        .library
        .session()
        .expect("loads")
        .state
        .expect("a state");

    assert_eq!(loaded.order, PlaybackOrder::default());
    assert_eq!(loaded.replay_gain, ReplayGainMode::default());
    assert_eq!(loaded.volume, Volume::UNITY);
}

#[tokio::test]
async fn everything_survives_closing_and_opening_the_library() {
    let (world, paths) = four_entries().await;
    world
        .library
        .edit(Edit::SetQueue(entries(&[11, 13])))
        .expect("queued");
    world.library.edit(Edit::SetState(state())).expect("queued");

    let world = world.reopened();
    let session = world.library.session().expect("loads");

    assert_eq!(ids(&world, 0), [10, 11, 12, 13]);
    assert_eq!(entry_queue(&session), [11, 13]);
    assert_eq!(stored_state(&session), Some(state()));
    assert_eq!(
        session.playlists[0].entries[1].track.source,
        Source::File(paths[1].clone())
    );
}

#[tokio::test]
async fn edits_are_written_in_the_order_they_were_sent() {
    let (world, _) = four_entries().await;

    world
        .library
        .edit(Edit::Remove {
            playlist: 1,
            entries: vec![10],
        })
        .expect("queued");
    world
        .library
        .edit(Edit::MoveBefore {
            playlist: 1,
            entry: 13,
            before: Some(11),
        })
        .expect("queued");

    assert_eq!(ids(&world, 0), [13, 11, 12]);
}

#[tokio::test]
async fn an_edit_that_cannot_be_written_changes_nothing_and_later_edits_still_are() {
    let (world, paths) = four_entries().await;

    world
        .library
        .edit(Edit::Insert {
            playlist: 99,
            before: None,
            entries: vec![(50, paths[0].clone())],
        })
        .expect("queued");
    world
        .library
        .edit(Edit::SetQueue(entries(&[10, 777])))
        .expect("queued");
    append(&world, 1, &[(14, &paths[1])]);

    assert_eq!(ids(&world, 0), [10, 11, 12, 13, 14]);
    assert_eq!(world.library.session().expect("loads").queue.len(), 0);
}

#[test]
fn an_id_too_large_for_the_database_is_refused_and_leaves_nothing_behind() {
    let world = World::new();

    world
        .library
        .edit(Edit::CreatePlaylist {
            id: u64::MAX,
            name: "too big".to_owned(),
        })
        .expect("queued");

    assert_eq!(world.library.session().expect("loads").playlists.len(), 0);
}

#[tokio::test]
async fn a_query_is_stored_with_its_playlist_and_can_be_cleared() {
    let (world, _paths) = four_entries().await;
    assert_eq!(
        world.library.session().expect("loads").playlists[0].query,
        None
    );

    world
        .library
        .edit(Edit::SetQuery {
            playlist: 1,
            query: Some("artist:x sort:date".to_owned()),
        })
        .expect("queued");
    let stored = world.library.session().expect("loads");
    assert_eq!(
        stored.playlists[0].query.as_deref(),
        Some("artist:x sort:date")
    );

    world
        .library
        .edit(Edit::SetQuery {
            playlist: 1,
            query: None,
        })
        .expect("queued");
    assert_eq!(
        world.library.session().expect("loads").playlists[0].query,
        None
    );
}

#[tokio::test]
async fn a_reorder_rewrites_the_order_of_the_entries() {
    let (world, _paths) = four_entries().await;

    world
        .library
        .edit(Edit::Reorder {
            playlist: 1,
            entries: vec![13, 11, 10, 12],
        })
        .expect("queued");

    assert_eq!(ids(&world, 0), [13, 11, 10, 12]);
}

#[test]
fn renaming_a_playlist_changes_its_name_and_nothing_else() {
    let world = World::new();
    playlist(&world, 7, "first");
    playlist(&world, 3, "second");

    world
        .library
        .edit(Edit::RenamePlaylist {
            playlist: 3,
            name: "renamed".to_owned(),
        })
        .expect("queued");

    let session = world.library.session().expect("loads");
    let found: Vec<_> = session
        .playlists
        .iter()
        .map(|list| (list.id, list.name.as_str()))
        .collect();
    assert_eq!(found, [(7, "first"), (3, "renamed")]);
}

#[tokio::test]
async fn deleting_a_playlist_takes_its_entries_its_queue_places_and_its_hold_on_the_state() {
    let (world, paths) = four_entries().await;
    playlist(&world, 2, "other");
    append(&world, 2, &[(20, &paths[1])]);
    world
        .library
        .edit(Edit::SetQueue(entries(&[10, 20, 11])))
        .expect("queued");
    world.library.edit(Edit::SetState(state())).expect("queued");

    world
        .library
        .edit(Edit::DeletePlaylist { playlist: 1 })
        .expect("queued");

    let session = world.library.session().expect("loads");
    assert_eq!(session.playlists.len(), 1);
    assert_eq!(session.playlists[0].id, 2);
    assert_eq!(ids(&world, 0), [20]);
    assert_eq!(entry_queue(&session), [20]);
    let kept = session.state.expect("the state is still stored");
    assert_eq!(kept.active, None);
    assert_eq!(kept.resume, None);
}

#[test]
fn a_playlist_moved_before_another_comes_back_there() {
    let world = World::new();
    playlist(&world, 1, "a");
    playlist(&world, 2, "b");
    playlist(&world, 3, "c");
    let order = |world: &World| -> Vec<u64> {
        world
            .library
            .session()
            .expect("loads")
            .playlists
            .iter()
            .map(|list| list.id)
            .collect()
    };
    let move_before = |playlist: u64, before: Option<u64>| {
        world
            .library
            .edit(Edit::MovePlaylistBefore { playlist, before })
            .expect("queued");
    };

    move_before(3, Some(1));
    assert_eq!(order(&world), [3, 1, 2]);

    move_before(3, None);
    assert_eq!(order(&world), [1, 2, 3]);

    move_before(1, Some(3));
    assert_eq!(order(&world), [2, 1, 3]);
}
