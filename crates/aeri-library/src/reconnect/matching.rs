//! Which missing tracks are files the library has at another path.
//!
//! A track is reconnected by itself only when all of these hold:
//!
//! 1. The audio is the same, and so is its length when both are known.
//! 2. The track's file is gone: the scan did not list it, or it is elsewhere and no longer
//!    there.
//! 3. The place it was in is there: its library folder or, outside all of them, the folder it was
//!    in, exists and is not empty. Otherwise a disk may only be unplugged.
//! 4. The file is new to the library, or its title, artist and album are the track's too.
//! 5. The match is one to one. When several share the audio, those with the same file name are
//!    paired first, then those with the same title, artist and album.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension as _, params};

use super::{Moved, move_row};
use crate::scan;

/// Reconnects what a scan of `scanned` that listed the whole tree can: `unseen` are the rows
/// under it whose files it did not list, and `arrived` the rows it added.
pub(crate) fn after_scan(
    connection: &Connection,
    roots: &[PathBuf],
    scanned: &Path,
    unseen: &HashMap<i64, bool>,
    arrived: &HashSet<i64>,
) -> rusqlite::Result<Vec<Moved>> {
    // Only audio that two rows share can match, and of the rows under `scanned` only an unseen
    // one can have lost its file, so a scan that lost none looks no further.
    let [from, until] = scan::under(scanned);
    let mut statement = connection.prepare(
        "SELECT id, path, audio FROM track WHERE length(audio) > 0 AND audio IN \
         (SELECT audio FROM track WHERE length(audio) > 0 GROUP BY audio HAVING count(*) > 1) \
         AND (missing = 1 OR path < ?1 OR path >= ?2)",
    )?;
    let mut audios = BTreeSet::new();
    let mut rows = statement.query(params![from, until])?;
    while let Some(row) = rows.next()? {
        if !path_of(row.get(1)?).starts_with(scanned) || unseen.contains_key(&row.get(0)?) {
            audios.insert(row.get::<_, Vec<u8>>(2)?);
        }
    }
    let listed =
        |id: i64, path: &Path| path.starts_with(scanned).then(|| !unseen.contains_key(&id));
    let library = Library {
        connection,
        roots,
        arrived,
    };
    library.reconnect(audios, &listed, &|_, _| true)
}

/// Reconnects what naming the files of the rows `named` can, without a scan: `arrived` are the
/// rows just added for them, and `there` the rows whose files were just seen.
pub(crate) fn of_files(
    connection: &Connection,
    roots: &[PathBuf],
    named: &[i64],
    arrived: &HashSet<i64>,
    there: &HashSet<i64>,
) -> rusqlite::Result<Vec<Moved>> {
    let audios = shared_audios(connection, named)?;
    let named: HashSet<i64> = named.iter().copied().collect();
    let library = Library {
        connection,
        roots,
        arrived,
    };
    let listed = |id: i64, _: &Path| there.contains(&id).then_some(true);
    library.reconnect(audios, &listed, &|_, file| named.contains(&file))
}

/// Reconnects what trashing the files of the rows `trashed` can: a track whose file has just
/// gone takes a copy that is kept, by the rules a scan goes by.
pub(crate) fn of_trashed(
    connection: &Connection,
    roots: &[PathBuf],
    trashed: &BTreeSet<i64>,
) -> rusqlite::Result<Vec<Moved>> {
    let library = Library {
        connection,
        roots,
        arrived: &HashSet::new(),
    };
    let audios = shared_audios(connection, trashed)?;
    library.reconnect(audios, &|_, _| None, &|track, _| trashed.contains(&track))
}

/// The audio of each of the rows `ids` that another row has too.
fn shared_audios<'i>(
    connection: &Connection,
    ids: impl IntoIterator<Item = &'i i64>,
) -> rusqlite::Result<BTreeSet<Vec<u8>>> {
    let mut statement = connection.prepare(
        "SELECT audio FROM track WHERE id = ?1 AND length(audio) > 0 AND EXISTS \
         (SELECT 1 FROM track AS other WHERE other.audio = track.audio AND other.id <> ?1)",
    )?;
    let mut audios = BTreeSet::new();
    for id in ids {
        audios.extend(
            statement
                .query_row([id], |row| row.get::<_, Vec<u8>>(0))
                .optional()?,
        );
    }
    Ok(audios)
}

/// A row that shares its audio with another.
struct Row {
    id: i64,
    path: PathBuf,
    missing: bool,
    length_ns: Option<i64>,
}

/// What the rules compare of a track or a file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Side {
    name: Option<OsString>,
    length_ns: Option<i64>,
    /// Every value of the title, the artist and the album.
    tags: [Vec<String>; 3],
    /// Whether the file is new to the library.
    new: bool,
}

/// What the rules are applied to.
struct Library<'a> {
    connection: &'a Connection,
    roots: &'a [PathBuf],
    arrived: &'a HashSet<i64>,
}

