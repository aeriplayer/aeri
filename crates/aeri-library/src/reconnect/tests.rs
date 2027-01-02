use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aeri_core::Source;
use rusqlite::Connection;
use tokio::sync::mpsc;

use super::*;
use crate::testing::{World, fixture};
use crate::{Edit, Library, ScanReport};

fn database() -> Connection {
    let directory = tempfile::tempdir().expect("a directory");
    crate::schema::connect(&directory.path().join("library.db")).expect("opens")
}

fn insert(connection: &Connection, id: i64, path: &str, codec: Option<&str>) {
    connection
        .execute(
            "INSERT INTO track (id, path, size, mtime_ns, codec) VALUES (?1, ?2, ?1, ?1, ?3)",
            params![id, path.as_bytes(), codec],
        )
        .expect("the row is inserted");
}

fn title(connection: &Connection, id: i64, value: &str) {
    connection
        .execute(
            "INSERT INTO tag (track_id, field, ordinal, value, source_key) \
             VALUES (?1, 'TITLE', 0, ?2, 'TITLE')",
            params![id, value],
        )
        .expect("the tag is inserted");
}

/// The path, size and title of every row.
fn rows(connection: &Connection) -> Vec<(i64, Vec<u8>, i64, Option<String>)> {
    connection
        .prepare(
            "SELECT track.id, path, size, value FROM track LEFT JOIN tag ON track_id = track.id \
             ORDER BY track.id",
        )
        .expect("prepares")
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("queries")
        .collect::<rusqlite::Result<_>>()
        .expect("the rows are there")
}

#[test]
fn joining_leaves_no_reference_to_the_row_that_goes() {
    let connection = database();
    let references: Vec<(String, String)> = connection
        .prepare(
            "SELECT m.name, f.\"from\" FROM sqlite_schema AS m \
             JOIN pragma_foreign_key_list(m.name) AS f \
             WHERE m.type = 'table' AND f.\"table\" = 'track'",
        )
        .expect("prepares")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("queries")
        .collect::<rusqlite::Result<_>>()
        .expect("the schema reads");
    assert_ne!(references, Vec::new());
    insert(&connection, 1, "/old", Some("flac"));
    insert(&connection, 2, "/new", Some("flac"));
    for (table, column) in &references {
        match (table.as_str(), column.as_str()) {
            ("tag", "track_id") => title(&connection, 2, "carried"),
            ("playlist_entry", "track_id") => connection
                .execute_batch(
                    "INSERT INTO playlist (id, name, position) VALUES (1, 'mine', 0);
                     INSERT INTO playlist_entry (id, playlist_id, position, track_id)
                         VALUES (1, 1, 0, 2);",
                )
                .expect("the entry is inserted"),
            ("queue", "track_id") => connection
                .execute_batch("INSERT INTO queue (position, track_id) VALUES (0, 2);")
                .expect("the place is inserted"),
            ("player_state", "current_track") => connection
                .execute_batch(
                    "INSERT INTO player_state \
                     (id, current_track, position_ns, playback_order, volume, replay_gain) \
                     VALUES (1, 2, 0, 'default', 1.0, 'album');",
                )
                .expect("the state is inserted"),
            ("play", "track_id") => connection
                .execute_batch("INSERT INTO play (track_id, began_ns) VALUES (2, 1);")
                .expect("the play is inserted"),
            _ => panic!("follow {table}.{column} in move_row, then give it a row here"),
        }
    }

    let joined = move_row(&connection, 1, Path::new("/new")).expect("joins");

    assert_eq!(joined, Some(2));
    for (table, column) in &references {
        let owners: Vec<i64> = connection
            .prepare(&format!("SELECT {column} FROM {table}"))
            .expect("prepares")
            .query_map([], |row| row.get(0))
            .expect("queries")
            .collect::<rusqlite::Result<_>>()
            .expect("the rows are there");
        assert_eq!(owners, [1], "{table}.{column}");
    }
}

