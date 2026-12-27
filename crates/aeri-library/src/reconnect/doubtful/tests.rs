use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aeri_core::{PlaybackOrder, ReplayGainMode, Source, Track, Volume};

use super::DoubtfulMatch;
use crate::testing::World;
use crate::{Edit, Library, LibraryEvent, Resume, State, StoredItem};

const SONG: &str = "id3v24-multi-artist.mp3";

fn hold(world: &World, paths: &[&Path]) {
    world
        .library
        .edit(Edit::CreatePlaylist {
            id: 1,
            name: "mine".to_owned(),
        })
        .expect("sent");
    let entries = (1..).zip(paths.iter().map(|path| path.to_path_buf()));
    world
        .library
        .edit(Edit::Insert {
            playlist: 1,
            before: None,
            entries: entries.collect(),
        })
        .expect("sent");
    // Stored before a test writes through its own connection, which the writer would refuse.
    world.library.session().expect("loads");
}

async fn scan(world: &World, folder: &Path) {
    world.library.scan(folder.to_owned()).await.expect("scans");
}

fn path_of(track: &Track) -> PathBuf {
    match &track.source {
        Source::File(path) => path.clone(),
        other => panic!("{other:?}"),
    }
}

/// Each match as the track's path and its candidates'.
fn paths(matches: &[DoubtfulMatch]) -> Vec<(PathBuf, Vec<PathBuf>)> {
    matches
        .iter()
        .map(|found| {
            let candidates = found.candidates.iter().map(|track| path_of(track));
            (path_of(&found.track), candidates.collect())
        })
        .collect()
}

async fn listed(world: &World) -> Vec<(PathBuf, Vec<PathBuf>)> {
    paths(&world.library.doubtful_matches().await.expect("lists"))
}

/// A library folder with a held track, renamed outside aeri, and the new one scanned.
async fn renamed_library_folder() -> (World, PathBuf, PathBuf) {
    let world = World::new();
    let folders = ["before", "after"].map(|name| world.music().join(name));
    let old = world.put(SONG, "before/song.mp3");
    scan(&world, &folders[0]).await;
    hold(&world, &[&old]);
    fs_err::rename(&folders[0], &folders[1]).expect("renamed");
    scan(&world, &folders[1]).await;
    (world, old, folders[1].join("song.mp3"))
}

#[tokio::test]
async fn the_tracks_of_a_renamed_library_folder_are_listed() {
    let (world, old, new) = renamed_library_folder().await;

    let found = listed(&world).await;

    assert_eq!(found, [(old, vec![new])]);
}

/// A held track whose file is gone beside two copies of it, so that no scan chooses.
async fn two_candidates() -> (World, PathBuf, [PathBuf; 2]) {
    let world = World::new();
    let old = world.put(SONG, "song.mp3");
    scan(&world, &world.music()).await;
    hold(&world, &[&old]);
    let copies = ["a.mp3", "b.mp3"].map(|name| world.put(SONG, name));
    scan(&world, &world.music()).await;
    fs_err::remove_file(&old).expect("removed");
    scan(&world, &world.music()).await;
    (world, old, copies)
}

#[tokio::test]
async fn a_track_with_several_candidates_has_them_all() {
    let (world, old, copies) = two_candidates().await;

    let found = listed(&world).await;

    assert_eq!(found, [(old, copies.to_vec())]);
}

#[tokio::test]
async fn a_track_that_no_playlist_holds_is_not_listed() {
    let world = World::new();
    let folders = ["before", "after"].map(|name| world.music().join(name));
    world.put(SONG, "before/song.mp3");
    scan(&world, &folders[0]).await;
    fs_err::rename(&folders[0], &folders[1]).expect("renamed");
    scan(&world, &folders[1]).await;

    assert_eq!(listed(&world).await, []);
}

/// A track that nothing but `refers` refers to, renamed outside aeri with its library folder.
async fn renamed_after(refers: impl FnOnce(PathBuf) -> Edit) -> (World, PathBuf, PathBuf) {
    let world = World::new();
    let folders = ["before", "after"].map(|name| world.music().join(name));
    let old = world.put(SONG, "before/song.mp3");
    scan(&world, &folders[0]).await;
    world.library.edit(refers(old.clone())).expect("sent");
    world.library.session().expect("loads");
    fs_err::rename(&folders[0], &folders[1]).expect("renamed");
    scan(&world, &folders[1]).await;
    (world, old, folders[1].join("song.mp3"))
}

