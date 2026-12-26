//! Listing the copies, and putting one back in place of the database.
//!
//! The chosen copy is first staged beside the database, as `<database>.restoring`, and checked
//! there. The database it replaces is then kept among the copies: as a checked copy where SQLite
//! can make one, and file by file where it cannot, so that even a damaged one is not lost. Its
//! logs are folded into it and removed, because SQLite would read one left behind as part of the
//! restored database. Only then is the staged copy renamed over it. A failure or a crash at any
//! point leaves the old database or the restored one.
//!
//! The caller holds the database for itself.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OpenFlags};

use super::{
    CopyReason, Kind, PARTIAL, check, directory_for, make, parent_of, prune, quick_check,
    reason_of, remove_partial, stamp, suffixed, sync_directory, vacuum_into,
};
use crate::error::{CopyFault, RestoreError};
use crate::schema::{MIGRATIONS, STEPS};

/// What the name of the staged copy adds to the database's.
const STAGED: &str = ".restoring";

/// The files SQLite keeps beside a database that hold part of it.
const LOGS: [&str; 2] = ["-wal", "-journal"];

/// One copy of the database.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BackupCopy {
    /// Its file name, which [`restore`] takes.
    pub name: String,
    /// Where it is.
    pub path: PathBuf,
    /// Why it was made.
    pub reason: CopyReason,
    /// How long ago it was made: nothing when its name holds no real time.
    pub age: Option<Duration>,
    /// What it holds: nothing when it cannot be read.
    pub contents: Option<Contents>,
}

/// What a copy of the database holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contents {
    /// The tracks whose files were there.
    pub tracks: u32,
    /// The playlists, autoplaylists among them.
    pub playlists: u32,
}

/// What [`restore`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Restored {
    /// The copy now in place.
    pub copy: PathBuf,
    /// Where the database it replaced is kept: nothing when there was none.
    pub kept: Option<PathBuf>,
}

/// The copies of the database at `database`, newest first.
///
/// # Errors
///
/// [`RestoreError::List`] when the directory of copies is there but cannot be read.
pub fn copies(database: &Path) -> Result<Vec<BackupCopy>, RestoreError> {
    let directory = directory_for(database);
    let failed = |source: io::Error| RestoreError::List {
        directory: directory.clone(),
        source,
    };
    let entries = match fs_err::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut copies = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(reason) = reason_of(&name) else {
            continue;
        };
        let path = entry.path();
        copies.push(BackupCopy {
            age: age_of(&name),
            contents: contents_of(&path).ok(),
            name,
            path,
            reason,
        });
    }
    copies.sort_by(|one, other| other.name.cmp(&one.name));
    Ok(copies)
}

/// How long ago the time that starts `name`, which [`reason_of`] has accepted, was.
fn age_of(name: &str) -> Option<Duration> {
    let part = |range| name.get(range);
    let time = format!(
        "{}-{}-{}T{}:{}:{}",
        part(0..4)?,
        part(4..6)?,
        part(6..8)?,
        part(9..11)?,
        part(11..13)?,
        part(13..15)?,
    );
    let seconds: Option<i64> = Connection::open_in_memory()
        .and_then(|connection| {
            connection.query_row(
                "SELECT max(unixepoch('now') - unixepoch(?1), 0)",
                [time],
                |row| row.get(0),
            )
        })
        .ok()?;
    seconds
        .and_then(|seconds| u64::try_from(seconds).ok())
        .map(Duration::from_secs)
}

fn contents_of(copy: &Path) -> rusqlite::Result<Contents> {
    read_only(copy)?.query_row(
        "SELECT (SELECT count(*) FROM track WHERE missing = 0), (SELECT count(*) FROM playlist)",
        [],
        |row| {
            Ok(Contents {
                tracks: row.get(0)?,
                playlists: row.get(1)?,
            })
        },
    )
}

fn read_only(database: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// Puts `copy`, a name from [`copies`] or a path, in place of the database at `database`, and
/// keeps the database it replaces among the copies.
///
/// The caller holds the database for itself.
///
/// # Errors
///
/// [`RestoreError::Unreadable`], [`RestoreError::Newer`] or [`RestoreError::Foreign`] when the
/// copy cannot be used, [`RestoreError::Keep`] when the database cannot be kept, and
/// [`RestoreError::Replace`] when the copy cannot be put in place. The database is then the one it
/// was. [`RestoreError::Unflushed`] when the copy is in place but may not survive a power cut.
pub fn restore(database: &Path, copy: &Path) -> Result<Restored, RestoreError> {
    restore_through(database, copy, |_| Ok(()))
}

/// The points a restore passes, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Staged,
    Kept,
    Folded,
    LogsRemoved,
    Installed,
}

