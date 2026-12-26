use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use aeri_core::Source;
use rusqlite::Connection;
use tokio::sync::mpsc;

use super::*;
use crate::testing::{World, fixture};
use crate::{Edit, Library};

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
        .edit(Edit::Append {
            playlist: 1,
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
    let world = World::new();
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
    let (world, old, new) = moved().await;
    world.library.scan(world.music()).await.expect("scans");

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
