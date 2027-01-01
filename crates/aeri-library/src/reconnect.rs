//! Moving a track to the path its file has now.
//!
//! The track's row keeps its id and takes the new path, so entries, and tracks queued or playing
//! on their own, follow without being rewritten. A row already at the new path joins it.
//! Every column that refers to `track` must be followed by [`move_row`], which a test holds
//! the schema to.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use aeri_core::{Moves, caught};
use rusqlite::{Connection, OptionalExtension as _, params};
use tokio::sync::oneshot;

use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::{LibraryEvent, Notify};
use crate::read::{self, TrackRead};
use crate::scan::{self, Found, Statements};
use crate::store::Store;
use crate::tracks::resolved;

pub(crate) mod doubtful;
pub(crate) mod matching;

/// Where the answer goes.
pub(crate) type Reply = oneshot::Sender<Result<(), LibraryError>>;

/// The row a request names, and the path it has.
struct Row {
    id: i64,
    path: PathBuf,
}

/// Where a request for `path` should go instead: the new path of the file that moved from there,
/// unless `path` has a row again.
pub(crate) fn moved_to<'m>(
    connection: &Connection,
    moves: &'m Moves,
    path: &Path,
) -> rusqlite::Result<Option<&'m Path>> {
    let Some(to) = moves.get(path) else {
        return Ok(None);
    };
    Ok(row_at(connection, path)?.is_none().then_some(to))
}

fn row_at(connection: &Connection, path: &Path) -> rusqlite::Result<Option<i64>> {
    connection
        .query_row(
            "SELECT id FROM track WHERE path = ?1",
            [path.as_os_str().as_bytes()],
            |row| row.get(0),
        )
        .optional()
}

/// Gives the row `id` the path `to`. A row already there joins it: its entries point at `id`,
/// its plays become `id`'s, what was read of its file becomes `id`'s, and it goes. Returns the id of the row that went.
///
/// The one place that moves a track: for use inside the caller's transaction.
pub(crate) fn move_row(
    connection: &Connection,
    id: i64,
    to: &Path,
) -> rusqlite::Result<Option<i64>> {
    let joined = row_at(connection, to)?.filter(|joined| *joined != id);
    if let Some(joined) = joined {
        // A row whose file was never read, or is gone, has nothing newer to give.
        let read: bool = connection.query_row(
            "SELECT codec IS NOT NULL AND missing = 0 FROM track WHERE id = ?1",
            [joined],
            |row| row.get(0),
        )?;
        if read {
            connection.execute(
                "UPDATE track SET (size, mtime_ns, missing, duration_ns, sample_rate, channels, \
                 bit_depth, bitrate, codec, audio) = (SELECT size, mtime_ns, missing, duration_ns, \
                 sample_rate, channels, bit_depth, bitrate, codec, audio FROM track WHERE id = ?2) \
                 WHERE id = ?1",
                [id, joined],
            )?;
            connection.execute("DELETE FROM tag WHERE track_id = ?1", [id])?;
            connection.execute(
                "UPDATE tag SET track_id = ?1 WHERE track_id = ?2",
                [id, joined],
            )?;
        }
        connection.execute(
            "UPDATE playlist_entry SET track_id = ?1 WHERE track_id = ?2",
            [id, joined],
        )?;
        connection.execute(
            "UPDATE queue SET track_id = ?1 WHERE track_id = ?2",
            [id, joined],
        )?;
        connection.execute(
            "UPDATE player_state SET current_track = ?1 WHERE current_track = ?2",
            [id, joined],
        )?;
        connection.execute(
            "UPDATE play SET track_id = ?1 WHERE track_id = ?2",
            [id, joined],
        )?;
        connection.execute("DELETE FROM track WHERE id = ?1", [joined])?;
    }
    connection.execute(
        // A track that has its file again is mentioned if it loses it once more.
        "UPDATE track SET path = ?2, dismissed = 0 WHERE id = ?1",
        params![id, to.as_os_str().as_bytes()],
    )?;
    Ok(joined)
}

/// A track that [`matching`] has moved in the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moved {
    /// The track's row, which stays.
    pub(crate) id: i64,
    /// The row that was at the new path, which has gone into it.
    pub(crate) joined: i64,
    pub(crate) from: PathBuf,
    pub(crate) to: PathBuf,
}

