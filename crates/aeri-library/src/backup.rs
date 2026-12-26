//! Copies of the database, in `<database>.backups/`.
//!
//! A copy is one ordinary SQLite file, named for the UTC time it was made, the schema version it
//! holds and why it was made: `20261225T140307.123Z-v4-migration.db`, so names sort by age. It is
//! made under a temporary name, and gets its own only once it is flushed and has passed SQLite's
//! check: what a failure or a crash leaves is never taken for a copy, and the next copy removes
//! it. Once a copy is made, the oldest of its [`Kind`] beyond the limit are removed; files with
//! other names are left alone. [`restore()`] puts one back. The daily ones are made by a thread of
//! their own.
//!
//! The caller holds the database for itself, so no two copies are made at once.

use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};

use crate::error::{BackupError, CopyFault};

mod daily;
mod restore;

pub(crate) use daily::{Daily, Schedule};
pub use restore::{BackupCopy, Contents, Restored, copies, restore};

/// What the name of a copy still being made starts with.
const PARTIAL: &str = ".aeri-partial-";

/// The shape of the time in a copy's name, a `0` standing for any digit.
const TIME_SHAPE: &str = "00000000T000000.000Z";

/// Why a copy is made: the last part of its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyReason {
    /// The daily copy.
    Daily,
    /// Made before a migration.
    Migration,
    /// The database a restore replaced.
    Restore,
}

impl CopyReason {
    const ALL: [Self; 3] = [Self::Daily, Self::Migration, Self::Restore];

    const fn name(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Migration => "migration",
            Self::Restore => "restore",
        }
    }

    const fn kind(self) -> Kind {
        match self {
            Self::Daily => Kind::Daily,
            Self::Migration | Self::Restore => Kind::BeforeAChange,
        }
    }
}

/// Copies of one kind are counted together against its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Daily,
    BeforeAChange,
}

impl Kind {
    const fn limit(self) -> usize {
        match self {
            Self::Daily => 7,
            Self::BeforeAChange => 3,
        }
    }
}

/// A copy that could not be made.
#[derive(Debug)]
pub(crate) struct CopyFailed {
    /// The copy that was to be made.
    pub(crate) path: PathBuf,
    pub(crate) source: BackupError,
}

/// The time `at`, as a copy's name gives it.
fn stamp(connection: &Connection, at: SystemTime) -> rusqlite::Result<String> {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    connection.query_row(
        "SELECT strftime('%Y%m%dT%H%M%fZ', ?1, 'unixepoch')",
        [seconds],
        |row| row.get(0),
    )
}

/// Makes a checked copy of the database `connection` has open, `database`, dated `at`, and removes
/// the copies it pushes over the limit.
pub(crate) fn copy(
    connection: &Connection,
    database: &Path,
    reason: CopyReason,
    at: SystemTime,
) -> Result<PathBuf, CopyFailed> {
    let path = make(connection, database, reason, at)?;
    prune(&directory_for(database), &[&path], reason.kind());
    Ok(path)
}

/// Makes a checked copy, and removes none.
fn make(
    connection: &Connection,
    database: &Path,
    reason: CopyReason,
    at: SystemTime,
) -> Result<PathBuf, CopyFailed> {
    let directory = directory_for(database);
    let failed = |path: &Path, fault: CopyFault| CopyFailed {
        path: path.to_owned(),
        source: fault.into(),
    };
    let (time, version) = stamp(connection, at)
        .and_then(|time| {
            let version: u32 =
                connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
            Ok((time, version))
        })
        .map_err(|source| failed(&directory, source.into()))?;
    let path = directory.join(format!("{time}-v{version}-{}.db", reason.name()));
    remove_partial(&directory);
    write(connection, &directory, &path).map_err(|fault| failed(&path, fault))?;
    Ok(path)
}

