//! Opening the database: its settings, and bringing its schema up to date (ADR 0031, ADR 0032).

use std::path::Path;

use rusqlite::{Connection, Transaction};

use crate::error::LibraryError;

type Migration = fn(&Transaction<'_>) -> rusqlite::Result<()>;

/// Applied in order; the schema's version is how many have run.
const MIGRATIONS: [Migration; 1] = [tracks_and_playlists];

fn tracks_and_playlists(transaction: &Transaction<'_>) -> rusqlite::Result<()> {
    transaction.execute_batch(include_str!("migrations/0001_tracks_and_playlists.sql"))
}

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
    let database = |source| LibraryError::database(path, source);
    let found: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(database)?;
    let supported = u32::try_from(MIGRATIONS.len()).unwrap_or(u32::MAX);
    if found > supported {
        return Err(LibraryError::NewerSchema {
            path: path.to_owned(),
            found,
            supported,
        });
    }
    let applied = usize::try_from(found).unwrap_or(usize::MAX);
    if let Some(pending) = MIGRATIONS.get(applied..)
        && !pending.is_empty()
    {
        let transaction = connection.transaction().map_err(database)?;
        for migration in pending {
            migration(&transaction).map_err(database)?;
        }
        transaction
            .pragma_update(None, "user_version", supported)
            .map_err(database)?;
        transaction.commit().map_err(database)?;
    }
    Ok(())
}