/// Shows committed moves in the catalogue and tells the owner of them. The caller publishes
/// afterwards, so that the owner hears of a move before the snapshot that has it.
pub(crate) fn announce(
    store: &mut Store,
    moved: &[Moved],
    notify: &Notify,
) -> rusqlite::Result<()> {
    if moved.is_empty() {
        return Ok(());
    }
    for track in moved {
        store.gone(track.joined);
        if let Err(error) = store.returned(track.id) {
            store.distrust();
            return Err(error);
        }
        store.moves.add(track.from.clone(), track.to.clone());
    }
    notify(LibraryEvent::Moved(
        moved
            .iter()
            .map(|track| (track.from.clone(), track.to.clone()))
            .collect(),
    ));
    Ok(())
}

/// Reconnects the track at `old` to the file at `new`. The move is told to the owner before the
/// snapshot that has it is published.
pub(crate) fn run(
    store: &mut Store,
    old: &Path,
    new: &Path,
    notify: &Notify,
) -> Result<(), LibraryError> {
    let row = find(&store.connection, old)
        .map_err(|source| store.error(source))?
        .ok_or_else(|| LibraryError::Unknown {
            path: old.to_owned(),
        })?;
    let target = resolved(&std::path::absolute(new).unwrap_or_else(|_| new.to_owned()));
    let (size, mtime_ns, read) = read_new(&target).map_err(|reason| LibraryError::Unreadable {
        path: new.to_owned(),
        reason,
    })?;
    let there = row.path == target
        || still_there(&row.path, &target).map_err(|source| LibraryError::Look {
            path: row.path.clone(),
            source,
        })?;
    if there {
        return Err(LibraryError::StillThere { path: row.path });
    }

    let found = Found::Rewritten {
        id: row.id,
        size,
        mtime_ns,
        read,
        was_missing: false,
    };
    let joined =
        write(&mut store.connection, &found, &target).map_err(|source| store.error(source))?;
    if let Some(joined) = joined {
        store.gone(joined);
    }
    if let Err(source) = scan::remember_one(store, &found, row.id) {
        store.distrust();
        return Err(store.error(source));
    }
    store.moves.add(row.path.clone(), target.clone());
    notify(LibraryEvent::Moved(vec![(row.path, target)]));
    store.publish().map_err(|source| store.error(source))
}

/// Records that aeri moved the file at `from` to `to`, and tells the owner. The caller publishes
/// afterwards, so that the owner hears of a move before the snapshot that has it. Returns whether
/// a track moved: none does when the library has none at `from`, which is also how it is when a
/// scan reconnected the file first.
pub(crate) fn moved(
    store: &mut Store,
    from: &Path,
    to: &Path,
    notify: &Notify,
) -> rusqlite::Result<bool> {
    let Some(row) = find(&store.connection, from)? else {
        return Ok(false);
    };
    // The lookup also tries `from` resolved, which a change of case alone leads to `to`.
    if row.path == to {
        return Ok(false);
    }
    let transaction = store.connection.transaction()?;
    let joined = move_row(&transaction, row.id, to)?;
    // A scan that ran meanwhile may have found the old path empty.
    transaction.execute("UPDATE track SET missing = 0 WHERE id = ?1", [row.id])?;
    transaction.commit()?;
    if let Some(joined) = joined {
        store.gone(joined);
    }
    if let Err(source) = store.returned(row.id) {
        store.distrust();
        return Err(source);
    }
    store.moves.add(row.path.clone(), to.to_owned());
    notify(LibraryEvent::Moved(vec![(row.path, to.to_owned())]));
    Ok(true)
}

/// As [`moved`], for every track in the folder that was at `from` and is now at `to`: all in one
/// transaction, told as one move.
pub(crate) fn folder_moved(
    store: &mut Store,
    from: &Path,
    to: &Path,
    notify: &Notify,
) -> rusqlite::Result<bool> {
    let rows = rows_in(&store.connection, from)?;
    let transaction = store.connection.transaction()?;
    let mut moved = Vec::with_capacity(rows.len());
    for Row { id, path } in rows {
        let Ok(within) = path.strip_prefix(from) else {
            continue;
        };
        let new = to.join(within);
        let joined = move_row(&transaction, id, &new)?;
        // A scan that ran meanwhile may have found the old path empty.
        if new.is_file() {
            transaction.execute("UPDATE track SET missing = 0 WHERE id = ?1", [id])?;
        }
        moved.push((id, joined, path, new));
    }
    transaction.commit()?;
    if moved.is_empty() {
        return Ok(false);
    }
    for (id, joined, from, to) in &moved {
        if let Some(joined) = joined {
            store.gone(*joined);
        }
        if let Err(source) = store.returned(*id) {
            store.distrust();
            return Err(source);
        }
        store.moves.add(from.clone(), to.clone());
    }
    notify(LibraryEvent::Moved(
        moved
            .into_iter()
            .map(|(_, _, from, to)| (from, to))
            .collect(),
    ));
    Ok(true)
}

