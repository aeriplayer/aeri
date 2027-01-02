//! Opening the database: its settings, and bringing its schema up to date.

use std::path::Path;
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OpenFlags};
use rusqlite_migration::{M, Migrations, SchemaVersion};

use crate::backup::{self, CopyReason};
use crate::error::LibraryError;

/// Applied in order; the schema's version is how many have run (`PRAGMA user_version`).
pub(crate) const STEPS: &[M<'static>] = &[
    M::up(include_str!("migrations/0001_tracks_and_playlists.sql")),
    M::up(include_str!("migrations/0002_player_state.sql")),
    M::up(include_str!("migrations/0003_autoplaylists.sql")),
    M::up(include_str!("migrations/0004_reread_mp3.sql")),
    M::up(include_str!("migrations/0005_reread_flac.sql")),
    M::up(include_str!("migrations/0006_audio_identity.sql")),
    M::up(include_str!("migrations/0007_dismissed_matches.sql")),
    M::up(include_str!("migrations/0008_reread_mp3_lengths.sql")),
    M::up(include_str!("migrations/0009_plays.sql")),
    M::up(include_str!("migrations/0010_queued_tracks.sql")),
    M::up(include_str!("migrations/0011_folders_do_not_overlap.sql")),
    M::up(include_str!("migrations/0012_absent_folders.sql")),
];

pub(crate) const MIGRATIONS: Migrations<'static> = Migrations::from_slice(STEPS);

/// The longest SQLite can be told to wait for a lock, about 24 days.
const UNTIL_RELEASED: Duration = Duration::from_millis(i32::MAX.unsigned_abs() as u64);

/// Opens `path` with the library's settings and a schema at the current version.
///
/// Without a write-ahead log, as on a network disk, a commit cannot land while the daily copy
/// reads the database. The connection returned therefore waits for a lock until it is released,
/// however long the copy takes; with the log, readers never hold it up.
pub(crate) fn connect(path: &Path) -> Result<Connection, LibraryError> {
    let database = |source| LibraryError::database(path, source);
    let mut connection = open(path, OpenFlags::default()).map_err(database)?;
    let logged = configure(&connection).map_err(database)?;
    migrate(&mut connection, path)?;
    // Only now, so that a database something else holds still fails to open in five seconds.
    if !logged {
        connection.busy_timeout(UNTIL_RELEASED).map_err(database)?;
    }
    Ok(connection)
}

/// Opens the database at `path`, for the writer and for the daily copy: one place, so that a test
/// can have both lock the file as a network disk would.
pub(crate) fn open(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    #[cfg(test)]
    if let Some(vfs) = crate::testing::vfs_of(path) {
        return Connection::open_with_flags_and_vfs(path, flags, vfs);
    }
    Connection::open_with_flags(path, flags)
}

/// Applies the library's settings, and says whether the database keeps a write-ahead log.
pub(crate) fn configure(connection: &Connection) -> rusqlite::Result<bool> {
    let journal: String =
        connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    let logged = journal.eq_ignore_ascii_case("wal");
    if !logged {
        tracing::warn!(journal, "the database cannot use write-ahead logging here");
    }
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(logged)
}