#[test]
fn the_kept_row_takes_what_was_read_of_the_row_that_joins_it() {
    let connection = database();
    insert(&connection, 1, "/old", Some("flac"));
    insert(&connection, 2, "/new", Some("flac"));
    title(&connection, 1, "earlier");
    title(&connection, 2, "newer");

    move_row(&connection, 1, Path::new("/new")).expect("joins");

    assert_eq!(
        rows(&connection),
        [(1, b"/new".to_vec(), 2, Some("newer".to_owned()))]
    );
}

#[test]
fn a_row_that_was_never_read_takes_nothing_from_the_kept_one() {
    let connection = database();
    insert(&connection, 1, "/old", Some("flac"));
    insert(&connection, 2, "/new", None);
    title(&connection, 1, "earlier");

    move_row(&connection, 1, Path::new("/new")).expect("joins");

    assert_eq!(
        rows(&connection),
        [(1, b"/new".to_vec(), 1, Some("earlier".to_owned()))]
    );
}

#[test]
fn moving_a_row_to_its_own_path_keeps_it() {
    let connection = database();
    insert(&connection, 1, "/old", Some("flac"));

    let joined = move_row(&connection, 1, Path::new("/old")).expect("moves");

    assert_eq!(joined, None);
    assert_eq!(rows(&connection), [(1, b"/old".to_vec(), 1, None)]);
}

/// A scanned library with one FLAC, moved by hand from the first path to the second.
async fn moved() -> (World, PathBuf, PathBuf) {
    let world = World::new();
    let old = world.put("no-tags.flac", "old.flac");
    world.library.scan(world.music()).await.expect("scans");
    let new = world.music().join("new.flac");
    fs_err::rename(&old, &new).expect("renamed");
    (world, old, new)
}

fn entry_paths(library: &Library) -> Vec<Source> {
    library.session().expect("loads").playlists[0]
        .entries
        .iter()
        .map(|entry| entry.track.source.clone())
        .collect()
}

#[tokio::test]
async fn an_edit_that_names_the_old_path_ends_on_the_moved_track() {
    let (world, old, new) = moved().await;
    world
        .library
        .edit(Edit::CreatePlaylist {
            id: 1,
            name: "mine".to_owned(),
        })
        .expect("sent");
    world
        .library
        .reconnect(old.clone(), new.clone())
        .await
        .expect("reconnects");

    world
        .library
        .edit(Edit::Insert {
            playlist: 1,
            before: None,
            entries: vec![(1, old.clone())],
        })
        .expect("sent");

    assert_eq!(entry_paths(&world.library), [Source::File(new.clone())]);
    let tracks = world.library.tracks(vec![old]).await.expect("resolves");
    assert_eq!(tracks[0].source, Source::File(new));
}

#[tokio::test]
async fn the_move_is_told_before_the_change_that_shows_it() {
    let (world, old, new) = moved().await;
    let database = world.database();
    let World { directory, library } = world;
    drop(library);
    let (events, mut inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open(&database, events).expect("opens");

    library
        .reconnect(old.clone(), new.clone())
        .await
        .expect("reconnects");

    let told: Vec<LibraryEvent> = std::iter::from_fn(|| inbox.try_recv().ok())
        .filter(|event| matches!(event, LibraryEvent::Moved(_) | LibraryEvent::Changed))
        .collect();
    assert_eq!(
        told,
        [LibraryEvent::Moved(vec![(old, new)]), LibraryEvent::Changed]
    );
    drop(directory);
}

#[tokio::test]
async fn a_track_stored_under_a_linked_path_is_named_by_it() {
    let world = World::rooted();
    let target = world.put("no-tags.flac", "target.flac");
    let link = world.music().join("link.flac");
    fs_err::os::unix::fs::symlink(&target, &link).expect("linked");
    insert(&world.raw(), 9, link.to_str().expect("UTF-8"), Some("flac"));

    world
        .library
        .reconnect(link, target.clone())
        .await
        .expect("reconnects");

    let held: Vec<i64> = world
        .raw()
        .prepare("SELECT id FROM track")
        .expect("prepares")
        .query_map([], |row| row.get(0))
        .expect("queries")
        .collect::<rusqlite::Result<_>>()
        .expect("the rows are there");
    assert_eq!(held, [9]);
    assert_eq!(world.snapshot()[0].source, Source::File(target));
}

#[tokio::test]
async fn the_reconnected_track_has_what_the_new_file_holds() {
    let (world, old, new) = moved().await;
    fs_err::copy(
        fixture("id3v24-multi-artist.mp3"),
        world.music().join("other.mp3"),
    )
    .expect("copied");
    let other = world.music().join("other.mp3");

    world
        .library
        .reconnect(old, other.clone())
        .await
        .expect("reconnects");

    let tracks = world.snapshot();
    let read = crate::read_track(&new).expect("reads");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].source, Source::File(other.clone()));
    assert_ne!(tracks[0].tags, read.track.tags);
    assert_eq!(
        world
            .library
            .snapshot()
            .borrow()
            .stamp(&other)
            .map(|s| s.size),
        fs_err::metadata(&other).ok().map(|m| m.len())
    );
}

