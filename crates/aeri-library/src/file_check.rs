//! What is wrong with the files in the library's folders, found on a thread of its own.
//!
//! The thread, `aeri-library-health`, takes one check at a time and writes nothing. It asks the
//! database's writer for the folders and for the files that have a row, so a check waits for the
//! scan that is running before it starts. It walks the folders by the scanner's rules, and also
//! looks at hidden files whose names a write gives its copies. Then it reads each file, on this
//! thread alone, so that a long check holds up neither a write nor the writer. A file that reads
//! is then checked as a write of its own tags would check it.
//!
//! The check is a job its owner is told of. The thread looks at the job's [`Stopper`], and at
//! whether anyone still awaits the report, between two entries of the listing and between two
//! files.
//!
//! A parser that panics on one file makes that file's finding, and the thread goes on.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use aeri_core::{JobKind, Stopper, Tags, caught};
use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot};

use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::{self, Notify};
use crate::read::{self, ReadError};
use crate::running::Running;
use crate::scan;
use crate::write::{WritableTags, WriteError, check_file, is_leftover};

#[cfg(test)]
mod tests;

/// What a check of the library's files found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileReport {
    /// What is wrong, in path order.
    pub findings: Box<[FileFinding]>,
    /// Whether the check was stopped before it had looked at every file.
    pub stopped: bool,
}

/// One thing that is wrong on disk, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileFinding {
    /// The file or folder it is wrong with.
    pub path: PathBuf,
    /// What is wrong.
    pub problem: FileProblem,
}

/// What is wrong with a file or folder.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FileProblem {
    /// A file cannot be opened or read.
    #[error("cannot read the file: {reason}; check that aeri may read it, and the disk")]
    CannotReadFile {
        /// What the system reported.
        reason: Box<str>,
    },
    /// A folder, or something in it, cannot be listed.
    #[error("cannot read the folder: {reason}; check that aeri may read it, and the disk")]
    CannotReadFolder {
        /// What the system reported.
        reason: Box<str>,
    },
    /// A library folder is not there, is not a folder, or is empty though the library knows files
    /// under it, as the mount folder of a disk that is not mounted can be.
    #[error("the library folder is not there; connect its disk, or put it back")]
    FolderGone,
    /// A file is not FLAC or MP3.
    #[error("not a FLAC or MP3 file")]
    NotAudio,
    /// A file is FLAC or MP3, and is malformed or cut short.
    #[error("malformed: {reason}; replace the file")]
    Damaged {
        /// What is wrong with it.
        reason: &'static str,
    },
    /// Writing the file's own tags to it would be refused. A file whose tags cannot be written
    /// at all is not checked: what is wrong with them is in the tags.
    #[error("{}", unnamed(.0))]
    Refused(Arc<WriteError>),
    /// The copy a write was working on, which a crash left beside the file.
    #[error("left by a write that did not finish; delete it once no write is running")]
    Leftover,
    /// aeri, or a parser it uses, panicked on the file.
    #[error(
        "a fault in aeri or its tag parser stopped the check of this file ({reason}); please \
         report it, with the file if you can"
    )]
    Panicked {
        /// What the panic said.
        reason: Box<str>,
    },
}

/// What `error` says, without the name of the file, which the finding has beside it.
fn unnamed(error: &WriteError) -> String {
    let said = error.to_string();
    let named = format!("cannot write {}: ", error.path().display());
    said.strip_prefix(&named).map_or_else(
        || said.clone(),
        |why| format!("cannot save tags to the file: {why}"),
    )
}

/// What the check starts from, as the database has it.
#[derive(Debug)]
pub(crate) struct Folders {
    /// The library's folders.
    pub(crate) roots: Vec<PathBuf>,
    /// The files that have a row.
    pub(crate) known: BTreeSet<PathBuf>,
}

/// One check for the health thread, and where its report goes.
#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) reply: oneshot::Sender<Result<FileReport, LibraryError>>,
    pub(crate) stopper: Stopper,
}

