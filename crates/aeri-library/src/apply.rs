//! A change set, checked and written, on a thread of its own.
//!
//! The thread, `aeri-library-apply`, takes one change set at a time, so two are never written at
//! once, and a long write does not hold up the database's writer. The files it wrote are read
//! again here, by the scanner's reader, and the database's writer stores them, so that the
//! snapshot holds the new tags without a rescan.
//!
//! Each check and write is a job its owner is told of, from here. The thread looks at the job's
//! [`Stopper`] before each file, so a job ends between two files once asked.
//!
//! A parser that panics on one file makes that file's error, [`ApplyError::Panicked`], and the
//! thread goes on.

use std::collections::{HashMap, HashSet};
use std::iter;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use aeri_core::{Change, ChangeSet, FileChange, FileStamp, JobKind, Stopper};
use rustix::fs::{Access, access};
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot};

use crate::caught::caught;
use crate::intern::Interner;
use crate::library::{self, Notify};
use crate::read;
use crate::running::Running;
use crate::scan::{self, Rewrite};
use crate::write::{Normalization, TagsError, WritableTags, WriteError, check, stage};

#[cfg(test)]
mod tests;

/// What a check found: one result per file it looked at, in the change set's order.
#[derive(Debug)]
#[non_exhaustive]
pub struct CheckReport {
    /// Each file and what a write of it would do.
    pub files: Box<[Checked]>,
    /// The files the check was stopped before it looked at. Empty unless it was stopped.
    pub not_attempted: Box<[PathBuf]>,
}

impl CheckReport {
    /// Whether every file was looked at and none has an error.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.not_attempted.is_empty() && self.files.iter().all(|file| file.result.is_ok())
    }

    /// `changes`, which this is the report of, without the files that cannot be written. Files a
    /// stopped check did not reach stay: nothing says they cannot be written.
    #[must_use]
    pub fn writable_part(&self, changes: &ChangeSet) -> ChangeSet {
        let refused: HashSet<&Path> = self
            .files
            .iter()
            .filter(|file| file.result.is_err())
            .map(|file| file.path.as_path())
            .collect();
        changes.filtered(|file| !refused.contains(file.path()))
    }
}

/// What a check found for one file.
#[derive(Debug)]
#[non_exhaustive]
pub struct Checked {
    /// The file, as the change set names it.
    pub path: PathBuf,
    /// Other hard links to the file: they keep the old tags after a write.
    pub other_links: u64,
    /// What a write would change beside the tags, or why the file cannot be written.
    pub result: Result<Box<[Normalization]>, ApplyError>,
}

/// How far a write got. Files are written in the change set's order, so those written come
/// first, then the one that failed, then those not attempted.
#[derive(Debug)]
#[non_exhaustive]
pub struct ApplyReport {
    /// The files that were written.
    pub applied: Box<[Applied]>,
    /// The file the write stopped at, when one failed.
    pub failed: Option<Failed>,
    /// The files after those, which are as they were. Empty unless the write stopped at a file
    /// that failed, or, with `failed` unset, because it was asked to stop.
    pub not_attempted: Box<[PathBuf]>,
}

/// A file that was written.
#[derive(Debug)]
#[non_exhaustive]
pub struct Applied {
    /// The file, as the change set names it.
    pub path: PathBuf,
    /// What the write changed beside the tags.
    pub normalizations: Box<[Normalization]>,
}

/// The file a write stopped at.
#[derive(Debug)]
#[non_exhaustive]
pub struct Failed {
    /// The file, as the change set names it.
    pub path: PathBuf,
    /// Why it was not written. See [`write()`](crate::write()) for the one error after which
    /// the file may hold the new tags; after [`ApplyError::Panicked`] it never does.
    pub error: ApplyError,
}

/// Why one file of a change set cannot be written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ApplyError {
    /// The planned tags cannot be written to any file.
    #[error(transparent)]
    Tags(#[from] TagsError),

    /// The file may not be written.
    #[error("{} is read-only; make it writable to change it", .path.display())]
    ReadOnlyFile {
        /// The file.
        path: PathBuf,
    },

    /// The folder the file is in may not be written, so the file cannot be replaced.
    #[error(
        "the folder {} is read-only; make it writable to change the files in it",
        .path.display()
    )]
    ReadOnlyFolder {
        /// The folder.
        path: PathBuf,
    },

    /// An earlier change is of the same file under another path.
    #[error("{} is the same file as {}; keep one of them", .path.display(), .first.display())]
    SameFile {
        /// The file.
        path: PathBuf,
        /// The path the earlier change names it by.
        first: PathBuf,
    },

    /// The file's tags cannot be written.
    #[error(transparent)]
    Write(#[from] WriteError),

    /// aeri, or a parser it uses, panicked on the file, which is as it was.
    #[error(
        "a fault in aeri or its tag parser, not in anything you did, stopped work on {} \
         ({reason}); please report it, with the file if you can",
        .path.display()
    )]
    Panicked {
        /// The file.
        path: PathBuf,
        /// What the panic said.
        reason: Box<str>,
    },
}