/// Records that aeri moved the files at `paths` to the Trash: their tracks are missing, and
/// keep their places, unless a kept copy takes them over, which is told to the owner. One
/// transaction, published once.
pub(crate) fn trashed(
    store: &mut Store,
    paths: &[PathBuf],
    notify: &Notify,
) -> rusqlite::Result<()> {
    let roots = store.roots()?;
    let transaction = store.connection.transaction()?;
    let mut gone = BTreeSet::new();
    for path in paths {
        // One put back already is where its track says it is.
        if path.symlink_metadata().is_ok() {
            continue;
        }
        if let Some(id) = row_at(&transaction, path)? {
            transaction.execute("UPDATE track SET missing = 1 WHERE id = ?1", [id])?;
            gone.insert(id);
        }
    }
    let moved = matching::of_trashed(&transaction, &roots, &gone)?;
    transaction.commit()?;
    for id in gone {
        store.gone(id);
    }
    // It is recorded from here on: an error of the publishing must not say otherwise.
    if let Err(source) = announce(store, &moved, notify).and_then(|()| store.publish()) {
        tracing::warn!(error = %store.error(source), "the trashed files are stored but not shown yet");
    }
    Ok(())
}

/// The rows of the files in `folder` and below it.
fn rows_in(connection: &Connection, folder: &Path) -> rusqlite::Result<Vec<Row>> {
    let mut start = folder.as_os_str().as_bytes().to_vec();
    start.push(b'/');
    let mut end = folder.as_os_str().as_bytes().to_vec();
    // The byte after `/`, so that the range holds what begins with the folder and a `/`.
    end.push(b'/' + 1);
    connection
        .prepare("SELECT id, path FROM track WHERE path >= ?1 AND path < ?2 ORDER BY path")?
        .query_map([start, end], |row| {
            Ok(Row {
                id: row.get(0)?,
                path: std::ffi::OsString::from_vec(row.get(1)?).into(),
            })
        })?
        .collect()
}

fn write(connection: &mut Connection, found: &Found, to: &Path) -> rusqlite::Result<Option<i64>> {
    let Found::Rewritten { id, .. } = found else {
        return Ok(None);
    };
    let transaction = connection.transaction()?;
    let joined = move_row(&transaction, *id, to)?;
    Statements::prepare(&transaction)?.store(found)?;
    transaction.commit()?;
    Ok(joined)
}

/// The row `path` names: as it is given, for a row stored under a linked path, or else resolved.
fn find(connection: &Connection, path: &Path) -> rusqlite::Result<Option<Row>> {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut statement = connection.prepare("SELECT id, path FROM track WHERE path = ?1")?;
    for candidate in [path.to_owned(), absolute.clone(), resolved(&absolute)] {
        let row = statement
            .query_row([candidate.as_os_str().as_bytes()], |row| {
                Ok(Row {
                    id: row.get(0)?,
                    path: std::ffi::OsString::from_vec(row.get(1)?).into(),
                })
            })
            .optional()?;
        if row.is_some() {
            return Ok(row);
        }
    }
    Ok(None)
}

/// The file at `path`: its stamp, as the columns hold it, and what it says.
fn read_new(path: &Path) -> Result<(i64, i64, TrackRead), String> {
    let (size, mtime_ns) = scan::stat(path).ok_or("there is no file to look at")?;
    let read = caught(|| read::read_with(path, &mut Interner::default()))
        .map_err(|reason| format!("aeri or its tag parser panicked: {reason}"))?
        .map_err(|error| error.to_string())?;
    Ok((size, mtime_ns, read))
}

/// Whether `old` still has a file other than the one at `target`. A spelling that only differs
/// in case, on a file system that ignores it, or a link to `target`, is not another file.
fn still_there(old: &Path, target: &Path) -> std::io::Result<bool> {
    match fs_err::metadata(old) {
        Ok(metadata) if metadata.is_file() => Ok(fs_err::canonicalize(old)? != target),
        Ok(_) => Ok(false),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
