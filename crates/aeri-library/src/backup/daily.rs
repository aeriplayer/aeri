//! The daily copy, made on a thread of its own, `aeri-library-backup`.
//!
//! The thread looks as it starts and then every [`Schedule::every`], so that opening the library
//! does not wait for a copy, and a session left open makes the next one too. It reads through a
//! read-only connection: under write-ahead logging the writer carries on while a copy is made.
//! Without the log, as on a network disk, the writer's next commit waits until the copy is done,
//! and where the disk locks out other readers too, so does whatever next reads the database.
//!
//! A copy is due unless a daily one is dated within the last day, so one dated in the future, by
//! a clock that was wrong, stands in for none. A library with no tracks and no playlists is never
//! copied: were the database lost and made anew, empty copies would push the good ones out.
//!
//! Closing the library lets a copy under way finish.

use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OpenFlags};

use super::{CopyFailed, CopyReason, copy, directory_for, files, reason_of, stamp};
use crate::schema;

/// What tells the time.
pub(crate) type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// A daily copy this old or younger is the day's.
const DAY: Duration = Duration::from_hours(24);

/// When daily copies are looked for.
pub(crate) struct Schedule {
    pub(crate) now: Clock,
    /// How long after one look the next one is taken, which is also when a copy that failed is
    /// tried again.
    pub(crate) every: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            now: Arc::new(SystemTime::now),
            every: Duration::from_hours(1),
        }
    }
}

/// The thread that makes the daily copies. Dropping it waits for a copy under way, and ends it.
#[derive(Debug)]
pub(crate) struct Daily {
    /// Nothing is ever sent: the thread stops when this is gone.
    stop: Option<Sender<Infallible>>,
    thread: Option<JoinHandle<()>>,
}

impl Daily {
    /// Starts looking for copies to make of the database at `database`.
    pub(crate) fn start(database: &Path, schedule: Schedule) -> io::Result<Self> {
        let database = database.to_owned();
        let (stop, stopped) = mpsc::channel::<Infallible>();
        let thread = thread::Builder::new()
            .name("aeri-library-backup".into())
            .spawn(move || {
                loop {
                    if let Err(failed) = copy_if_due(&database, (schedule.now)()) {
                        tracing::warn!(
                            error = %failed.source,
                            copy = %failed.path.display(),
                            "the daily copy of the database could not be made and will be tried \
                             again; make sure that folder is writable and its disk has room"
                        );
                    }
                    if stopped.recv_timeout(schedule.every) != Err(RecvTimeoutError::Timeout) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Daily {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the library backup thread panicked");
        }
    }
}

/// Makes a daily copy of the database at `database` if, at `now`, one is due.
fn copy_if_due(database: &Path, now: SystemTime) -> Result<(), CopyFailed> {
    let failed = |source: rusqlite::Error| CopyFailed {
        path: directory_for(database),
        source: super::CopyFault::from(source).into(),
    };
    let connection = schema::open(database, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(failed)?;
    if made_since(database, &connection, now).map_err(failed)? {
        return Ok(());
    }
    let holds_something: bool = connection
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM track) OR EXISTS (SELECT 1 FROM playlist)",
            [],
            |row| row.get(0),
        )
        .map_err(failed)?;
    if !holds_something {
        return Ok(());
    }
    #[cfg(test)]
    let connection = crate::testing::watch_copy(connection, database);
    copy(&connection, database, CopyReason::Daily, now).map(|_: PathBuf| ())
}

/// Whether a daily copy is dated within the day that ends at `now`.
fn made_since(database: &Path, connection: &Connection, now: SystemTime) -> rusqlite::Result<bool> {
    // Names hold times of one shape, so they compare as the times do.
    let from = stamp(
        connection,
        now.checked_sub(DAY).unwrap_or(SystemTime::UNIX_EPOCH),
    )?;
    let to = stamp(connection, now)?;
    Ok(files(&directory_for(database)).any(|(name, _)| {
        reason_of(&name) == Some(CopyReason::Daily)
            && name
                .get(..from.len())
                .is_some_and(|time| (from.as_str()..=to.as_str()).contains(&time))
    }))
}

#[cfg(test)]
mod tests;