#[tokio::test]
async fn a_track_that_only_the_queue_holds_is_listed() {
    let (world, old, new) =
        renamed_after(|path| Edit::SetQueue(vec![StoredItem::Track(path)])).await;

    assert_eq!(listed(&world).await, [(old, vec![new])]);
}

#[tokio::test]
async fn a_track_that_was_playing_on_its_own_is_listed() {
    let (world, old, new) = renamed_after(|path| {
        Edit::SetState(State {
            active: None,
            cursor: None,
            resume: Some(Resume {
                item: StoredItem::Track(path),
                position: Duration::ZERO,
            }),
            order: PlaybackOrder::Default,
            volume: Volume::UNITY,
            replay_gain: ReplayGainMode::default(),
        })
    })
    .await;

    assert_eq!(listed(&world).await, [(old, vec![new])]);
}

#[tokio::test]
async fn a_track_whose_file_is_there_is_not_listed() {
    let world = World::new();
    let old = world.put(SONG, "song.mp3");
    scan(&world, &world.music()).await;
    hold(&world, &[&old]);
    world.put(SONG, "copy.mp3");
    scan(&world, &world.music()).await;

    assert_eq!(listed(&world).await, []);
}

#[tokio::test]
async fn a_file_that_has_gone_again_is_not_a_candidate() {
    let (world, old, [first, second]) = two_candidates().await;
    fs_err::remove_file(first).expect("removed");

    assert_eq!(listed(&world).await, [(old, vec![second])]);
}

#[tokio::test]
async fn a_file_of_another_length_is_not_a_candidate() {
    let (world, old, [first, second]) = two_candidates().await;
    world
        .raw()
        .execute(
            "UPDATE track SET duration_ns = duration_ns + 1 WHERE path = ?1",
            [first.as_os_str().as_bytes()],
        )
        .expect("lengthened");

    assert_eq!(listed(&world).await, [(old, vec![second])]);
}

/// The renamed library folder, with its old row as a scan left it before audio was stored.
async fn missing_from_before_audio_was_stored() -> (World, PathBuf, PathBuf) {
    let (world, old, new) = renamed_library_folder().await;
    world
        .raw()
        .execute(
            "UPDATE track SET audio = NULL, missing = 1 WHERE path = ?1",
            [old.as_os_str().as_bytes()],
        )
        .expect("forgotten");
    (world, old, new)
}

#[tokio::test]
async fn a_track_without_stored_audio_is_listed_by_its_tags_format_and_length() {
    let (world, old, new) = missing_from_before_audio_was_stored().await;

    assert_eq!(listed(&world).await, [(old, vec![new])]);
}

#[tokio::test]
async fn without_stored_audio_another_title_format_or_length_is_no_match() {
    for change in [
        "UPDATE tag SET value = 'x' WHERE field = 'TITLE' AND track_id = ?1",
        "UPDATE tag SET value = 'x' WHERE field = 'ARTIST' AND track_id = ?1",
        "UPDATE tag SET value = 'x' WHERE field = 'ALBUM' AND track_id = ?1",
        "UPDATE track SET codec = 'flac' WHERE id = ?1",
        "UPDATE track SET duration_ns = duration_ns + 1 WHERE id = ?1",
    ] {
        let (world, _, new) = missing_from_before_audio_was_stored().await;
        let raw = world.raw();
        let id: i64 = raw
            .query_row(
                "SELECT id FROM track WHERE path = ?1",
                [new.as_os_str().as_bytes()],
                |row| row.get(0),
            )
            .expect("the new row");
        assert_ne!(raw.execute(change, [id]).expect("changed"), 0, "{change}");

        assert_eq!(listed(&world).await, [], "{change}");
    }
}

fn held(world: &World) -> Vec<PathBuf> {
    world.library.session().expect("loads").playlists[0]
        .entries
        .iter()
        .map(|entry| path_of(&entry.track))
        .collect()
}

