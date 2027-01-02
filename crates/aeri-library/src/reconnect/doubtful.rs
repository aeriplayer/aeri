//! The matches a scan would not make by itself, for the owner of the library to accept.
//!
//! Only a track that is in a playlist, an autoplaylist included, or in the queue, or that was
//! playing on its own, and whose file is gone has one. Its candidates are the files there that
//! have the same audio, and the same length when both are known. A track that lost its file before its audio was stored has those with the same
//! format, length, title, artist and album. The matches are not stored: they are found when
//! asked for. Only that the user dismissed a track is, until its file is found again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{Source, Track};
use rusqlite::Connection;
use tokio::sync::oneshot;

use super::matching::{has_file, path_of, tags_of};
use super::{Moved, announce, move_row};
use crate::error::LibraryError;
use crate::library::Notify;
use crate::store::Store;

/// A track that may have moved, and the files it may have moved to.
#[derive(Debug, Clone)]
pub struct DoubtfulMatch {
    /// The track, with the path its file had.
    pub track: Arc<Track>,
    /// Where its file may be now, ordered by path. Never empty.
    pub candidates: Vec<Arc<Track>>,
    /// The file to give the track without asking which: its only candidate, unless another
    /// listed track has only that file too, since giving it to either would be a guess.
    pub unasked: Option<Arc<Track>>,
    /// The user asked not to be told of this track, and its file has not been found since.
    pub dismissed: bool,
}

pub(crate) type Reply = oneshot::Sender<Result<Vec<DoubtfulMatch>, LibraryError>>;

/// Tracks to move, each as the path it had and the one to give it.
pub(crate) type Moves = Vec<(PathBuf, PathBuf)>;

pub(crate) type Dismissed = oneshot::Sender<Result<(), LibraryError>>;

pub(crate) type Accepted = oneshot::Sender<Result<Moves, LibraryError>>;

/// A track and a row that may be its file, each with its path.
struct Pair {
    track: (i64, PathBuf),
    file: (i64, PathBuf),
}

/// The rows that something of the user's refers to, as the table `referred`.
macro_rules! referred {
    () => {
        "referred(id) AS (SELECT track_id FROM playlist_entry \
         UNION SELECT track_id FROM queue WHERE track_id IS NOT NULL \
         UNION SELECT current_track FROM player_state WHERE current_track IS NOT NULL) "
    };
}

const SAME_AUDIO: &str = concat!(
    "WITH ",
    referred!(),
    "SELECT gone.id, gone.path, found.id, found.path \
     FROM track AS gone JOIN track AS found \
     ON found.audio = gone.audio AND found.id <> gone.id AND found.missing = 0 \
     AND coalesce(found.duration_ns = gone.duration_ns, 1) \
     WHERE length(gone.audio) > 0 AND gone.id IN (SELECT id FROM referred)"
);

// The referred rows are gathered first and the library is read once against them: joined the
// other way, SQLite reads every row once for each referred one, seconds for a large library.
const BEFORE_AUDIO_WAS_STORED: &str = concat!(
    "WITH ",
    referred!(),
    ", gone AS MATERIALIZED (\
     SELECT id, path, codec, duration_ns FROM track \
     WHERE audio IS NULL AND id IN (SELECT id FROM referred)) \
     SELECT gone.id, gone.path, found.id, found.path \
     FROM track AS found CROSS JOIN gone \
     ON found.codec = gone.codec AND found.duration_ns = gone.duration_ns \
     AND found.id <> gone.id \
     WHERE found.missing = 0"
);

fn joined(connection: &Connection, query: &str) -> rusqlite::Result<Vec<Pair>> {
    connection
        .prepare(query)?
        .query_map([], |row| {
            Ok(Pair {
                track: (row.get(0)?, path_of(row.get(1)?)),
                file: (row.get(2)?, path_of(row.get(3)?)),
            })
        })?
        .collect()
}