/// [`restore`], calling `reached` after each step: where a test stops it.
pub(super) fn restore_through(
    database: &Path,
    copy: &Path,
    mut reached: impl FnMut(Step) -> io::Result<()>,
) -> Result<Restored, RestoreError> {
    let copy = resolve(database, copy);
    let target = target_of(database);
    let replace = |source: CopyFault| RestoreError::Replace {
        database: database.to_owned(),
        source: source.into(),
    };
    let staged = suffixed(&target, STAGED);
    for leftover in [&staged, &suffixed(&staged, "-journal")] {
        remove_if_there(leftover).map_err(|error| replace(error.into()))?;
    }
    let done = stage(&copy, &staged).and_then(|()| {
        reached(Step::Staged).map_err(|error| replace(error.into()))?;
        let kept = keep(database, &target)?;
        reached(Step::Kept).map_err(|error| replace(error.into()))?;
        install(&staged, &target, kept.as_ref(), &mut reached).map_err(replace)?;
        sync_directory(parent_of(&target))
            .and_then(|()| reached(Step::Installed))
            .map_err(|source| RestoreError::Unflushed {
                database: database.to_owned(),
                source,
            })?;
        Ok(kept)
    });
    let kept = match done {
        Ok(kept) => kept,
        Err(error) => {
            if let Err(left) = remove_if_there(&staged) {
                tracing::warn!(%left, "the staged copy could not be removed");
            }
            return Err(error);
        }
    };
    // Only now that the copy is in place do older ones go, and never that copy.
    if let Some(Kept {
        path,
        checked: true,
    }) = &kept
    {
        prune(
            &directory_for(database),
            &[path, &copy],
            Kind::BeforeAChange,
        );
    }
    Ok(Restored {
        copy,
        kept: kept.map(|kept| kept.path),
    })
}

/// The file to replace: a database that is a link is replaced where it points, and stays a link.
fn target_of(database: &Path) -> PathBuf {
    fs_err::canonicalize(database).unwrap_or_else(|_| {
        // A link to a file that is not there.
        fs_err::read_link(database).map_or_else(
            |_| database.to_owned(),
            |link| parent_of(database).join(link),
        )
    })
}

/// The file `copy` means: the copy of that name where there is one, and otherwise the path.
fn resolve(database: &Path, copy: &Path) -> PathBuf {
    let named = directory_for(database).join(copy);
    if copy.file_name() == Some(copy.as_os_str()) && named.is_file() {
        named
    } else {
        copy.to_owned()
    }
}

/// Makes a checked copy of `copy` at `staged`, leaving `copy` as it is.
fn stage(copy: &Path, staged: &Path) -> Result<(), RestoreError> {
    let unreadable = |fault: CopyFault| RestoreError::Unreadable {
        path: copy.to_owned(),
        source: fault.into(),
    };
    fs_err::metadata(copy).map_err(|error| unreadable(error.into()))?;
    let source = read_only(copy).map_err(|error| unreadable(error.into()))?;
    let version: u32 = source
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| unreadable(error.into()))?;
    let supported = u32::try_from(STEPS.len()).unwrap_or(u32::MAX);
    if version > supported {
        return Err(RestoreError::Newer {
            path: copy.to_owned(),
            found: version,
            supported,
        });
    }
    if !is_aeri(&source, version).map_err(unreadable)? {
        return Err(RestoreError::Foreign {
            path: copy.to_owned(),
        });
    }
    // Of the copy itself, because copying it rebuilds its indexes and so hides damage to one.
    // What this passes over on a read-only connection, the check of the staged copy finds.
    quick_check(&source)
        .and_then(|()| vacuum_into(&source, staged))
        .and_then(|()| check(staged))
        .and_then(|()| Ok(fs_err::File::open(staged)?.sync_all()?))
        .map_err(unreadable)
}

/// Whether `database` has every table and column aeri's has at `version`.
fn is_aeri(database: &Connection, version: u32) -> Result<bool, CopyFault> {
    let Some(version) = usize::try_from(version).ok().filter(|version| *version > 0) else {
        return Ok(false);
    };
    let mut wanted = Connection::open_in_memory()?;
    MIGRATIONS
        .to_version(&mut wanted, version)
        .map_err(|error| CopyFault::Io(io::Error::other(error)))?;
    Ok(columns(&wanted)?.is_subset(&columns(database)?))
}