/// How often the thread looks up while it waits for the writer.
const LOOK_UP_EVERY: Duration = Duration::from_millis(100);

/// The health thread: one check at a time, until the library drops its sender.
pub(crate) fn serve(
    jobs: Receiver<Job>,
    writer: &mpsc::UnboundedSender<library::Job>,
    notify: &Notify,
) {
    for Job { reply, stopper } in jobs {
        let mut running = Running::start(notify, JobKind::FileCheck, None, Some(stopper.clone()));
        let asked = || reply.is_closed() || stopper.stop_requested();
        let result = folders(writer, &asked).map(|folders| check(folders, &asked, &mut running));
        // Before the answer, so that the job has ended when the caller has it.
        drop(running);
        if reply.send(result).is_err() {
            tracing::debug!("nobody was waiting for the check of the files");
        }
    }
}

/// The folders and known files, or `None` when `asked` to stop before the writer answered.
fn folders(
    writer: &mpsc::UnboundedSender<library::Job>,
    asked: &dyn Fn() -> bool,
) -> Result<Option<Folders>, LibraryError> {
    let (reply, answer) = std::sync::mpsc::channel();
    writer
        .send(library::Job::Folders { reply })
        .map_err(|_| LibraryError::Stopped)?;
    loop {
        if asked() {
            return Ok(None);
        }
        match answer.recv_timeout(LOOK_UP_EVERY) {
            Ok(folders) => return folders.map(Some),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(LibraryError::Stopped),
        }
    }
}

/// What the walk of the library's folders finds.
#[derive(Default)]
struct Listing {
    files: BTreeSet<PathBuf>,
    leftovers: BTreeSet<PathBuf>,
    /// What could not be listed, or is not there.
    folders: BTreeMap<PathBuf, FileProblem>,
}

/// Lists the folders, then reads each file, until `asked` to stop.
fn check(
    folders: Option<Folders>,
    asked: &dyn Fn() -> bool,
    running: &mut Running<'_>,
) -> FileReport {
    let mut listing = Listing::default();
    let listed = folders.is_some_and(|folders| {
        folders
            .roots
            .iter()
            .all(|root| list(root, &folders.known, asked, &mut listing))
    });
    let mut findings: BTreeMap<PathBuf, FileProblem> = listing.folders;
    // A write under way removes its copy, or renames it over the file.
    findings.extend(
        listing
            .leftovers
            .into_iter()
            .filter(|path| fs_err::symlink_metadata(path).is_ok())
            .map(|path| (path, FileProblem::Leftover)),
    );
    let mut stopped = !listed;
    if listed {
        running.has_total(listing.files.len() as u64);
        let mut interner = Interner::default();
        for path in listing.files {
            if asked() {
                stopped = true;
                break;
            }
            if let Some(problem) = look_at(&path, &mut interner) {
                findings.insert(path, problem);
            }
            running.advance(1);
        }
    }
    FileReport {
        findings: findings
            .into_iter()
            .map(|(path, problem)| FileFinding { path, problem })
            .collect(),
        stopped,
    }
}

