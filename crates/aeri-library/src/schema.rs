//! Opening the database: its settings, and bringing its schema up to date.

use std::path::Path;
use std::time::SystemTime;

use rusqlite::Connection;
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
];

pub(crate) const MIGRATIONS: Migrations<'static> = Migrations::from_slice(STEPS);

/// Opens `path` with the library's settings and a schema at the current version.
pub(crate) fn connect(path: &Path) -> Result<Connection, LibraryError> {
    let database = |source| LibraryError::database(path, source);
    let mut connection = Connection::open(path).map_err(database)?;
    configure(&connection).map_err(database)?;
    migrate(&mut connection, path)?;
    Ok(connection)
}

pub(crate) fn configure(connection: &Connection) -> rusqlite::Result<()> {
    let journal: String =
        connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !journal.eq_ignore_ascii_case("wal") {
        tracing::warn!(journal, "the database cannot use write-ahead logging here");
    }
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "foreign_keys", true)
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
    use super::*;

    #[test]
    fn the_migrations_are_well_formed_and_apply_to_an_empty_database() {
        MIGRATIONS.validate().expect("the migrations are valid");
    }

    #[test]
    fn the_schema_version_is_the_number_of_migrations() {
        assert_eq!(STEPS.len(), 7);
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
            .to_latest(&mut connection)
            .expect("the rest apply");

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
}