/// One change set for the apply thread, and where its report goes.
#[derive(Debug)]
pub(crate) enum Job {
    Check {
        changes: Arc<ChangeSet>,
        reply: oneshot::Sender<CheckReport>,
        stopper: Stopper,
    },
    Apply {
        changes: Arc<ChangeSet>,
        reply: oneshot::Sender<ApplyReport>,
        stopper: Stopper,
    },
}

impl Job {
    fn run(self, writer: &mpsc::UnboundedSender<library::Job>, notify: &Notify) {
        match self {
            Self::Check {
                changes,
                reply,
                stopper,
            } => check_all(&changes, reply, &stopper, notify),
            Self::Apply {
                changes,
                reply,
                stopper,
            } => apply_all(&changes, reply, &stopper, writer, notify),
        }
    }
}

/// The apply thread: one job at a time, until the library drops its sender.
pub(crate) fn serve(
    jobs: Receiver<Job>,
    writer: &mpsc::UnboundedSender<library::Job>,
    notify: &Notify,
) {
    for job in jobs {
        job.run(writer, notify);
    }
}

/// The job of doing `changes`, listed until the returned guard is dropped.
fn running<'a>(
    notify: &'a Notify,
    changes: &Arc<ChangeSet>,
    kind: fn(Arc<ChangeSet>) -> JobKind,
    stopper: &Stopper,
) -> Running<'a> {
    let total = changes.files().len() as u64;
    Running::start(
        notify,
        kind(Arc::clone(changes)),
        Some(total),
        Some(stopper.clone()),
    )
}

/// Looks at each file until it is asked to stop or nobody awaits the report any more.
fn check_all(
    changes: &Arc<ChangeSet>,
    reply: oneshot::Sender<CheckReport>,
    stopper: &Stopper,
    notify: &Notify,
) {
    let kind = |changes| JobKind::Check { changes };
    let mut running = running(notify, changes, kind, stopper);
    let mut seen = Seen::new();
    let mut checked = Vec::new();
    let mut files = changes.files().iter();
    while !(reply.is_closed() || stopper.stop_requested())
        && let Some(file) = files.next()
    {
        let result = as_this_files_error(file.path(), || {
            let tags = prepare(file, &mut seen)?;
            Ok(check(file.path(), file.stamp(), &tags)?)
        });
        checked.push(Checked {
            path: file.path().to_owned(),
            other_links: other_links(file.path()),
            result,
        });
        running.advance(1);
    }
    let report = CheckReport {
        files: checked.into(),
        not_attempted: files.map(|file| file.path().to_owned()).collect(),
    };
    if reply.send(report).is_err() {
        tracing::debug!("nobody was waiting for the check");
    }
}

/// Runs `work` on the file at `path`; a panic in it is that file's error.
///
/// A panic in the work this thread gives it leaves nothing half-changed that is used again.
/// [`Seen`] takes one insert, after everything that can fail. [`Interner`] only adds to two
/// caches that are each valid at any length. The change set is only read, and the parsers share
/// nothing between files but tables built once. All else the work makes is its own, and
/// unwinding drops it: the temporary copy of a file removes itself when dropped.
fn as_this_files_error<T>(
    path: &Path,
    work: impl FnOnce() -> Result<T, ApplyError>,
) -> Result<T, ApplyError> {
    caught(work).unwrap_or_else(|reason| {
        tracing::error!(path = %path.display(), %reason, "panicked on a file");
        Err(ApplyError::Panicked {
            path: path.to_owned(),
            reason,
        })
    })
}

