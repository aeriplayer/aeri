//! Opening the database: its settings, and bringing its schema up to date (ADR 0031, ADR 0032).

use std::path::Path;

use rusqlite::Connection;
use rusqlite_migration::{M, Migrations, SchemaVersion};

use crate::error::LibraryError;

/// Applied in order; the schema's version is how many have run (`PRAGMA user_version`).
const STEPS: &[M<'static>] = &[
    M::up(include_str!("migrations/0001_tracks_and_playlists.sql")),
    M::up(include_str!("migrations/0002_player_state.sql")),
    M::up(include_str!("migrations/0003_autoplaylists.sql")),
];

const MIGRATIONS: Migrations<'static> = Migrations::from_slice(STEPS);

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
        assert_eq!(STEPS.len(), 3);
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
}
