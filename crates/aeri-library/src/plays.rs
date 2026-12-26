//! The plays of tracks: one row for each, with when it began, counted for its track.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};

/// Stores one play of the track in row `track`.
pub(crate) fn record(
    connection: &Connection,
    track: i64,
    began: SystemTime,
) -> rusqlite::Result<()> {
    let since = began.duration_since(UNIX_EPOCH).map_err(unstorable)?;
    let nanos = i64::try_from(since.as_nanos()).map_err(unstorable)?;
    connection.execute(
        "INSERT INTO play (track_id, began_ns) VALUES (?1, ?2)",
        params![track, nanos],
    )?;
    Ok(())
}

/// How many plays each track that has any has, by its row id.
pub(crate) fn counts(connection: &Connection) -> rusqlite::Result<HashMap<i64, u64>> {
    connection
        .prepare("SELECT track_id, count(*) FROM play GROUP BY track_id")?
        .query_map([], |row| {
            Ok((row.get(0)?, row.get::<_, i64>(1)?.unsigned_abs()))
        })?
        .collect()
}

/// How many plays the track in row `track` has.
pub(crate) fn count_of(connection: &Connection, track: i64) -> rusqlite::Result<u64> {
    connection.query_row(
        "SELECT count(*) FROM play WHERE track_id = ?1",
        [track],
        |row| Ok(row.get::<_, i64>(0)?.unsigned_abs()),
    )
}

/// A time the database cannot hold.
fn unstorable(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

#[cfg(test)]
mod tests;