/// Writes each file until one fails, it is asked to stop or nobody awaits the report any more.
fn apply_all(
    changes: &Arc<ChangeSet>,
    reply: oneshot::Sender<ApplyReport>,
    stopper: &Stopper,
    writer: &mpsc::UnboundedSender<library::Job>,
    notify: &Notify,
) {
    let kind = |changes| JobKind::Write { changes };
    let mut running = running(notify, changes, kind, stopper);
    let mut seen = Seen::new();
    let mut interner = Interner::default();
    let mut rewrites = Vec::new();
    let mut applied = Vec::new();
    let mut failed = None;
    let mut files = changes.files().iter();
    while !(reply.is_closed() || stopper.stop_requested())
        && let Some(file) = files.next()
    {
        let path = file.path().to_owned();
        // Only the staging is caught: it has all the parsing, and a panic in it cannot have
        // replaced the file.
        let written = as_this_files_error(file.path(), || {
            let tags = prepare(file, &mut seen)?;
            Ok(stage(file.path(), file.stamp(), &tags)?)
        })
        .and_then(|staged| Ok(staged.commit()?));
        match written {
            Ok(written) => {
                read_back(&path, written.stamp, &mut interner, &mut rewrites);
                applied.push(Applied {
                    path,
                    normalizations: written.normalizations,
                });
                running.advance(1);
            }
            Err(error) => {
                failed = Some(Failed { path, error });
                break;
            }
        }
    }
    // Even when nobody awaits the report: the files are written all the same.
    publish(rewrites, writer);
    let report = ApplyReport {
        applied: applied.into(),
        failed,
        not_attempted: files.map(|file| file.path().to_owned()).collect(),
    };
    if let Err(report) = reply.send(report) {
        tracing::warn!(
            written = report.applied.len(),
            "a write of a change set was abandoned"
        );
    }
}

/// Reads a written file again, under the name its change gives it and, where that leads through a
/// symlink, the name a scan knows it by.
fn read_back(path: &Path, stamp: FileStamp, interner: &mut Interner, rewrites: &mut Vec<Rewrite>) {
    let Some((size, mtime_ns)) = scan::stamp_columns(stamp) else {
        tracing::warn!(path = %path.display(), "the written file has a time the library cannot hold");
        return;
    };
    let resolved = fs_err::canonicalize(path)
        .ok()
        .filter(|target| target != path);
    for name in iter::once(path).chain(resolved.as_deref()) {
        // The file is written whatever happens here, so a panic is only logged.
        match caught(|| read::read_with(name, interner)) {
            Ok(Ok(read)) => rewrites.push(Rewrite {
                size,
                mtime_ns,
                read,
            }),
            Ok(Err(error)) => {
                tracing::warn!(%error, path = %name.display(), "cannot read the written file; a rescan reads it");
            }
            Err(reason) => {
                tracing::error!(%reason, path = %name.display(), "panicked reading the written file");
            }
        }
    }
}

/// Has the writer store what was read, and waits until it is in the snapshot.
fn publish(rewrites: Vec<Rewrite>, writer: &mpsc::UnboundedSender<library::Job>) {
    if rewrites.is_empty() {
        return;
    }
    let (done, published) = oneshot::channel();
    let job = library::Job::Rewritten { rewrites, done };
    if writer.send(job).is_err() || published.blocking_recv().is_err() {
        tracing::debug!("the library writer stopped before it stored the written files");
    }
}

/// Each file of the job so far, resolved, under the path its change names it by.
type Seen<'a> = HashMap<PathBuf, &'a Path>;

/// What is looked at before a file's contents, in the same order for a check and a write.
fn prepare<'a>(file: &'a FileChange, seen: &mut Seen<'a>) -> Result<WritableTags, ApplyError> {
    let path = file.path();
    let Change::Tags(change) = file.change();
    let tags = WritableTags::try_from(change.after())?;
    let resolved = fs_err::canonicalize(path).map_err(|source| WriteError::Io {
        path: path.to_owned(),
        source,
    })?;
    if let Some(&first) = seen.get(&resolved) {
        return Err(ApplyError::SameFile {
            path: path.to_owned(),
            first: first.to_owned(),
        });
    }
    // A file replaced by a copy needs no permission of its own, but one that is read-only says
    // that it is not to be changed.
    writable(&resolved, Access::WRITE_OK, || ApplyError::ReadOnlyFile {
        path: path.to_owned(),
    })?;
    if let Some(folder) = resolved.parent() {
        writable(folder, Access::WRITE_OK.union(Access::EXEC_OK), || {
            ApplyError::ReadOnlyFolder {
                path: folder.to_owned(),
            }
        })?;
    }
    seen.insert(resolved, path);
    Ok(tags)
}

/// Asks the system whether `path` may be used as `wanted`, without opening it.
fn writable(
    path: &Path,
    wanted: Access,
    refused: impl FnOnce() -> ApplyError,
) -> Result<(), ApplyError> {
    access(path, wanted).map_err(|error| match error {
        Errno::NOENT => WriteError::Io {
            path: path.to_owned(),
            source: error.into(),
        }
        .into(),
        _ => refused(),
    })
}

/// How many hard links the file at `path` has beside this one; none when it cannot be looked at.
fn other_links(path: &Path) -> u64 {
    fs_err::metadata(path).map_or(0, |metadata| metadata.nlink().saturating_sub(1))
}