/// The paths the database holds.
fn stored(world: &World) -> Vec<PathBuf> {
    world
        .raw()
        .prepare("SELECT path FROM track ORDER BY id")
        .expect("prepares")
        .query_map([], |row| {
            let bytes: Vec<u8> = row.get(0)?;
            Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
        })
        .expect("queries")
        .collect::<rusqlite::Result<_>>()
        .expect("the rows are there")
}

#[tokio::test]
async fn a_reconnect_is_stored_and_a_row_at_the_new_path_leaves_the_snapshot() {
    // Scanned while both were there, so that no scan reconnects them by itself.
    let world = World::new();
    let old = world.put("no-tags.flac", "old.flac");
    let new = world.put("no-tags.flac", "new.flac");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&old).expect("removed");

    world
        .library
        .reconnect(old, new.clone())
        .await
        .expect("reconnects");

    assert_eq!(stored(&world), [new.as_path()]);
    let sources: Vec<Source> = world.snapshot().iter().map(|t| t.source.clone()).collect();
    assert_eq!(sources, [Source::File(new)]);
}

#[tokio::test]
async fn a_track_whose_file_is_still_there_is_not_reconnected() {
    let world = World::new();
    let old = world.put("no-tags.flac", "old.flac");
    world.library.scan(world.music()).await.expect("scans");
    let new = world.put("no-tags.flac", "new.flac");

    let refused = world.library.reconnect(old.clone(), new).await;

    assert!(
        matches!(&refused, Err(LibraryError::StillThere { path }) if *path == old),
        "{refused:?}"
    );
    assert_eq!(stored(&world), [old]);
}

#[tokio::test]
async fn a_folder_where_the_file_was_does_not_keep_the_track_there() {
    let (world, old, new) = moved().await;
    fs_err::create_dir(&old).expect("made");

    world
        .library
        .reconnect(old, new.clone())
        .await
        .expect("reconnects");

    assert_eq!(stored(&world), [new]);
}

#[tokio::test]
async fn a_track_that_cannot_be_looked_for_is_not_reconnected() {
    let world = World::new();
    fs_err::create_dir(world.music().join("shut")).expect("made");
    let old = world.put("no-tags.flac", "shut/old.flac");
    world.library.scan(world.music()).await.expect("scans");
    let new = world.put("no-tags.flac", "new.flac");
    let shut = world.music().join("shut");
    let mode = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        fs_err::set_permissions(&shut, permissions).expect("the folder's mode is set");
    };

    mode(0o000);
    let refused = world.library.reconnect(old.clone(), new).await;
    mode(0o755);

    assert!(
        matches!(&refused, Err(LibraryError::Look { path, .. }) if *path == old),
        "{refused:?}"
    );
    assert_eq!(stored(&world), [old]);
}