impl Library<'_> {
    /// Moves each gone track that has one match among the rows of its audio. `listed` says
    /// whether a scan saw a row's file, or nothing when the disk has to be asked. Only the pairs
    /// of a track's row and a file's that are `wanted` are joined.
    fn reconnect(
        &self,
        audios: BTreeSet<Vec<u8>>,
        listed: &dyn Fn(i64, &Path) -> Option<bool>,
        wanted: &dyn Fn(i64, i64) -> bool,
    ) -> rusqlite::Result<Vec<Moved>> {
        let mut moved = Vec::new();
        for audio in audios {
            let rows = rows_of(self.connection, &audio)?;
            let paths: HashSet<&Path> = rows.iter().map(|row| row.path.as_path()).collect();
            let mut gone = Vec::new();
            let mut there = Vec::new();
            for row in &rows {
                let has_file =
                    listed(row.id, &row.path).unwrap_or_else(|| has_file(&row.path, &paths));
                if !has_file {
                    if place_is_there(&row.path, self.roots) {
                        gone.push(row);
                    }
                } else if !row.missing {
                    there.push(row);
                }
            }
            // Nothing can match: the tags, a query per row and field, are not read.
            if gone.is_empty() || there.is_empty() {
                continue;
            }
            for (track, file) in pairs(&self.sides(&gone)?, &self.sides(&there)?) {
                let (track, file) = (gone[track], there[file]);
                if !wanted(track.id, file.id) {
                    continue;
                }
                move_row(self.connection, track.id, &file.path)?;
                moved.push(Moved {
                    id: track.id,
                    joined: file.id,
                    from: track.path.clone(),
                    to: file.path.clone(),
                });
            }
        }
        Ok(moved)
    }

    fn sides(&self, rows: &[&Row]) -> rusqlite::Result<Vec<Side>> {
        rows.iter()
            .map(|row| {
                Ok(Side {
                    name: row.path.file_name().map(ToOwned::to_owned),
                    length_ns: row.length_ns,
                    tags: tags_of(self.connection, row.id)?,
                    new: self.arrived.contains(&row.id),
                })
            })
            .collect()
    }
}

pub(super) fn path_of(bytes: Vec<u8>) -> PathBuf {
    OsString::from_vec(bytes).into()
}

fn rows_of(connection: &Connection, audio: &[u8]) -> rusqlite::Result<Vec<Row>> {
    let mut statement = connection.prepare(
        "SELECT id, path, missing, duration_ns FROM track WHERE audio = ?1 ORDER BY path",
    )?;
    let mut found = statement.query([audio])?;
    let mut rows = Vec::new();
    while let Some(row) = found.next()? {
        rows.push(Row {
            id: row.get(0)?,
            path: path_of(row.get(1)?),
            missing: row.get(2)?,
            length_ns: row.get(3)?,
        });
    }
    Ok(rows)
}

/// Every value of the title, the artist and the album of the row `id`.
pub(super) fn tags_of(connection: &Connection, id: i64) -> rusqlite::Result<[Vec<String>; 3]> {
    let mut values = connection
        .prepare("SELECT value FROM tag WHERE track_id = ?1 AND field = ?2 ORDER BY ordinal")?;
    let mut tags: [Vec<String>; 3] = Default::default();
    for (of, field) in tags.iter_mut().zip(["TITLE", "ARTIST", "ALBUM"]) {
        *of = values
            .query_map(params![id, field], |value| value.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(tags)
}

/// Whether the disk has a file of its own at `path`. A spelling that only differs in case, on a
/// file system that ignores it, or a link, to one of the `others` is not one. When it cannot be
/// told, there is one, so that nothing moves.
pub(super) fn has_file(path: &Path, others: &HashSet<&Path>) -> bool {
    match fs_err::metadata(path) {
        Ok(metadata) if metadata.is_file() => fs_err::canonicalize(path).map_or(true, |real| {
            real == path || !others.contains(real.as_path())
        }),
        Ok(_) => false,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            false
        }
        Err(error) => {
            tracing::warn!(%error, "cannot tell whether a file is gone; its track stays");
            true
        }
    }
}

/// Whether the innermost library folder that held `path`, or else the folder it was in, exists
/// and is not empty.
fn place_is_there(path: &Path, roots: &[PathBuf]) -> bool {
    let root = roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.as_os_str().as_bytes().len());
    root.map(PathBuf::as_path)
        .or_else(|| path.parent())
        .is_some_and(|place| scan::holds_anything(place).unwrap_or(false))
}

/// The one-to-one matches between `tracks` whose files are gone and `files` with the same audio,
/// as places in the two lists.
fn pairs(tracks: &[Side], files: &[Side]) -> Vec<(usize, usize)> {
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (at, track) in tracks.iter().enumerate() {
        for (to, file) in files.iter().enumerate() {
            let same_length = track
                .length_ns
                .zip(file.length_ns)
                .is_none_or(|(one, other)| one == other);
            if same_length && (file.new || file.tags == track.tags) {
                open.push((at, to));
            }
        }
    }
    let same_name = |(at, to): (usize, usize)| tracks[at].name == files[to].name;
    let same_tags = |(at, to): (usize, usize)| tracks[at].tags == files[to].tags;
    let any = |_| true;
    let rounds: [&dyn Fn((usize, usize)) -> bool; 3] = [&same_name, &same_tags, &any];

    let mut matched = Vec::new();
    for round in rounds {
        let mut of_track: HashMap<usize, u32> = HashMap::new();
        let mut of_file: HashMap<usize, u32> = HashMap::new();
        for &(at, to) in open.iter().filter(|pair| round(**pair)) {
            *of_track.entry(at).or_default() += 1;
            *of_file.entry(to).or_default() += 1;
        }
        let only: Vec<(usize, usize)> = open
            .iter()
            .copied()
            .filter(|pair| round(*pair) && of_track[&pair.0] == 1 && of_file[&pair.1] == 1)
            .collect();
        open.retain(|(at, to)| !only.iter().any(|(track, file)| track == at || file == to));
        matched.extend(only);
    }
    matched
}

#[cfg(test)]
mod tests;
