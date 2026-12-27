//! Resolving paths to tracks, reading the files the library has not read.

use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{Source, Track, caught};
use rayon::prelude::{
    IndexedParallelIterator as _, IntoParallelRefIterator as _, ParallelIterator as _,
};
use rusqlite::OptionalExtension as _;
use tokio::sync::oneshot;

use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::Notify;
use crate::read::{self, TrackRead};
use crate::reconnect::{self, matching};
use crate::scan::{self, Found, Known, Statements};
use crate::session;
use crate::store::Store;

/// Where the answer goes.
pub(crate) type Reply = oneshot::Sender<Result<Vec<Arc<Track>>, LibraryError>>;

/// What to do for one path.
enum Plan {
    /// The row is right as it is.
    Keep(i64),
    Write(Found),
    /// The file is not there and the library has never heard of it.
    Absent,
}

pub(crate) fn run(store: &mut Store, paths: &[PathBuf], reply: Reply, notify: &Notify) {
    let result = resolve(store, paths, notify).map_err(|source| store.error(source));
    if reply.send(result).is_err() {
        tracing::debug!("nobody was waiting for the tracks");
    }
}

/// `path` as a scan would store it, with its symlinks resolved. For a file that is not there,
/// those of the folders that are; a path none of which can be resolved stays as given.
#[must_use]
pub fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let mut canonical = fs_err::canonicalize(ancestor).ok()?;
            canonical.extend(path.strip_prefix(ancestor).ok()?);
            Some(canonical)
        })
        .unwrap_or_else(|| path.to_owned())
}

/// A track for each path, in order. A file the library has not read, or that changed, is read
/// now. One that cannot be read keeps the row it has, as in a scan, or gets one without tags, and
/// one that is not there gets a row marked missing, so that an entry can always point at it.
fn resolve(
    store: &mut Store,
    paths: &[PathBuf],
    notify: &Notify,
) -> rusqlite::Result<Vec<Arc<Track>>> {
    let mut named: Vec<PathBuf> = paths.par_iter().map(|path| resolved(path)).collect();
    for path in &mut named {
        if let Some(to) = reconnect::moved_to(&store.connection, &store.moves, path)?
            && !path.exists()
        {
            *path = to.to_owned();
        }
    }
    let mut index: HashMap<&Path, usize> = HashMap::new();
    let mut unique: Vec<&Path> = Vec::new();
    let order: Vec<usize> = named
        .iter()
        .map(|path| {
            *index.entry(path.as_path()).or_insert_with(|| {
                unique.push(path);
                unique.len() - 1
            })
        })
        .collect();

    let known = known_rows(store, &unique)?;
    let plans: Vec<Plan> = unique
        .par_iter()
        .zip(known.par_iter())
        .map_init(Interner::default, |interner, (path, row)| {
            plan(path, row.as_ref(), interner)
        })
        .collect();

    let roots = store.roots()?;
    let transaction = store.connection.transaction()?;
    let mut ids = Vec::with_capacity(plans.len());
    {
        let mut statements = Statements::prepare(&transaction)?;
        for (plan, path) in plans.iter().zip(&unique) {
            ids.push(match plan {
                Plan::Keep(id) => *id,
                Plan::Write(found) => statements.store(found)?,
                Plan::Absent => session::track_row(&transaction, path)?,
            });
        }
    }
    // A file named before a scan has seen it move is reconnected here, by the same rules.
    let arrived: HashSet<i64> = plans
        .iter()
        .zip(&ids)
        .filter(|(plan, _)| matches!(plan, Plan::Write(Found::New { .. })))
        .map(|(_, id)| *id)
        .collect();
    let moved = matching::of_files(&transaction, &roots, &ids, &arrived)?;
    transaction.commit()?;

    let mut wrote = !moved.is_empty();
    for (plan, id) in plans.iter().zip(&ids) {
        if let Plan::Write(found) = plan {
            wrote = true;
            if let Err(error) = scan::remember_one(store, found, *id) {
                store.distrust();
                return Err(error);
            }
        }
    }
    reconnect::announce(store, &moved, notify)?;
    for track in &moved {
        for id in ids.iter_mut().filter(|id| **id == track.joined) {
            *id = track.id;
        }
    }
    if wrote {
        store.publish()?;
    }

    let mut tracks = Vec::with_capacity(unique.len());
    for (path, id) in unique.iter().zip(&ids) {
        tracks.push(
            store
                .track(*id)?
                .unwrap_or_else(|| Arc::new(Track::new(Source::File((*path).to_owned())))),
        );
    }
    Ok(order
        .into_iter()
        .map(|at| Arc::clone(&tracks[at]))
        .collect())
}

fn known_rows(store: &Store, paths: &[&Path]) -> rusqlite::Result<Vec<Option<Known>>> {
    let mut statement = store.connection.prepare(
        "SELECT id, size, mtime_ns, missing, codec IS NOT NULL, \
         codec IS NOT NULL AND audio IS NULL FROM track WHERE path = ?1",
    )?;
    paths
        .iter()
        .map(|path| {
            statement
                .query_row([path.as_os_str().as_bytes()], |row| {
                    Ok(Known {
                        id: row.get(0)?,
                        size: row.get(1)?,
                        mtime_ns: row.get(2)?,
                        missing: row.get::<_, i64>(3)? != 0,
                        was_read: row.get(4)?,
                        unidentified: row.get(5)?,
                    })
                })
                .optional()
        })
        .collect()
}

fn plan(path: &Path, row: Option<&Known>, interner: &mut Interner) -> Plan {
    let Some((size, mtime_ns)) = scan::stat(path) else {
        return row.map_or(Plan::Absent, |row| Plan::Keep(row.id));
    };
    if let Some(row) = row
        && row.was_read
        && row.size == size
        && row.mtime_ns == mtime_ns
    {
        return if row.missing {
            Plan::Write(Found::Returned { id: row.id })
        } else {
            Plan::Keep(row.id)
        };
    }
    // A panic costs this file only: the interner's two caches are valid at any length, and the
    // rest is the read's own.
    let read = caught(|| read::read_with(path, interner))
        .map_err(|reason| format!("aeri or its tag parser panicked: {reason}"))
        .and_then(|read| read.map_err(|error| error.to_string()));
    let read = match read {
        Ok(read) => read,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read the file");
            if let Some(row) = row {
                return row
                    .unreadable(size, mtime_ns)
                    .map_or(Plan::Keep(row.id), Plan::Write);
            }
            TrackRead {
                track: Track::new(Source::File(path.to_owned())),
                tags: Box::new([]),
                audio: None,
            }
        }
    };
    Plan::Write(match row {
        Some(row) => Found::Rewritten {
            id: row.id,
            size,
            mtime_ns,
            read,
            was_missing: row.missing,
        },
        None => Found::New {
            path: path.as_os_str().as_bytes().to_vec(),
            size,
            mtime_ns,
            read,
        },
    })
}

#[cfg(test)]
mod tests;