fn shown(world: &World) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = world
        .snapshot()
        .iter()
        .map(|track| path_of(track))
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn an_accepted_match_moves_the_track_and_tells_of_it_first() {
    let (world, old, new) = renamed_library_folder().await;
    let database = world.database();
    let World { directory, library } = world;
    drop(library);
    let (events, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let library = Library::open(&database, events).expect("opens");
    let world = World { directory, library };
    let asked = vec![(old, new.clone())];

    let moved = world.library.accept_matches(asked.clone()).await;

    assert_eq!(moved.expect("accepts"), asked);
    assert_eq!(held(&world), std::slice::from_ref(&new));
    assert_eq!(shown(&world), [new]);
    assert_eq!(inbox.try_recv(), Ok(LibraryEvent::Moved(asked)));
    assert_eq!(inbox.try_recv(), Ok(LibraryEvent::Changed));
}

#[tokio::test]
async fn a_pair_that_is_not_a_match_moves_nothing() {
    let (world, old, copies) = two_candidates().await;
    let elsewhere = world.put("no-tags.flac", "other.flac");
    scan(&world, &world.music()).await;

    let moved = world
        .library
        .accept_matches(vec![
            (old.clone(), elsewhere),
            (copies[0].clone(), old.clone()),
        ])
        .await;

    assert_eq!(moved.expect("accepts"), []);
    assert_eq!(held(&world), [old]);
}

#[tokio::test]
async fn a_track_or_a_file_named_twice_is_moved_once() {
    let world = World::new();
    let old = ["one.mp3", "two.mp3"].map(|name| world.put(SONG, name));
    scan(&world, &world.music()).await;
    hold(&world, &[&old[0], &old[1]]);
    let new = ["a.mp3", "b.mp3", "c.mp3"].map(|name| world.put(SONG, name));
    scan(&world, &world.music()).await;
    for file in &old {
        fs_err::remove_file(file).expect("removed");
    }
    let pair = |track: usize, file: usize| (old[track].clone(), new[file].clone());

    let moved = world
        .library
        .accept_matches(vec![pair(0, 0), pair(0, 1), pair(1, 0), pair(1, 2)])
        .await;

    assert_eq!(moved.expect("accepts"), [pair(0, 0), pair(1, 2)]);
    assert_eq!(held(&world), [new[0].clone(), new[2].clone()]);
}

/// Each listed track's path, and whether it has been dismissed.
async fn dismissed(world: &World) -> Vec<(PathBuf, bool)> {
    world
        .library
        .doubtful_matches()
        .await
        .expect("lists")
        .iter()
        .map(|found| (path_of(&found.track), found.dismissed))
        .collect()
}

async fn dismiss(world: &World, path: &Path) {
    world
        .library
        .dismiss_matches(vec![path.to_owned()])
        .await
        .expect("dismisses");
}

#[tokio::test]
async fn a_dismissed_track_is_still_listed_and_stays_dismissed_after_reopening() {
    let (world, old, _) = renamed_library_folder().await;

    dismiss(&world, &old).await;
    assert_eq!(dismissed(&world).await, [(old.clone(), true)]);

    let world = world.reopened();
    scan(&world, &world.music().join("after")).await;
    assert_eq!(dismissed(&world).await, [(old, true)]);
}

#[tokio::test]
async fn a_dismissed_track_found_by_a_scan_and_lost_again_is_not_dismissed() {
    let (world, old, new) = renamed_library_folder().await;
    let [before, after] = ["before", "after"].map(|name| world.music().join(name));
    dismiss(&world, &old).await;

    fs_err::rename(&after, &before).expect("renamed back");
    scan(&world, &before).await;
    fs_err::rename(&before, &after).expect("renamed again");
    scan(&world, &after).await;

    assert!(new.exists());
    assert_eq!(dismissed(&world).await, [(old, false)]);
}

#[tokio::test]
async fn a_dismissed_track_that_is_reconnected_and_lost_again_is_not_dismissed() {
    let (world, old, new) = renamed_library_folder().await;
    let [before, after] = ["before", "after"].map(|name| world.music().join(name));
    dismiss(&world, &old).await;
    world
        .library
        .accept_matches(vec![(old.clone(), new.clone())])
        .await
        .expect("accepts");

    fs_err::rename(&after, &before).expect("renamed back");
    scan(&world, &before).await;

    assert_eq!(dismissed(&world).await, [(new, false)]);
}

#[tokio::test]
async fn a_lone_candidate_is_given_unasked_unless_another_track_has_only_it_too() {
    let (world, _, new) = renamed_library_folder().await;
    let found = world.library.doubtful_matches().await.expect("lists");
    assert_eq!(
        found[0].unasked.as_ref().map(|track| path_of(track)),
        Some(new)
    );

    let (world, _, _) = two_candidates().await;
    let found = world.library.doubtful_matches().await.expect("lists");
    assert!(found[0].unasked.is_none());

    let world = World::new();
    let old = ["one.mp3", "two.mp3"].map(|name| world.put(SONG, name));
    scan(&world, &world.music()).await;
    hold(&world, &[&old[0], &old[1]]);
    world.put(SONG, "a.mp3");
    scan(&world, &world.music()).await;
    for file in &old {
        fs_err::remove_file(file).expect("removed");
    }
    let found = world.library.doubtful_matches().await.expect("lists");
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|found| found.unasked.is_none()));
}