fn write(connection: &Connection, directory: &Path, path: &Path) -> Result<(), CopyFault> {
    fs_err::create_dir_all(directory)?;
    // Removed when dropped, unless it has been persisted.
    let partial = tempfile::Builder::new()
        .prefix(PARTIAL)
        .tempfile_in(directory)?;
    vacuum_into(connection, partial.path())?;
    check(partial.path())?;
    partial.as_file().sync_all()?;
    // Not `persist_noclobber`: some filesystems, exFAT among them, have no rename that refuses to
    // replace, and the name holds the millisecond.
    partial.persist(path).map_err(|error| error.error)?;
    // The new names are only durable once the directories that hold them are.
    sync_directory(directory)
        .and_then(|()| sync_directory(parent_of(directory)))
        .inspect_err(|_| remove(path))?;
    Ok(())
}

/// Writes what `connection` reads to `to`, which is empty or not there.
fn vacuum_into(connection: &Connection, to: &Path) -> Result<(), CopyFault> {
    // The cast keeps the bytes of a path that is not UTF-8.
    connection.execute("VACUUM INTO CAST(?1 AS TEXT)", [to.as_os_str().as_bytes()])?;
    Ok(())
}

fn check(copy: &Path) -> Result<(), CopyFault> {
    // Not read-only: on a read-only connection SQLite's check passes over a violated CHECK
    // constraint.
    quick_check(&Connection::open_with_flags(
        copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?)
}

fn quick_check(database: &Connection) -> Result<(), CopyFault> {
    let found: String = database.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if found == "ok" {
        Ok(())
    } else {
        Err(CopyFault::Damaged(found))
    }
}

fn sync_directory(directory: &Path) -> io::Result<()> {
    fs_err::File::open(directory)?.sync_all()
}

/// The directory `path` is in: the current one for a bare name.
fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Removes what a copy that was interrupted left.
fn remove_partial(directory: &Path) {
    for (name, path) in files(directory) {
        if name.starts_with(PARTIAL) {
            remove(&path);
        }
    }
}

/// Removes the oldest copies of `kind` beyond its limit, sparing those in `keep`: the one just
/// made counts as the newest whatever its name says, so that a clock that was once ahead cannot
/// push it out, and the one just restored stays.
fn prune(directory: &Path, keep: &[&Path], kind: Kind) {
    let identity = |path: &Path| fs_err::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let keep: Vec<PathBuf> = keep.iter().map(|path| identity(path)).collect();
    let mut copies: Vec<(String, PathBuf)> = files(directory)
        .filter(|(name, _)| reason_of(name).is_some_and(|reason| reason.kind() == kind))
        .collect();
    copies.sort();
    let excess = copies.len().saturating_sub(kind.limit());
    for (_, path) in copies
        .iter()
        .filter(|(_, path)| !keep.contains(&identity(path)))
        .take(excess)
    {
        remove(path);
        // What a database kept as it was brought with it.
        for suffix in ["-wal", "-journal", "-shm"] {
            let beside = suffixed(path, suffix);
            if beside.exists() {
                remove(&beside);
            }
        }
    }
}

/// The files in `directory` whose names are UTF-8, as every name aeri gives is. A directory that
/// cannot be listed has none: what is left in it costs space, and nothing else.
fn files(directory: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs_err::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
}

fn remove(path: &Path) {
    if let Err(error) = fs_err::remove_file(path) {
        tracing::warn!(%error, "a file among the database's copies could not be removed");
    }
}

/// Why the copy called `name` was made, or nothing when aeri does not give that name.
fn reason_of(name: &str) -> Option<CopyReason> {
    let (time, rest) = name.split_once("-v")?;
    let (version, reason) = rest.strip_suffix(".db")?.split_once('-')?;
    let timed = time.len() == TIME_SHAPE.len()
        && time.bytes().zip(TIME_SHAPE.bytes()).all(|(byte, shape)| {
            if shape == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == shape
            }
        });
    let versioned = !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit());
    CopyReason::ALL
        .into_iter()
        .find(|known| timed && versioned && known.name() == reason)
}

fn directory_for(database: &Path) -> PathBuf {
    suffixed(database, ".backups")
}

/// `path` with `suffix` added to its file name.
fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests;