fn columns(database: &Connection) -> rusqlite::Result<BTreeSet<(String, String)>> {
    database
        .prepare(
            "SELECT m.name, c.name FROM sqlite_schema AS m, pragma_table_info(m.name) AS c \
             WHERE m.type = 'table'",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// The database that was replaced, as it is now among the copies.
struct Kept {
    path: PathBuf,
    /// It is a copy that passed SQLite's check, and not the files of a damaged database.
    checked: bool,
}

/// Keeps the database at `target` among the copies of `database`.
fn keep(database: &Path, target: &Path) -> Result<Option<Kept>, RestoreError> {
    let directory = directory_for(database);
    let failed = |path: &Path, fault: CopyFault| RestoreError::Keep {
        path: path.to_owned(),
        source: fault.into(),
    };
    if !target
        .try_exists()
        .map_err(|error| failed(&directory, error.into()))?
    {
        return Ok(None);
    }
    // Read-only, so that nothing of the database changes before it is kept.
    let copied = read_only(target)
        .map_err(|source| (directory.clone(), CopyFault::from(source)))
        .and_then(|connection| {
            make(
                &connection,
                database,
                CopyReason::Restore,
                SystemTime::now(),
            )
            .map_err(|failed| (failed.path, failed.source.0))
        });
    match copied {
        Ok(path) => Ok(Some(Kept {
            path,
            checked: true,
        })),
        Err((_, fault)) => {
            tracing::warn!(
                error = %fault,
                "the database cannot be copied as SQLite reads it; keeping its files as they are"
            );
            let path =
                keep_files(&directory, target).map_err(|(path, fault)| failed(&path, fault))?;
            Ok(Some(Kept {
                path,
                checked: false,
            }))
        }
    }
}

/// Keeps the database at `target` and its logs byte for byte, under the name of a copy.
fn keep_files(directory: &Path, target: &Path) -> Result<PathBuf, (PathBuf, CopyFault)> {
    let fault = |path: &Path| {
        let path = path.to_owned();
        move |fault: CopyFault| (path, fault)
    };
    let version: u32 = read_only(target)
        .and_then(|connection| {
            connection.pragma_query_value(None, "user_version", |row| row.get(0))
        })
        .unwrap_or(0);
    let time = Connection::open_in_memory()
        .and_then(|connection| stamp(&connection, SystemTime::now()))
        .map_err(|error| fault(directory)(error.into()))?;
    let path = directory.join(format!(
        "{time}-v{version}-{}.db",
        CopyReason::Restore.name()
    ));
    fs_err::create_dir_all(directory).map_err(|error| fault(&path)(error.into()))?;
    remove_partial(directory);
    // The database last: once it has its name, its logs are beside it.
    for suffix in LOGS.into_iter().chain([""]) {
        let from = suffixed(target, suffix);
        let to = suffixed(&path, suffix);
        keep_file(directory, &from, &to).map_err(fault(&to))?;
    }
    sync_directory(directory)
        .and_then(|()| sync_directory(parent_of(directory)))
        .map_err(|error| fault(&path)(error.into()))?;
    Ok(path)
}

fn keep_file(directory: &Path, from: &Path, to: &Path) -> Result<(), CopyFault> {
    if !from.try_exists()? {
        return Ok(());
    }
    let partial = tempfile::Builder::new()
        .prefix(PARTIAL)
        .tempfile_in(directory)?;
    fs_err::copy(from, partial.path())?;
    fs_err::File::open(partial.path())?.sync_all()?;
    partial.persist(to).map_err(|error| error.error)?;
    Ok(())
}

/// Puts `staged` in place of the database at `target`.
fn install(
    staged: &Path,
    target: &Path,
    kept: Option<&Kept>,
    reached: &mut impl FnMut(Step) -> io::Result<()>,
) -> Result<(), CopyFault> {
    if let Some(kept) = kept {
        // Into the database, so that it is whole without its logs should this stop here.
        match fold_logs(target) {
            Ok(()) => {}
            // A damaged one is kept with its logs already, and is not whole either way.
            Err(error) if !kept.checked => {
                tracing::warn!(%error, "the damaged database's log could not be folded into it");
            }
            Err(error) => return Err(error),
        }
    }
    reached(Step::Folded)?;
    for suffix in LOGS.into_iter().chain(["-shm"]) {
        remove_if_there(&suffixed(target, suffix))?;
    }
    sync_directory(parent_of(target))?;
    reached(Step::LogsRemoved)?;
    fs_err::rename(staged, target)?;
    Ok(())
}

fn fold_logs(database: &Path) -> Result<(), CopyFault> {
    let mode: String = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)?
        .pragma_update_and_check(None, "journal_mode", "DELETE", |row| row.get(0))?;
    if mode.eq_ignore_ascii_case("delete") {
        Ok(())
    } else {
        Err(CopyFault::Io(io::Error::other(format!(
            "SQLite left the database in {mode} mode"
        ))))
    }
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs_err::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