/// Puts a new playlist holding `paths` in the stored state.
fn playlist(world: &World, paths: &[&Path]) {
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

#[tokio::test]
async fn a_renamed_folder_is_followed_by_the_next_scan() {
    let world = World::new();
    let old = world.put("id3v24-multi-artist.mp3", "before/song.mp3");
    world.library.scan(world.music()).await.expect("scans");
    playlist(&world, &[&old]);
    let new = world.music().join("after/song.mp3");
    fs_err::rename(world.music().join("before"), world.music().join("after")).expect("renamed");

    let report = world.library.scan(world.music()).await.expect("scans");

    assert_eq!(stored(&world), [new.as_path()]);
    assert_eq!(entry_paths(&world.library), [Source::File(new)]);
    assert_eq!((report.added, report.missing), (0, 0));
}

async fn scan(world: &World, folder: &Path) -> ScanReport {
    let scanned = world.library.scan(folder.to_owned()).await;
    scanned.expect("scans")
}

fn counts(report: ScanReport) -> (u64, u64, u64) {
    (report.added, report.missing, report.moved)
}

/// A scanned library with one tagged MP3, in a playlist, beside a file of other audio.
async fn listed(at: &str) -> (World, PathBuf) {
    let world = World::new();
    world.put("no-tags.flac", "bystander.flac");
    let old = world.put("id3v24-multi-artist.mp3", at);
    scan(&world, &world.music()).await;
    playlist(&world, &[&old]);
    (world, old)
}

/// The one track of the playlist, and the database's rows for MP3s, are at `path`.
fn followed(world: &World, path: &Path) {
    assert_eq!(entry_paths(&world.library), [Source::File(path.to_owned())]);
    let mp3s: Vec<PathBuf> = stored(world)
        .into_iter()
        .filter(|path| !path.ends_with("bystander.flac"))
        .collect();
    assert_eq!(mp3s, [path]);
}

#[tokio::test]
async fn a_renamed_and_retagged_file_is_followed() {
    let (world, old) = listed("song.mp3").await;
    let new = world.music().join("renamed.mp3");
    fs_err::copy(fixture("id3v24-genres.mp3"), &new).expect("copied");
    fs_err::remove_file(&old).expect("removed");
    let read = crate::read_track(&new).expect("reads");
    assert_ne!(read.track.tags, world.snapshot()[1].tags);

    let report = scan(&world, &world.music()).await;

    assert_eq!(counts(report), (0, 0, 1));
    followed(&world, &new);
    let shown = world.snapshot();
    assert!(shown.iter().any(|track| track.tags == read.track.tags));
}

#[tokio::test]
async fn a_change_of_case_only_is_followed() {
    let (world, old) = listed("Folder/song.mp3").await;
    let new = world.music().join("folder/song.mp3");
    fs_err::rename(
        old.parent().expect("a folder"),
        new.parent().expect("a folder"),
    )
    .expect("renamed");

    let report = scan(&world, &world.music()).await;

    assert_eq!(counts(report), (0, 0, 1));
    followed(&world, &new);
}

/// Two library folders, the track in the first, then moved to the second.
async fn moved_between_folders() -> (World, PathBuf, PathBuf, [PathBuf; 2]) {
    let world = World::new();
    let folders = ["one", "two"].map(|name| world.music().join(name));
    let old = world.put("id3v24-multi-artist.mp3", "one/song.mp3");
    world.put("no-tags.flac", "one/bystander.flac");
    world.put("custom-field.flac", "two/bystander.flac");
    for folder in &folders {
        scan(&world, folder).await;
    }
    playlist(&world, &[&old]);
    let new = world.music().join("two/song.mp3");
    fs_err::rename(&old, &new).expect("moved");
    (world, old, new, folders)
}

/// The MP3s the database holds, in no order: a walk may list a folder in any.
fn mp3s(world: &World) -> BTreeSet<PathBuf> {
    let is_mp3 = |path: &PathBuf| path.extension().is_some_and(|end| end == "mp3");
    stored(world).into_iter().filter(is_mp3).collect()
}

#[tokio::test]
async fn a_move_between_library_folders_is_followed_when_the_new_one_is_scanned_first() {
    let (world, _, new, [_, to]) = moved_between_folders().await;

    let report = scan(&world, &to).await;

    assert_eq!(counts(report), (0, 0, 1));
    assert_eq!(mp3s(&world), BTreeSet::from([new.clone()]));
    assert_eq!(entry_paths(&world.library), [Source::File(new)]);
}

#[tokio::test]
async fn a_move_between_library_folders_is_followed_when_the_old_one_is_scanned_first() {
    let (world, _, new, [from, to]) = moved_between_folders().await;

    let first = scan(&world, &from).await;
    let second = scan(&world, &to).await;

    assert_eq!(counts(first), (0, 1, 0));
    assert_eq!(counts(second), (0, 0, 1));
    assert_eq!(mp3s(&world), BTreeSet::from([new.clone()]));
    assert_eq!(entry_paths(&world.library), [Source::File(new)]);
}

#[tokio::test]
async fn a_copy_seen_before_the_original_went_takes_its_track() {
    let (world, old) = listed("song.mp3").await;
    let copy = world.put("id3v24-multi-artist.mp3", "copy.mp3");
    let while_both = scan(&world, &world.music()).await;
    assert_eq!(counts(while_both), (1, 0, 0));
    assert_eq!(entry_paths(&world.library), [Source::File(old.clone())]);
    fs_err::remove_file(&old).expect("removed");

    let report = scan(&world, &world.music()).await;

    assert_eq!(counts(report), (0, 0, 1));
    followed(&world, &copy);
}

#[tokio::test]
async fn a_copy_with_other_tags_that_was_seen_first_does_not_take_the_track() {
    let (world, old) = listed("song.mp3").await;
    world.put("id3v24-genres.mp3", "copy.mp3");
    scan(&world, &world.music()).await;
    fs_err::remove_file(&old).expect("removed");

    let report = scan(&world, &world.music()).await;

    assert_eq!(counts(report), (0, 1, 0));
    assert_eq!(entry_paths(&world.library), [Source::File(old)]);
}

#[tokio::test]
async fn a_track_whose_library_folder_is_empty_stays_where_it_was() {
    let (world, old, new, [from, to]) = moved_between_folders().await;
    fs_err::remove_file(from.join("bystander.flac")).expect("removed");

    let report = scan(&world, &to).await;

    assert_eq!(counts(report), (1, 0, 0));
    assert_eq!(mp3s(&world), BTreeSet::from([old.clone(), new]));
    assert_eq!(entry_paths(&world.library), [Source::File(old)]);
}

#[tokio::test]
async fn a_track_outside_every_library_folder_needs_its_folder_to_stay() {
    let world = World::new();
    fs_err::create_dir(world.music().join("scanned")).expect("made");
    let old = world.put("id3v24-multi-artist.mp3", "loose/song.mp3");
    world.library.tracks(vec![old.clone()]).await.expect("read");
    playlist(&world, &[&old]);
    let new = world.music().join("scanned/song.mp3");
    fs_err::rename(&old, &new).expect("moved");

    let while_empty = scan(&world, &world.music().join("scanned")).await;
    world.put("no-tags.flac", "loose/other.flac");
    let once_there = scan(&world, &world.music().join("scanned")).await;

    assert_eq!(counts(while_empty), (1, 0, 0));
    // The file is no longer new, and its tags are the track's.
    assert_eq!(counts(once_there), (0, 0, 1));
    assert_eq!(entry_paths(&world.library), [Source::File(new)]);
}

#[tokio::test]
async fn two_tracks_that_one_file_could_be_stay_missing() {
    let world = World::new();
    world.put("no-tags.flac", "bystander.flac");
    let one = world.put("id3v24-multi-artist.mp3", "one.mp3");
    let two = world.put("id3v24-multi-artist.mp3", "two.mp3");
    scan(&world, &world.music()).await;
    fs_err::remove_file(&two).expect("removed");
    let three = world.music().join("three.mp3");
    fs_err::rename(&one, &three).expect("renamed");

    let report = scan(&world, &world.music()).await;

    assert_eq!(counts(report), (1, 2, 0));
    assert_eq!(mp3s(&world), BTreeSet::from([one, two, three]));
}

#[tokio::test]
async fn a_stopped_scan_reconnects_nothing() {
    let (world, old) = listed("song.mp3").await;
    fs_err::rename(&old, world.music().join("new.mp3")).expect("renamed");
    // A second file to read: whichever the folder lists first, the other is left when the scan
    // stops, so the scan counts as stopped.
    world.put("no-tags.flac", "extra.flac");
    let database = world.database();
    let music = world.music();
    let World { directory, library } = world;
    drop(library);
    let (events, mut inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open(&database, events).expect("opens");
    // The scan's stopper, for the thread that reads the new file to use.
    let (give, given) = std::sync::mpsc::channel::<aeri_core::Stopper>();
    let given = std::sync::Mutex::new(given);
    crate::testing::on_read_under(&music, move || {
        let stopper = given.lock().expect("not poisoned").recv();
        stopper.expect("given").stop();
    });

    let scanning = tokio::spawn({
        let library = library.clone();
        async move { library.scan(music).await }
    });
    loop {
        if let Some(LibraryEvent::JobRunning(job)) = inbox.recv().await {
            give.send(job.stopper.expect("a caller started it"))
                .expect("the scan reads");
            break;
        }
    }
    let report = scanning.await.expect("joins").expect("scans");

    assert!(report.stopped);
    assert_eq!(report.moved, 0);
    assert_eq!(entry_paths(&library), [Source::File(old)]);
    drop(directory);
}

#[tokio::test]
async fn naming_a_moved_file_reconnects_it_before_any_scan() {
    let (world, old) = listed("song.mp3").await;
    let new = world.music().join("new.mp3");
    fs_err::rename(&old, &new).expect("renamed");

    let bystander = world.music().join("bystander.flac");
    let named = world.library.tracks(vec![new.clone(), bystander]).await;

    // The tracks as the library has them now, tags and all.
    let named = named.expect("resolves");
    let shown = world.snapshot();
    assert_eq!(named[0].source, Source::File(new.clone()));
    assert!(named.iter().all(|track| shown.contains(track)));
    followed(&world, &new);
    let gone = Source::File(old);
    assert!(world.snapshot().iter().all(|track| track.source != gone));
}

#[tokio::test]
async fn naming_a_copy_leaves_the_original_its_track() {
    let (world, old) = listed("song.mp3").await;
    let copy = world.put("id3v24-multi-artist.mp3", "copy.mp3");

    world
        .library
        .tracks(vec![copy.clone()])
        .await
        .expect("read");

    assert_eq!(entry_paths(&world.library), [Source::File(old.clone())]);
    assert_eq!(mp3s(&world), BTreeSet::from([old, copy]));
}

#[tokio::test]
async fn a_database_from_before_audio_was_stored_is_filled_by_the_next_scan() {
    let (world, old) = listed("song.mp3").await;
    world
        .raw()
        .execute("UPDATE track SET audio = NULL", [])
        .expect("forgotten");
    let world = world.reopened();

    let report = scan(&world, &world.music()).await;

    assert_eq!(report.unchanged, 2);
    assert_eq!((report.added, report.changed), (0, 0));
    let unfilled: i64 = world
        .raw()
        .query_row(
            "SELECT count(*) FROM track WHERE audio IS NULL",
            [],
            |row| row.get(0),
        )
        .expect("counted");
    assert_eq!(unfilled, 0);
    let new = world.music().join("new.mp3");
    fs_err::rename(&old, &new).expect("renamed");
    assert_eq!(scan(&world, &world.music()).await.moved, 1);
    followed(&world, &new);
}

/// Moves the listed track's file to `new.mp3`, lets `stand_in` put something where it was, and
/// names the new file.
async fn named_after_a_move(stand_in: impl FnOnce(&Path, &Path)) -> (World, PathBuf, PathBuf) {
    let (world, old) = listed("song.mp3").await;
    let new = world.music().join("new.mp3");
    fs_err::rename(&old, &new).expect("renamed");
    stand_in(&old, &new);
    world.library.tracks(vec![new.clone()]).await.expect("read");
    (world, old, new)
}

#[tokio::test]
async fn a_folder_or_a_link_to_the_new_file_where_the_old_one_was_is_not_the_old_file() {
    let (world, _, new) = named_after_a_move(|old, _| {
        fs_err::create_dir(old).expect("made");
    })
    .await;
    followed(&world, &new);

    let (world, _, new) = named_after_a_move(|old, new| {
        fs_err::os::unix::fs::symlink(new, old).expect("linked");
    })
    .await;
    followed(&world, &new);
}

#[tokio::test]
async fn a_link_to_another_file_where_the_old_one_was_keeps_the_track() {
    let (world, old, _) = named_after_a_move(|old, _| {
        let other = old.with_file_name("bystander.flac");
        fs_err::os::unix::fs::symlink(other, old).expect("linked");
    })
    .await;

    assert_eq!(entry_paths(&world.library), [Source::File(old)]);
}

#[tokio::test]
async fn a_track_that_cannot_be_looked_for_keeps_its_place_when_a_copy_is_named() {
    let (world, old) = listed("shut/song.mp3").await;
    let copy = world.put("id3v24-multi-artist.mp3", "copy.mp3");
    let shut = world.music().join("shut");
    let mode = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        fs_err::set_permissions(&shut, permissions).expect("the folder's mode is set");
    };

    mode(0o000);
    let named = world.library.tracks(vec![copy]).await;
    mode(0o755);

    named.expect("read");
    assert_eq!(entry_paths(&world.library), [Source::File(old)]);
}

/// The writer's store over a database holding one track at `/old`, and what it tells.
fn store_with_a_track() -> (
    Store,
    Notify,
    std::sync::mpsc::Receiver<LibraryEvent>,
    tempfile::TempDir,
) {
    let directory = tempfile::tempdir().expect("a directory");
    let connection = crate::schema::connect(&directory.path().join("library.db")).expect("opens");
    insert(&connection, 1, "/old", Some("flac"));
    title(&connection, 1, "kept");
    let (store, _) = Store::open(connection).expect("loads");
    let (events, told) = std::sync::mpsc::channel();
    let notify: Notify = std::sync::Arc::new(move |event| {
        events.send(event).expect("the test listens");
    });
    (store, notify, told, directory)
}

#[test]
fn a_file_a_scan_reconnected_first_counts_as_moved() {
    let (mut store, notify, told, _directory) = store_with_a_track();
    move_row(&store.connection, 1, Path::new("/new")).expect("the scan moves it");

    let stored = super::moved(&mut store, Path::new("/old"), Path::new("/new"), &notify);

    assert_eq!(stored, Ok(false));
    assert_eq!(told.try_recv().ok(), None);
    assert_eq!(
        rows(&store.connection),
        [(1, b"/new".to_vec(), 1, Some("kept".to_owned()))]
    );
}

#[test]
fn a_track_a_scan_marked_missing_meanwhile_is_there_again_once_its_move_is_stored() {
    let (mut store, notify, told, _directory) = store_with_a_track();
    store
        .connection
        .execute("UPDATE track SET missing = 1", [])
        .expect("marked");

    let stored = super::moved(&mut store, Path::new("/old"), Path::new("/new"), &notify);

    assert_eq!(stored, Ok(true));
    assert_eq!(
        told.try_recv().ok(),
        Some(LibraryEvent::Moved(vec![("/old".into(), "/new".into())]))
    );
    let missing: i64 = store
        .connection
        .query_row("SELECT missing FROM track", [], |row| row.get(0))
        .expect("there is one row");
    assert_eq!(missing, 0);
}

/// A row left by a file that was deleted says less than the file that now takes its path.
#[test]
fn a_missing_row_at_the_new_path_gives_its_entries_and_not_its_tags() {
    let connection = database();
    insert(&connection, 1, "/old", Some("flac"));
    insert(&connection, 2, "/new", Some("flac"));
    title(&connection, 1, "the file's");
    title(&connection, 2, "a deleted file's");
    connection
        .execute("UPDATE track SET missing = 1 WHERE id = 2", [])
        .expect("marked");

    let joined = move_row(&connection, 1, Path::new("/new")).expect("joins");

    assert_eq!(joined, Some(2));
    assert_eq!(
        rows(&connection),
        [(1, b"/new".to_vec(), 1, Some("the file's".to_owned()))]
    );
}

/// An MP3 as some encoders write it: without the frame that states how long it is.
fn headerless_mp3() -> Vec<u8> {
    let bytes = fs_err::read(fixture("no-tags.mp3")).expect("reads");
    bytes[417..].repeat(60)
}

/// An `APEv2` tag of one item, about 2 KB.
fn ape_tag() -> Vec<u8> {
    let value = [b'x'; 2000];
    let mut tag = 2000_u32.to_le_bytes().to_vec();
    tag.extend(0_u32.to_le_bytes());
    tag.extend(b"Comment\0");
    tag.extend(value);
    let size = u32::try_from(tag.len() + 32).expect("small");
    tag.extend(b"APETAGEX");
    for word in [2000, size, 1, 0, 0, 0] {
        tag.extend(word.to_le_bytes());
    }
    tag
}

#[tokio::test]
async fn an_mp3_without_a_length_header_that_is_moved_and_tagged_is_reconnected() {
    let world = World::new();
    let old = world.music().join("old.mp3");
    fs_err::write(&old, headerless_mp3()).expect("written");
    world.library.scan(world.music()).await.expect("scans");
    let new = world.music().join("new.mp3");
    fs_err::rename(&old, &new).expect("renamed");
    fs_err::write(&new, [headerless_mp3(), ape_tag()].concat()).expect("tagged");

    let report = world.library.scan(world.music()).await.expect("scans");

    assert_eq!((report.moved, report.added, report.missing), (1, 0, 0));
    assert_eq!(stored(&world), [new]);
}

#[test]
fn a_tag_at_the_end_of_an_mp3_without_a_length_header_is_not_counted_in_its_length() {
    let directory = tempfile::tempdir().expect("a directory");
    let read = |name: &str, bytes: Vec<u8>| {
        let path = directory.path().join(name);
        fs_err::write(&path, bytes).expect("written");
        crate::read_track(&path).expect("reads").track.properties
    };

    let bare = read("bare.mp3", headerless_mp3());
    let tagged = read("tagged.mp3", [headerless_mp3(), ape_tag()].concat());

    assert_eq!(bare.duration, Some(Duration::from_nanos(7_836_734_693)));
    assert_eq!(tagged.duration, bare.duration);
    assert_eq!(tagged.bitrate_kbps, bare.bitrate_kbps);
}

#[test]
fn an_mp3_whose_end_tag_claims_to_cover_the_audio_is_still_read() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("damaged.mp3");
    let mut bytes = [headerless_mp3(), ape_tag()].concat();
    // The footer's size field, which counts the items and the footer.
    let size = u32::try_from(bytes.len()).expect("small").to_le_bytes();
    let field = bytes.len() - 20;
    bytes[field..field + 4].copy_from_slice(&size);
    fs_err::write(&path, bytes).expect("written");

    assert!(crate::read_track(&path).is_ok());
}

#[tokio::test]
async fn a_tagged_mp3_stored_with_its_tags_counted_into_the_length_is_reconnected() {
    let world = World::new();
    let old = world.music().join("old.mp3");
    fs_err::write(&old, [headerless_mp3(), ape_tag()].concat()).expect("written");
    world.library.scan(world.music()).await.expect("scans");
    // As the database was before the migration: the tag is part of the length. Then what the
    // migration does; it cannot be run again by turning the version back, with later ones after it.
    world
        .raw()
        .execute_batch(concat!(
            "UPDATE track SET duration_ns = 7941224489;",
            include_str!("../migrations/0008_reread_mp3_lengths.sql")
        ))
        .expect("turned back");
    let database = world.database();
    let World { directory, library } = world;
    drop(library);
    let (events, _inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open(&database, events).expect("opens");
    let music = old.parent().expect("a folder").to_owned();
    library.scan(music.clone()).await.expect("scans");
    let new = music.join("new.mp3");
    fs_err::rename(&old, &new).expect("renamed");

    let report = library.scan(music).await.expect("scans");

    assert_eq!((report.moved, report.added, report.missing), (1, 0, 0));
    drop(directory);
}