/// The pairs that are matches, by the track's path and then the file's.
fn pairs(connection: &Connection) -> rusqlite::Result<Vec<Pair>> {
    let mut pairs = joined(connection, SAME_AUDIO)?;
    for pair in joined(connection, BEFORE_AUDIO_WAS_STORED)? {
        if tags_of(connection, pair.track.0)? == tags_of(connection, pair.file.0)? {
            pairs.push(pair);
        }
    }

    let paths: HashSet<PathBuf> = pairs
        .iter()
        .flat_map(|pair| [pair.track.1.clone(), pair.file.1.clone()])
        .collect();
    let paths: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let mut looked: BTreeMap<PathBuf, bool> = BTreeMap::new();
    let mut there = |path: &PathBuf| {
        *looked
            .entry(path.clone())
            .or_insert_with(|| has_file(path, &paths))
    };
    pairs.retain(|pair| !there(&pair.track.1) && there(&pair.file.1));
    pairs.sort_unstable_by(|one, other| {
        (&one.track.1, &one.file.1).cmp(&(&other.track.1, &other.file.1))
    });
    Ok(pairs)
}

pub(crate) fn find(store: &mut Store) -> rusqlite::Result<Vec<DoubtfulMatch>> {
    let dismissed: HashSet<i64> = store
        .connection
        .prepare("SELECT id FROM track WHERE dismissed")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut found: Vec<DoubtfulMatch> = Vec::new();
    let mut last = None;
    for pair in pairs(&store.connection)? {
        let Some(file) = store.track(pair.file.0)? else {
            continue;
        };
        if last == Some(pair.track.0)
            && let Some(open) = found.last_mut()
        {
            open.candidates.push(file);
        } else if let Some(track) = store.track(pair.track.0)? {
            last = Some(pair.track.0);
            found.push(DoubtfulMatch {
                track,
                candidates: vec![file],
                unasked: None,
                dismissed: dismissed.contains(&pair.track.0),
            });
        }
    }
    offer_lone_candidates(&mut found);
    Ok(found)
}

fn offer_lone_candidates(found: &mut [DoubtfulMatch]) {
    let mut wanted: HashMap<Source, usize> = HashMap::new();
    for one in found.iter() {
        if let [only] = one.candidates.as_slice() {
            *wanted.entry(only.source.clone()).or_default() += 1;
        }
    }
    for one in found {
        if let [only] = one.candidates.as_slice()
            && wanted.get(&only.source) == Some(&1)
        {
            one.unasked = Some(Arc::clone(only));
        }
    }
}

/// Stores that the user does not want to be told of the tracks at `paths`.
pub(crate) fn dismiss(connection: &mut Connection, paths: &[PathBuf]) -> rusqlite::Result<()> {
    let transaction = connection.transaction()?;
    {
        let mut dismiss = transaction.prepare("UPDATE track SET dismissed = 1 WHERE path = ?1")?;
        for path in paths {
            dismiss.execute([path.as_os_str().as_bytes()])?;
        }
    }
    transaction.commit()
}

/// Reconnects each of the `asked` that is still a match, taking each track and each file once,
/// and returns those it did. The moves are told to the owner before the snapshot that has them.
pub(crate) fn accept(store: &mut Store, asked: &Moves, notify: &Notify) -> rusqlite::Result<Moves> {
    let transaction = store.connection.transaction()?;
    let mut open: HashMap<(PathBuf, PathBuf), (i64, i64)> = pairs(&transaction)?
        .into_iter()
        .map(|pair| ((pair.track.1, pair.file.1), (pair.track.0, pair.file.0)))
        .collect();
    let mut taken = HashSet::new();
    let mut moved = Vec::new();
    for (from, to) in asked {
        let Some((id, joined)) = open.remove(&(from.clone(), to.clone())) else {
            continue;
        };
        // A pair names a track without a file and a row with one, so no id is in both places.
        if taken.contains(&id) || taken.contains(&joined) {
            continue;
        }
        taken.extend([id, joined]);
        move_row(&transaction, id, to)?;
        moved.push(Moved {
            id,
            joined,
            from: from.clone(),
            to: to.clone(),
        });
    }
    if moved.is_empty() {
        return Ok(Vec::new());
    }
    transaction.commit()?;
    announce(store, &moved, notify)?;
    store.publish()?;
    Ok(moved
        .into_iter()
        .map(|track| (track.from, track.to))
        .collect())
}

#[cfg(test)]
mod tests;