/// Adds what is under `root` to `listing`, and says whether it got through it before it was
/// `asked` to stop.
fn list(
    root: &Path,
    known: &BTreeSet<PathBuf>,
    asked: &dyn Fn() -> bool,
    listing: &mut Listing,
) -> bool {
    match rustix::fs::stat(root) {
        // One that cannot be listed is the walk's to report.
        Ok(found) if FileType::from_raw_mode(found.st_mode) == FileType::Directory => {
            if matches!(scan::holds_anything(root), Ok(false))
                && known.iter().any(|path| path.starts_with(root))
            {
                listing
                    .folders
                    .insert(root.to_owned(), FileProblem::FolderGone);
                return true;
            }
        }
        Ok(_) => {
            listing
                .folders
                .insert(root.to_owned(), FileProblem::FolderGone);
            return true;
        }
        Err(error) => {
            let problem = if error == Errno::NOENT {
                FileProblem::FolderGone
            } else {
                FileProblem::CannotReadFolder {
                    reason: reason(&error.into()),
                }
            };
            listing.folders.insert(root.to_owned(), problem);
            return true;
        }
    }
    let under_root = known.iter().map(PathBuf::as_path);
    // Serial: on the shared pool, a scan's readers can keep the walk waiting until it gives up,
    // and a folder that is fine would be reported.
    let walk = scan::walk(root, under_root, is_leftover).parallelism(jwalk::Parallelism::Serial);
    for entry in walk {
        if asked() {
            return false;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let path = error.path().unwrap_or(root).to_owned();
                let reason = error
                    .io_error()
                    .map_or_else(|| error.to_string().into(), reason);
                listing
                    .folders
                    .insert(path, FileProblem::CannotReadFolder { reason });
                continue;
            }
        };
        // A directory that cannot be listed is reported on the entry that names it.
        if let Some(error) = entry
            .read_children
            .as_ref()
            .and_then(jwalk::ReadChildren::error)
        {
            let reason = error
                .io_error()
                .map_or_else(|| error.to_string().into(), reason);
            listing
                .folders
                .insert(entry.path(), FileProblem::CannotReadFolder { reason });
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if known.contains(&path) || scan::is_new_audio(&path, root) {
            listing.files.insert(path);
        } else if is_leftover(entry.file_name()) {
            listing.leftovers.insert(path);
        }
    }
    true
}

/// Why a write of `tags`, which the file at `path` holds, would be refused.
fn refusal(path: &Path, tags: &Tags) -> Option<FileProblem> {
    let tags = WritableTags::try_from(tags).ok()?;
    match caught(|| check_file(path, &tags)) {
        Err(reason) => Some(panicked(path, reason)),
        Ok(Ok(())) => None,
        // Moved or removed since it was read.
        Ok(Err(WriteError::Io { source, .. })) if source.kind() == io::ErrorKind::NotFound => None,
        Ok(Err(WriteError::Io { source, .. })) => Some(FileProblem::CannotReadFile {
            reason: reason(&source),
        }),
        Ok(Err(error)) => Some(FileProblem::Refused(Arc::new(error))),
    }
}

fn panicked(path: &Path, reason: Box<str>) -> FileProblem {
    tracing::error!(path = %path.display(), %reason, "panicked on a file");
    FileProblem::Panicked { reason }
}

/// The system's own words, without the path that the finding already has.
fn reason(error: &io::Error) -> Box<str> {
    error.to_string().into()
}

/// Reads one file as a scan would, and says what is wrong with it.
fn look_at(path: &Path, interner: &mut Interner) -> Option<FileProblem> {
    // Opened here first: the reader's error for this carries the path in its words.
    // To read only is the flag of no bits.
    match rustix::fs::open(path, OFlags::CLOEXEC, Mode::empty()) {
        Ok(opened) => drop(opened),
        // Moved or removed since it was listed: there is nothing left to say of it.
        Err(Errno::NOENT) => return None,
        Err(error) => {
            return Some(FileProblem::CannotReadFile {
                reason: reason(&error.into()),
            });
        }
    }
    // A panic costs this file only: the interner's two caches are valid at any length, and the
    // rest is the read's own.
    match caught(|| read::read_with(path, interner)) {
        Err(reason) => Some(panicked(path, reason)),
        Ok(Ok(read)) => refusal(path, &read.track.tags),
        Ok(Err(ReadError::Io { source, .. })) => Some(FileProblem::CannotReadFile {
            reason: reason(&source),
        }),
        Ok(Err(ReadError::Unsupported { .. })) => Some(FileProblem::NotAudio),
        Ok(Err(ReadError::Corrupt { reason, .. })) => Some(FileProblem::Damaged { reason }),
    }
}