fn migrate(connection: &mut Connection, path: &Path) -> Result<(), LibraryError> {
    let version = MIGRATIONS
        .current_version(connection)
        .map_err(|error| LibraryError::migration(path, error))?;
    if let SchemaVersion::Outside(found) = version {
        return Err(LibraryError::NewerSchema {
            path: path.to_owned(),
            found: u32::try_from(found.get()).unwrap_or(u32::MAX),
            supported: u32::try_from(STEPS.len()).unwrap_or(u32::MAX),
        });
    }
    if let SchemaVersion::Inside(found) = version
        && found.get() < STEPS.len()
    {
        backup::copy(connection, path, CopyReason::Migration, SystemTime::now()).map_err(
            |failed| LibraryError::Backup {
                path: failed.path,
                source: failed.source,
            },
        )?;
    }
    MIGRATIONS
        .to_latest(connection)
        .map_err(|error| LibraryError::migration(path, error))
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStrExt as _;

    use super::*;

    #[test]
    fn the_migrations_are_well_formed_and_apply_to_an_empty_database() {
        MIGRATIONS.validate().expect("the migrations are valid");
    }

    #[test]
    fn the_schema_version_is_the_number_of_migrations() {
        assert_eq!(STEPS.len(), 12);
    }

    #[test]
    fn a_playlist_stored_before_autoplaylists_is_an_ordinary_playlist_after_the_migration() {
        let mut connection = Connection::open_in_memory().expect("opens");
        MIGRATIONS
            .to_version(&mut connection, 2)
            .expect("the first two migrations apply");
        connection
            .execute(
                "INSERT INTO playlist (id, name, position) VALUES (1, 'old', 0)",
                [],
            )
            .expect("the playlist is inserted");

        MIGRATIONS
            .to_latest(&mut connection)
            .expect("the rest apply");

        let query: Option<String> = connection
            .query_row("SELECT query FROM playlist WHERE id = 1", [], |row| {
                row.get(0)
            })
            .expect("the row is there");
        assert_eq!(query, None);
    }

    #[test]
    fn the_flac_reread_migration_marks_only_flac_rows_as_changed() {
        let mut connection = Connection::open_in_memory().expect("opens");
        MIGRATIONS
            .to_version(&mut connection, 4)
            .expect("the first four migrations apply");
        connection
            .execute_batch(
                "INSERT INTO track (id, path, size, mtime_ns, codec) VALUES
                     (7, x'61', 1, 100, 'mp3'),
                     (8, x'62', 1, 200, 'flac');",
            )
            .expect("the rows are inserted");

        MIGRATIONS
            .to_version(&mut connection, 5)
            .expect("the fifth applies");

        let tracks: Vec<(i64, i64)> = connection
            .prepare("SELECT id, mtime_ns FROM track ORDER BY id")
            .expect("prepares")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("queries")
            .collect::<rusqlite::Result<_>>()
            .expect("the rows are there");
        assert_eq!(tracks, [(7, 100), (8, -1)]);
    }

    #[test]
    fn the_reread_migration_marks_only_mp3_rows_as_changed_and_keeps_their_places() {
        let mut connection = Connection::open_in_memory().expect("opens");
        MIGRATIONS
            .to_version(&mut connection, 3)
            .expect("the first three migrations apply");
        connection
            .execute_batch(
                "INSERT INTO track (id, path, size, mtime_ns, codec) VALUES
                     (7, x'61', 1, 100, 'mp3'),
                     (8, x'62', 1, 200, 'flac');
                 INSERT INTO playlist (id, name, position) VALUES (1, 'mine', 0);
                 INSERT INTO playlist_entry (id, playlist_id, position, track_id)
                     VALUES (1, 1, 0, 7);",
            )
            .expect("the rows are inserted");

        MIGRATIONS
            .to_version(&mut connection, 4)
            .expect("the fourth applies");

        let tracks: Vec<(i64, i64)> = connection
            .prepare("SELECT id, mtime_ns FROM track ORDER BY id")
            .expect("prepares")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("queries")
            .collect::<rusqlite::Result<_>>()
            .expect("the rows are there");
        assert_eq!(tracks, [(7, -1), (8, 200)]);
        let entry: i64 = connection
            .query_row(
                "SELECT track_id FROM playlist_entry WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .expect("the entry is there");
        assert_eq!(entry, 7);
    }

    #[test]
    fn a_database_with_overlapping_folders_opens_with_the_outer_ones_and_every_track() {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        let database = directory.path().join("library.db");
        let mut connection = Connection::open(&database).expect("opens");
        MIGRATIONS
            .to_version(&mut connection, 10)
            .expect("the first ten migrations apply");
        // The inner ones first, and among them names that only begin as another folder does, and
        // one that is not text.
        let folders: [&[u8]; 8] = [
            b"/music/rock/live",
            b"/music/rock",
            b"/music",
            b"/music2",
            b"/other/sub",
            b"/other-music",
            b"/mix\xE9/in",
            b"/mix\xE9",
        ];
        for folder in folders {
            connection
                .execute("INSERT INTO root (path) VALUES (?1)", [folder])
                .expect("the folder is inserted");
        }
        for (id, path) in
            (1_i64..).zip([b"/music/a".as_slice(), b"/music/rock/live/b", b"/music2/c"])
        {
            connection
                .execute(
                    "INSERT INTO track (id, path, size, mtime_ns) VALUES (?1, ?2, 1, 1)",
                    rusqlite::params![id, path],
                )
                .expect("the track is inserted");
        }
        drop(connection);

        let events = tokio::sync::mpsc::unbounded_channel::<crate::LibraryEvent>().0;
        let library = crate::Library::open(&database, events).expect("it opens");
        let snapshot = library.snapshot().borrow().clone();

        let kept: Vec<&[u8]> = snapshot
            .folders()
            .iter()
            .map(|folder| folder.as_os_str().as_bytes())
            .collect();
        let outer: [&[u8]; 5] = [
            b"/music",
            b"/music2",
            b"/other/sub",
            b"/other-music",
            b"/mix\xE9",
        ];
        assert_eq!(kept, outer);
        assert_eq!(snapshot.tracks().len(), 3);
    }

    #[test]
    fn a_folder_at_the_top_of_the_disk_holds_every_other() {
        let mut connection = Connection::open_in_memory().expect("opens");
        MIGRATIONS
            .to_version(&mut connection, 10)
            .expect("the first ten migrations apply");
        connection
            .execute_batch("INSERT INTO root (path) VALUES (CAST('/music' AS BLOB)), (x'2F')")
            .expect("the folders are inserted");

        MIGRATIONS
            .to_latest(&mut connection)
            .expect("the rest apply");

        let kept: Vec<Vec<u8>> = connection
            .prepare("SELECT path FROM root")
            .expect("prepares")
            .query_map([], |row| row.get(0))
            .expect("queries")
            .collect::<rusqlite::Result<_>>()
            .expect("the rows are there");
        assert_eq!(kept, [b"/"]);
    }
}
