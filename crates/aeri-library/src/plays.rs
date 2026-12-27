//! The plays of tracks: one row for each, with when it began, counted for its track.

use std::collections::HashMap;
use std::num::NonZeroI64;
use std::time::{SystemTime, UNIX_EPOCH};

use aeri_core::Plays;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension as _, Row, params};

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

/// The plays of each track that has any, by its row id, to be read in `zone`.
pub(crate) fn all(
    connection: &Connection,
    zone: &TimeZone,
) -> rusqlite::Result<HashMap<i64, Plays>> {
    connection
        .prepare("SELECT track_id, count(*), max(began_ns) FROM play GROUP BY track_id")?
        .query_map([], |row| Ok((row.get(0)?, plays(row, zone)?)))?
        .collect()
}

/// The plays of the track in row `track`, to be read in `zone`, or `None` if it has none.
pub(crate) fn of(
    connection: &Connection,
    track: i64,
    zone: &TimeZone,
) -> rusqlite::Result<Option<Plays>> {
    connection
        .prepare(
            "SELECT track_id, count(*), max(began_ns) FROM play WHERE track_id = ?1 \
             GROUP BY track_id",
        )?
        .query_row([track], |row| plays(row, zone))
        .optional()
}

/// The plays in a row of a track id, how many plays it has, and when the latest one began.
fn plays(row: &Row<'_>, zone: &TimeZone) -> rusqlite::Result<Plays> {
    let last = Timestamp::from_nanosecond(row.get::<_, i64>(2)?.into()).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(2, Type::Integer, Box::new(error))
    })?;
    Ok(Plays {
        count: row.get::<_, NonZeroI64>(1)?.unsigned_abs(),
        last: last.to_zoned_datetime(zone.clone()),
    })
}

/// A time the database cannot hold.
fn unstorable(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

#[cfg(test)]
mod tests;
