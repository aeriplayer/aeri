//! A change set, checked and written, on a thread of its own.
//!
//! The thread, `aeri-library-apply`, takes one change set at a time, so two are never written at
//! once, and a long write does not hold up the database's writer.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use aeri_core::{Change, ChangeSet, FileChange};
use rustix::fs::{Access, access};
use rustix::io::Errno;
use tokio::sync::oneshot;

use crate::write::{Normalization, TagsError, WritableTags, WriteError, check, write};

#[cfg(test)]
mod tests;

/// What a check found: one result per file, in the change set's order.
#[derive(Debug)]
#[non_exhaustive]
pub struct CheckReport {
    /// Each file and what a write of it would do.
    pub files: Box<[Checked]>,
}

impl CheckReport {
    /// Whether no file has an error.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.files.iter().all(|file| file.result.is_ok())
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

/// How far a write got. Files are written in the change set's order.
#[derive(Debug)]
#[non_exhaustive]
pub struct ApplyReport {
    /// The files that were written.
    pub applied: Box<[Applied]>,
    /// The file the write stopped at, when one failed.
    pub failed: Option<Failed>,
    /// The files after it, which are as they were. Empty unless `failed` is set.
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
    /// the file may hold the new tags.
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
}

/// One change set for the apply thread, and where its report goes.
#[derive(Debug)]
pub(crate) enum Job {
    Check {
        changes: Arc<ChangeSet>,
        reply: oneshot::Sender<CheckReport>,
    },
    Apply {
        changes: Arc<ChangeSet>,
        reply: oneshot::Sender<ApplyReport>,
    },
}

impl Job {
    fn run(self) {
        match self {
            Self::Check { changes, reply } => check_all(&changes, reply),
            Self::Apply { changes, reply } => apply_all(&changes, reply),
        }
    }
}

/// The apply thread: one job at a time, until the library drops its sender.
pub(crate) fn serve(jobs: Receiver<Job>) {
    for job in jobs {
        job.run();
    }
}

fn check_all(changes: &ChangeSet, reply: oneshot::Sender<CheckReport>) {
    let mut seen = Seen::new();
    let mut files = Vec::new();
    for file in changes.files() {
        if reply.is_closed() {
            break;
        }
        let result =
            prepare(file, &mut seen).and_then(|tags| Ok(check(file.path(), file.stamp(), &tags)?));
        files.push(Checked {
            path: file.path().to_owned(),
            other_links: other_links(file.path()),
            result,
        });
    }
    let report = CheckReport {
        files: files.into(),
    };
    if reply.send(report).is_err() {
        tracing::debug!("nobody was waiting for the check");
    }
}

/// Writes each file until one fails or nobody awaits the report any more.
fn apply_all(changes: &ChangeSet, reply: oneshot::Sender<ApplyReport>) {
    let mut seen = Seen::new();
    let mut applied = Vec::new();
    let mut failed = None;
    let mut files = changes.files().iter();
    for file in files.by_ref() {
        if reply.is_closed() {
            break;
        }
        let path = file.path().to_owned();
        match prepare(file, &mut seen).and_then(|tags| Ok(write(file.path(), file.stamp(), &tags)?))
        {
            Ok(written) => applied.push(Applied {
                path,
                normalizations: written.normalizations,
            }),
            Err(error) => {
                failed = Some(Failed { path, error });
                break;
            }
        }
    }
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
