//! A change set, checked and carried out, on a thread of its own.
//!
//! The thread, `aeri-library-apply`, takes one change set at a time, so the user's files are never
//! written for two at once, and a long write does not hold up the database's writer. A conversion only reads the
//! user's files and can take far longer, so it has a thread of its own,
//! `aeri-library-convert`, and does not hold up the other writes. The files it wrote are read
//! again here, by the scanner's reader, and the database's writer stores them, so that the
//! snapshot holds the new tags without a rescan.
//!
//! A moved file is stored before the next file is touched, so that a crash leaves at most one for
//! a scan to find. The writer tells of each move as it stores it, and publishes a snapshot when
//! the job ends, or sooner when a move takes the place another has just left. A folder's change
//! of name is one step on the disk, so all its tracks are stored and published together, before
//! any file moves.
//!
//! Trashed files and folders are stored together, after the last of them: only then can the matching see that
//! both of two copies went.
//!
//! Each check and write is a job its owner is told of, from here. The thread looks at the job's
//! [`Stopper`] before each file, so a job ends between two files once asked. The programs of a
//! conversion are also ended as they run.
//!
//! A parser that panics on one file makes that file's error, [`ApplyError::Panicked`], and the
//! thread goes on.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::iter;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use aeri_core::{
    Change, ChangeSet, Codec, Conversion, FileChange, FileStamp, JobKind, StayReason, StayingFile,
    Stopper, StreamSpec, TagChange, caught,
};
use rustix::fs::{Access, access};
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot};

use crate::apply::conversion::Folders;
pub(crate) use crate::apply::conversion::{ConversionJob, serve_conversions};
use crate::apply::convert::Made;
use crate::apply::relocate::{Original, Performed, Plan, Transfer};
use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::{self, Notify};
use crate::read;
use crate::running::Running;
use crate::scan::{self, Rewrite};
use crate::tracks;
use crate::trash::Trash;
use crate::write::{Normalization, TagsError, WritableTags, WriteError, check, stage};

#[cfg(test)]
mod tests;

mod conversion;
mod convert;
mod copy;
pub(crate) mod relocate;

pub use relocate::is_finders;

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
    /// Other hard links to a file whose tags change: they keep the old tags after a write.
    pub other_links: u64,
    /// What a write would change beside the tags, which is nothing for a move, or why the file
    /// cannot be written.
    pub result: Result<Box<[Normalization]>, ApplyError>,
}

/// How far a write got. A folder the change set lists as emptied is removed once its files have
/// gone and it holds nothing else.
///
/// A conversion, or a copy it takes unchanged, that fails does not stop the write: it changes
/// nothing, and no other file depends on it.
///
/// Files are written in the change set's order, except that a move whose destination another move
/// of the set leaves comes after it. Those written come first, then the one that failed, then
/// those not attempted.
#[derive(Debug)]
#[non_exhaustive]
pub struct ApplyReport {
    /// The files that were written.
    pub applied: Box<[Applied]>,
    /// The file the write stopped at, when one failed.
    pub failed: Option<Failed>,
    /// The files of a conversion that were neither converted nor copied, each without stopping
    /// the write.
    pub unconverted: Box<[Failed]>,
    /// The files after those, which are as they were. Empty unless the write stopped at a file
    /// that failed, or, with `failed` unset, because it was asked to stop.
    pub not_attempted: Box<[PathBuf]>,
    /// [`ApplyError::TrashNotStored`], when files went to the Trash and the library could not
    /// record it. Those files are among [`applied`](Self::applied).
    pub trash_not_stored: Option<ApplyError>,
}

/// A file that was written.
#[derive(Debug)]
#[non_exhaustive]
pub struct Applied {
    /// The file, as the change set names it.
    pub path: PathBuf,
    /// What the write changed beside the tags.
    pub normalizations: Box<[Normalization]>,
    /// How a converted copy's sample rate or channels differ from the original's. `None` for
    /// one that has the same, and for any other change.
    pub stream_change: Option<StreamChange>,
}

/// A converted copy whose sample rate or channels are not the original's, which differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamChange {
    /// The original's.
    pub from: StreamSpec,
    /// The copy's.
    pub to: StreamSpec,
}

/// The file a write stopped at.
#[derive(Debug)]
#[non_exhaustive]
pub struct Failed {
    /// The file, as the change set names it.
    pub path: PathBuf,
    /// Why it was not written. See [`write()`](crate::write()) for the one error after which
    /// the file may hold the new tags; after [`ApplyError::Panicked`] it never does. After
    /// [`ApplyError::NotStored`] the file has moved.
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

    /// A file to be copied or converted may not be read.
    #[error("{} cannot be read; let yourself read it to copy or convert it", .path.display())]
    UnreadableFile {
        /// The file.
        path: PathBuf,
    },

    /// A file to be copied is locked, and so would its copy be, which could then not be given
    /// its name. macOS only.
    #[error("{} is locked; unlock it to copy it", .path.display())]
    LockedFile {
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

    /// The disk would refuse to give the folder another name.
    #[error(
        "the folder {} cannot be renamed; make it writable, or unlock it",
        .path.display()
    )]
    UnrenamableFolder {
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

    /// Something is at the destination, and nothing is ever replaced.
    #[error("there is already a file at {}; move it away, or choose another path", .path.display())]
    Exists {
        /// The destination.
        path: PathBuf,
    },

    /// Each of these moves waits for another to leave its place.
    #[error(
        "{} cannot move to {}: the files in the way move in a circle; move one of them elsewhere first",
        .path.display(), .to.display()
    )]
    Cycle {
        /// The file.
        path: PathBuf,
        /// Its destination.
        to: PathBuf,
    },

    /// Two moves have one destination, compared without regard to case or Unicode form.
    #[error(
        "{} and {} would both be {}; give them different paths",
        .path.display(), .other.display(), .to.display()
    )]
    SameDestination {
        /// The file.
        path: PathBuf,
        /// The other one.
        other: PathBuf,
        /// The destination of this file.
        to: PathBuf,
    },

    /// The folder holds an audio file its change of name was not planned with, which would get
    /// another path.
    #[error(
        "{} holds {}, which is not part of this change; plan it again",
        .folder.display(), .file.display()
    )]
    FolderHasMore {
        /// The folder.
        folder: PathBuf,
        /// The file.
        file: PathBuf,
    },

    /// The destination is where the file is, under another spelling of its folders.
    #[error(
        "{} is already at {}; a move cannot change the name of a folder that stays",
        .path.display(), .to.display()
    )]
    SamePlace {
        /// The file.
        path: PathBuf,
        /// The destination.
        to: PathBuf,
    },

    /// The destination is not a full path to a file.
    #[error("{} cannot go to {}; give a full path that ends in a file name", .path.display(), .to.display())]
    NotAPlace {
        /// The file.
        path: PathBuf,
        /// The destination.
        to: PathBuf,
    },

    /// Something that is not a folder is where one of the destination's folders would be.
    #[error("{} is not a folder; choose another path", .path.display())]
    NotAFolder {
        /// What is there.
        path: PathBuf,
    },

    /// A symlink is neither moved nor copied.
    #[error("{} is a link to {}; choose that file instead", .path.display(), .target.display())]
    Symlink {
        /// The link.
        path: PathBuf,
        /// The file it leads to.
        target: PathBuf,
    },

    /// The system refused to move the file, which is where it was.
    #[error("cannot move {} to {}", .path.display(), .to.display())]
    Move {
        /// The file.
        path: PathBuf,
        /// The destination.
        to: PathBuf,
        /// What the system reported.
        source: io::Error,
    },

    /// The system refused to copy the file.
    #[error("cannot copy {} to {}", .path.display(), .to.display())]
    Copy {
        /// The file.
        path: PathBuf,
        /// The destination.
        to: PathBuf,
        /// What the system reported.
        source: io::Error,
    },

    /// The program that converts is neither on the `PATH` nor where aeri also looks.
    #[error(
        "cannot find the program {program:?}; install it, or give its full path or another \
         command in the `[convert]` section of config.toml"
    )]
    NoProgram {
        /// The program, as the profile names it.
        program: Box<str>,
    },

    /// The program could not be run.
    #[error("cannot run {program:?} on {}", .path.display())]
    Run {
        /// The original.
        path: PathBuf,
        /// The program.
        program: Box<str>,
        /// What the system reported.
        source: io::Error,
    },

    /// The program failed. There is no copy.
    #[error(
        "{program:?} failed on {} ({status}){}{said}",
        .path.display(),
        if .said.is_empty() { "" } else { ": " }
    )]
    Program {
        /// The original.
        path: PathBuf,
        /// The program.
        program: Box<str>,
        /// How it ended.
        status: ExitStatus,
        /// The last of what it printed.
        said: Box<str>,
    },

    /// The program ended well, and what it made is not the copy. There is no copy.
    #[error("the copy {program:?} made of {} {fault}", .path.display())]
    Unusable {
        /// The original.
        path: PathBuf,
        /// The program.
        program: Box<str>,
        /// What is wrong with it.
        fault: CopyFault,
    },

    /// The system refused the thread that would make a copy.
    #[error("cannot start a thread to make the copy")]
    NoThread {
        /// What the system reported.
        source: io::Error,
    },

    /// The copy the program made cannot be given the tags. There is no copy.
    #[error("cannot tag the converted copy of {}", .path.display())]
    Tagging {
        /// The original.
        path: PathBuf,
        /// Why.
        source: Box<WriteError>,
    },

    /// The system refused to put the converted copy in its place.
    #[error("cannot convert {} to {}", .path.display(), .to.display())]
    Convert {
        /// The original.
        path: PathBuf,
        /// The destination.
        to: PathBuf,
        /// What the system reported.
        source: io::Error,
    },

    /// The file moved, and the library could not record it.
    #[error(
        "{} is now at {}, but the library did not record it; scan the folder, or run \
         `aeri reconnect` with these two paths",
        .path.display(), .to.display()
    )]
    NotStored {
        /// Where the file was.
        path: PathBuf,
        /// Where it is.
        to: PathBuf,
        /// Why it was not recorded.
        source: Box<LibraryError>,
    },

    /// The folder has its new name, and the library could not record it.
    #[error(
        "{} is now {}, but the library did not record it; scan the library folder",
        .path.display(), .to.display()
    )]
    FolderNotStored {
        /// What the folder was.
        path: PathBuf,
        /// What it is.
        to: PathBuf,
        /// Why it was not recorded.
        source: Box<LibraryError>,
    },

    /// Files went to the Trash, and the library could not record it. A scan finds that out only
    /// for those in library folders.
    #[error(
        "the library did not record what went to the Trash; scan the library folders, and for \
         a file outside them, put it back and move it to the Trash again"
    )]
    TrashNotStored {
        /// Why it was not recorded.
        source: Box<LibraryError>,
    },

    /// The file or folder could not be moved to the Trash, as on a disk with none. It is where
    /// it was.
    #[error(
        "cannot move {} to the Trash; if its disk has no Trash, remove it yourself",
        .path.display()
    )]
    Trash {
        /// The file or folder.
        path: PathBuf,
        /// Why not.
        source: io::Error,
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

/// What is wrong with a file a program made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CopyFault {
    /// There is no file at the path the program was given.
    #[error("is not there; the command has to write to `{{out}}`")]
    Missing,

    /// aeri cannot read it.
    #[error("cannot be read: {0}")]
    Unreadable(Box<str>),

    /// It is not in the profile's format.
    #[error("is {} and not {}; change the command or the profile's extension", .found.name(), .wanted.name())]
    Format {
        /// The format it is in.
        found: Codec,
        /// The profile's.
        wanted: Codec,
    },

    /// It is not as long as the original.
    #[error(
        "is {:.1} seconds long and the original {:.1}; it was cut short, or something was added",
        .found.as_secs_f64(), .wanted.as_secs_f64()
    )]
    Length {
        /// Its length; zero when it states none.
        found: Duration,
        /// The original's.
        wanted: Duration,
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
    fn run(self, writer: &mpsc::UnboundedSender<library::Job>, notify: &Notify, trash: &Trash) {
        match self {
            Self::Check {
                changes,
                reply,
                stopper,
            } => check_all(&changes, reply, &stopper, notify, trash),
            Self::Apply {
                changes,
                reply,
                stopper,
            } => apply_all(&changes, reply, &stopper, (writer, trash), notify),
        }
    }
}

/// The apply thread: one job at a time, until the library drops its sender.
pub(crate) fn serve(
    jobs: Receiver<Job>,
    writer: &mpsc::UnboundedSender<library::Job>,
    notify: &Notify,
    trash: &Trash,
) {
    for job in jobs {
        job.run(writer, notify, trash);
    }
}

/// Whether the permissions of `folder` let what is in it be removed. Looks at the disk and
/// changes nothing.
#[must_use]
pub fn can_remove_from(folder: &Path) -> bool {
    relocate::writable_folder(folder).is_ok()
}

/// Whether moving the file at `from` to `to` has the system itself make a `._` file beside `to`,
/// to hold attributes the disk there cannot. Looks at the disk and changes nothing.
#[must_use]
pub fn makes_companion(from: &Path, to: &Path) -> bool {
    relocate::makes_companion(from, to)
}

/// The files of `changes` that only go along with a move, such as covers, and cannot.
///
/// What is in the place of one does not move away, or another file has the same destination, or it
/// is a link or read-only, or a folder it is in or would go into is. Looks at the disk and changes
/// nothing.
#[must_use]
pub fn staying(changes: &ChangeSet) -> Vec<StayingFile> {
    let plan = Plan::of(changes);
    // In the plan's order, so that a file waiting for one that stays is seen to stay too.
    let mut held = HashSet::new();
    let mut staying = Vec::new();
    for &index in &plan.order {
        let Some(file) = changes.files().get(index).filter(|file| file.is_along()) else {
            continue;
        };
        let Change::Move { to } = file.change() else {
            continue;
        };
        let freed = plan
            .holder(index)
            .is_some_and(|holder| !held.contains(&holder));
        let refused = relocate::prepare(file.path(), file.stamp(), to, Transfer::Move { freed })
            .err()
            .or_else(|| plan.refusal(index));
        let reason = match refused {
            Some(
                ApplyError::Exists { .. }
                | ApplyError::NotAFolder { .. }
                | ApplyError::Cycle { .. },
            ) => StayReason::Taken(to.clone()),
            Some(ApplyError::SameDestination { .. }) => StayReason::SharedDestination(to.clone()),
            Some(ApplyError::Symlink { .. }) => StayReason::Symlink,
            Some(ApplyError::ReadOnlyFile { .. }) => StayReason::ReadOnly,
            Some(ApplyError::ReadOnlyFolder { path }) => StayReason::ReadOnlyFolder(path),
            // A folder it would go into may be one that cannot even be looked into.
            Some(ApplyError::Write(WriteError::Io { path, source }))
                if source.kind() == io::ErrorKind::PermissionDenied =>
            {
                match shut_folder(&path) {
                    Some(folder) => StayReason::ReadOnlyFolder(folder.to_owned()),
                    None => continue,
                }
            }
            // Anything else is the check's to say.
            _ => continue,
        };
        held.insert(index);
        staying.push(StayingFile {
            path: file.path().to_owned(),
            reason,
        });
    }
    staying.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    staying
}

/// The folder whose permissions keep `path` from being looked at: the nearest one above it that
/// can be, when nothing can be removed from it either.
fn shut_folder(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .find(|folder| fs_err::metadata(folder).is_ok())
        .filter(|folder| !can_remove_from(folder))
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
    trash: &Trash,
) {
    let kind = |changes| JobKind::Check { changes };
    let mut running = running(notify, changes, kind, stopper);
    let plan = Plan::of(changes);
    let mut seen = Seen::new();
    let mut checked = Vec::new();
    let mut files = changes.files().iter();
    while !(reply.is_closed() || stopper.stop_requested())
        && let Some(file) = files.next()
    {
        let index = checked.len();
        let result = as_this_files_error(file.path(), || match file.change() {
            Change::Tags(change) => {
                let tags = prepare(file, change, &mut seen)?;
                Ok(check(file.path(), file.stamp(), &tags)?)
            }
            Change::Move { to } => {
                // Nothing is renamed yet: the destination is looked at under the old names.
                let to = plan.before_renames(to);
                let way = (file.path(), to.as_path());
                prepare_transfer(&plan, index, file, way, &mut seen)?;
                Ok(Box::default())
            }
            Change::Copy { to } | Change::CopyUnchanged { to } => {
                let way = (file.path(), to.as_path());
                prepare_transfer(&plan, index, file, way, &mut seen)?;
                Ok(Box::default())
            }
            Change::Convert { to, conversion } => {
                let way = (file.path(), to.as_path());
                prepare_transfer(&plan, index, file, way, &mut seen)?;
                convert::check(conversion).map(|ready| ready.normalizations())
            }
            Change::FolderName { to, tracks } => {
                let to = in_folder(to, |parent| plan.before_renames(parent));
                prepare_folder(&plan, file.path(), &to, tracks)?;
                Ok(Box::default())
            }
            Change::Trash => {
                prepare_trash(trash, file, file.path(), &mut seen)?;
                Ok(Box::default())
            }
            Change::TrashFolder { files } => {
                prepare_trash_folder(trash, file.path(), files, &mut seen)?;
                Ok(Box::default())
            }
        });
        checked.push(Checked {
            path: file.path().to_owned(),
            other_links: match file.change() {
                Change::Tags(_) => other_links(file.path()),
                Change::Move { .. }
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::FolderName { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => 0,
            },
            result,
        });
        running.advance(1);
    }
    refuse_blocked(changes, &plan, &mut checked);
    let report = CheckReport {
        files: checked.into(),
        not_attempted: files.map(|file| file.path().to_owned()).collect(),
    };
    if reply.send(report).is_err() {
        tracing::debug!("nobody was waiting for the check");
    }
}

/// Refuses each move that waits for one that cannot be made. A file a stopped check did not
/// reach blocks nothing: nothing says it cannot move.
fn refuse_blocked(changes: &ChangeSet, plan: &Plan<'_>, checked: &mut [Checked]) {
    // A holder comes before whatever waits for it, so one pass follows a chain to its end.
    for &index in &plan.order {
        let stays = plan
            .holder(index)
            .and_then(|holder| checked.get(holder))
            .is_some_and(|holder| holder.result.is_err());
        let to = changes.files().get(index).map(FileChange::change);
        if stays
            && let Some(Change::Move { to }) = to
            && let Some(file) = checked.get_mut(index)
            && file.result.is_ok()
        {
            file.result = Err(ApplyError::Exists { path: to.clone() });
        }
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

/// Writes or moves each file until one fails, it is asked to stop or nobody awaits the report
/// any more.
fn apply_all(
    changes: &Arc<ChangeSet>,
    reply: oneshot::Sender<ApplyReport>,
    stopper: &Stopper,
    (writer, trash): (&mpsc::UnboundedSender<library::Job>, &Trash),
    notify: &Notify,
) {
    let kind = |changes| JobKind::Write { changes };
    let mut running = running(notify, changes, kind, stopper);
    let plan = Plan::of(changes);
    let mut seen = Seen::new();
    let mut interner = Interner::default();
    let mut rewrites = Vec::new();
    // Whether a move is stored that no snapshot has yet.
    let mut unpublished = false;
    let mut applied = Vec::new();
    let mut failed = None;
    let mut unconverted = Vec::new();
    let mut trashed = Vec::new();
    // The file whose conversion was stopped, which was not attempted after all.
    let mut interrupted = None;
    let mut files = plan
        .order
        .iter()
        .filter_map(|&index| Some((index, changes.files().get(index)?)));
    while !(reply.is_closed() || stopper.stop_requested())
        && let Some((index, file)) = files.next()
    {
        let path = file.path().to_owned();
        let mut stream_change = None;
        let written = match file.change() {
            Change::Tags(change) => {
                write_tags(file, change, &mut seen, (&mut interner, &mut rewrites))
            }
            Change::Move { to } => move_file(
                (&plan, index, file),
                to,
                &mut seen,
                (&mut interner, &mut rewrites),
                (&mut unpublished, writer),
            ),
            Change::Copy { to } | Change::CopyUnchanged { to } => {
                let way = (path.as_path(), to.as_path());
                prepare_transfer(&plan, index, file, way, &mut seen)
                    .and_then(|()| relocate::duplicate(&path, to))
                    .map(|()| Box::default())
            }
            Change::Convert { to, conversion } => {
                let stop = || reply.is_closed() || stopper.stop_requested();
                let how = (&mut seen, &stop as &dyn Fn() -> bool);
                let made = convert_file(&plan, index, file, (to, conversion), how);
                let Some(made) = made.transpose() else {
                    interrupted = Some(path);
                    break;
                };
                made.map(|(normalizations, change)| {
                    stream_change = change;
                    normalizations
                })
            }
            Change::FolderName { to, tracks } => {
                change_folder(&plan, &path, (to, tracks), &mut unpublished, writer)
            }
            Change::Trash => trash_file(trash, &plan, file, &mut seen, &mut trashed),
            Change::TrashFolder { files } => {
                trash_folder(trash, &path, files, &mut seen, &mut trashed)
            }
        };
        match written {
            Ok(normalizations) => {
                applied.push(Applied {
                    path,
                    normalizations,
                    stream_change,
                });
                running.advance(1);
            }
            // A conversion reads its original and no more, so the others can still be made.
            Err(error) if file.change().is_of_a_conversion() => {
                unconverted.push(Failed { path, error });
                running.advance(1);
            }
            Err(error) => {
                failed = Some(Failed { path, error });
                break;
            }
        }
    }
    relocate::remove_emptied(&plan, changes.folders(), &applied);
    // Even when nobody awaits the report: the files are written all the same.
    let trash_not_stored = store_written(unpublished, rewrites, trashed, writer);
    let not_attempted = interrupted
        .into_iter()
        .chain(files.map(|(_, file)| file.path().to_owned()))
        .collect();
    answer(
        reply,
        ApplyReport {
            applied: applied.into(),
            failed,
            unconverted: unconverted.into(),
            not_attempted,
            trash_not_stored,
        },
    );
}

/// Has the writer store and publish what a write did that it has not been told of, and the
/// moves it has only stored.
fn store_written(
    unpublished: bool,
    rewrites: Vec<Rewrite>,
    trashed: Vec<PathBuf>,
    writer: &mpsc::UnboundedSender<library::Job>,
) -> Option<ApplyError> {
    if unpublished {
        publish_moves(writer);
    }
    publish(rewrites, writer);
    // After the written files, so that a copy is matched by the tags it has now.
    store_trashed(trashed, writer).err()
}

/// Sends the report of a write to whoever awaits it.
fn answer(reply: oneshot::Sender<ApplyReport>, report: ApplyReport) {
    if let Err(report) = reply.send(report) {
        tracing::warn!(
            written = report.applied.len(),
            "a write of a change set was abandoned"
        );
    }
}

/// Gives the file its new tags, and reads it back for the library.
fn write_tags<'a>(
    file: &'a FileChange,
    change: &TagChange,
    seen: &mut Seen<'a>,
    (interner, rewrites): (&mut Interner, &mut Vec<Rewrite>),
) -> Result<Box<[Normalization]>, ApplyError> {
    // Only the staging is caught: it has all the parsing, and a panic in it cannot have replaced
    // the file.
    let staged = as_this_files_error(file.path(), || {
        let tags = prepare(file, change, seen)?;
        Ok(stage(file.path(), file.stamp(), &tags)?)
    })?;
    let written = staged.commit()?;
    read_back(file.path(), written.stamp, interner, rewrites);
    Ok(written.normalizations)
}

/// Moves the file at `index` to `to`, and has the library record it.
fn move_file<'a>(
    (plan, index, file): (&Plan<'_>, usize, &'a FileChange),
    to: &Path,
    seen: &mut Seen<'a>,
    read: (&mut Interner, &mut Vec<Rewrite>),
    (unpublished, writer): (&mut bool, &mpsc::UnboundedSender<library::Job>),
) -> Result<Box<[Normalization]>, ApplyError> {
    // The owner takes a track's tags from the snapshot by its path, which must not still have
    // the one that has just left.
    if *unpublished && plan.holder(index).is_some() {
        publish_moves(writer);
        *unpublished = false;
    }
    let from = plan.after_renames(file.path());
    prepare_transfer(plan, index, file, (&from, to), seen)?;
    let performed = relocate::perform(&from, to)?;
    *unpublished |= store_performed(&from, file.stamp(), performed, read, writer)?;
    Ok(Box::default())
}

/// Gives the folder the change set names `path` the name `to` ends in, and has the library
/// record and publish it.
fn change_folder(
    plan: &Plan<'_>,
    path: &Path,
    (to, tracks): (&Path, &[PathBuf]),
    unpublished: &mut bool,
    writer: &mpsc::UnboundedSender<library::Job>,
) -> Result<Box<[Normalization]>, ApplyError> {
    let current = in_folder(path, |parent| plan.after_renames(parent));
    prepare_folder(plan, &current, to, tracks)?;
    let (was, now) = relocate::rename_folder(&current, to)?;
    *unpublished |= store_folder(was, now, writer)?;
    // A file may next move from a path only this change made.
    if *unpublished {
        publish_moves(writer);
        *unpublished = false;
    }
    Ok(Box::default())
}

/// What a converted copy changes beside its format.
type Encoded = (Box<[Normalization]>, Option<StreamChange>);

/// Makes the converted copy of the file at `index` at `to`, and gives what it changes beside the
/// format. `None` when `stop` said to end the program, and there is no copy.
fn convert_file<'a>(
    plan: &Plan<'_>,
    index: usize,
    file: &'a FileChange,
    (to, conversion): (&Path, &Conversion),
    (seen, stop): (&mut Seen<'a>, &dyn Fn() -> bool),
) -> Result<Option<Encoded>, ApplyError> {
    let ready = as_this_files_error(file.path(), || {
        prepare_transfer(plan, index, file, (file.path(), to), seen)?;
        convert::check(conversion)
    })?;
    let mut folders = Folders::default();
    let target = folders.make(file.path(), to)?;
    let made = as_this_files_error(file.path(), || {
        if stop() {
            return Ok(Made::Stopped);
        }
        let started = ready.start(file.path(), &target)?;
        ready.finish(file, &target, started, stop)
    })?;
    Ok(match made {
        Made::Copy(stream_change) => Some((ready.normalizations(), stream_change)),
        Made::Stopped => None,
    })
}

/// [`store_move`], for the file `performed` says has moved from `from`, where its stamp was
/// `planned`. A disk that keeps time less finely gives the file another one, so a track there is
/// read again.
fn store_performed(
    from: &Path,
    planned: FileStamp,
    performed: Performed,
    (interner, rewrites): (&mut Interner, &mut Vec<Rewrite>),
    writer: &mpsc::UnboundedSender<library::Job>,
) -> Result<bool, ApplyError> {
    let now = performed.path;
    let moved = store_move(from, now.clone(), writer)?;
    if moved
        && let Some(stamp) = performed.stamp
        && stamp != planned
    {
        read_back(&now, stamp, interner, rewrites);
    }
    Ok(moved)
}

/// Sends the writer a job and waits for its answer; `None` when it has stopped.
fn ask<T>(
    writer: &mpsc::UnboundedSender<library::Job>,
    job: impl FnOnce(oneshot::Sender<T>) -> library::Job,
) -> Option<T> {
    let (done, answer) = oneshot::channel();
    writer.send(job(done)).ok()?;
    answer.blocking_recv().ok()
}

/// Has the writer move the track of the file that went from `from` to `to`, and waits for it.
/// Returns whether it moved one, which no snapshot has yet.
fn store_move(
    from: &Path,
    to: PathBuf,
    writer: &mpsc::UnboundedSender<library::Job>,
) -> Result<bool, ApplyError> {
    let answer = ask(writer, |done| {
        library::Job::Request(library::Request::Moved {
            from: from.to_owned(),
            to: to.clone(),
            done,
        })
    });
    answer
        .unwrap_or(Err(LibraryError::Stopped))
        .map_err(|source| ApplyError::NotStored {
            path: from.to_owned(),
            to,
            source: Box::new(source),
        })
}

/// As [`store_move`], for every track of the folder that was at `from` and is now at `to`.
fn store_folder(
    from: PathBuf,
    to: PathBuf,
    writer: &mpsc::UnboundedSender<library::Job>,
) -> Result<bool, ApplyError> {
    let answer = ask(writer, |done| {
        library::Job::Request(library::Request::FolderMoved {
            from: from.clone(),
            to: to.clone(),
            done,
        })
    });
    answer
        .unwrap_or(Err(LibraryError::Stopped))
        .map_err(|source| ApplyError::FolderNotStored {
            path: from,
            to,
            source: Box::new(source),
        })
}

/// Has the writer publish the moves it has stored, and waits until it has.
fn publish_moves(writer: &mpsc::UnboundedSender<library::Job>) {
    if ask(writer, |done| library::Request::Publish { done }.into()).is_none() {
        tracing::debug!("the library writer stopped before it published the moved files");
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
    if ask(writer, |done| {
        library::Request::Rewritten { rewrites, done }.into()
    })
    .is_none()
    {
        tracing::debug!("the library writer stopped before it stored the written files");
    }
}

/// Moves the file to the Trash, and adds it to `trashed`.
fn trash_file<'a>(
    trash: &Trash,
    plan: &Plan<'_>,
    file: &'a FileChange,
    seen: &mut Seen<'a>,
    trashed: &mut Vec<PathBuf>,
) -> Result<Box<[Normalization]>, ApplyError> {
    let from = plan.after_renames(file.path());
    prepare_trash(trash, file, &from, seen)?;
    put_in_trash(trash, file.path(), &from)?;
    trashed.push(from);
    Ok(Box::default())
}

/// As [`trash_file`], for the folder at `path` with the `files` in it, which all go at once.
fn trash_folder<'a>(
    trash: &Trash,
    path: &Path,
    files: &'a BTreeMap<PathBuf, FileStamp>,
    seen: &mut Seen<'a>,
    trashed: &mut Vec<PathBuf>,
) -> Result<Box<[Normalization]>, ApplyError> {
    prepare_trash_folder(trash, path, files, seen)?;
    put_in_trash(trash, path, path)?;
    trashed.extend(files.keys().cloned());
    Ok(Box::default())
}

/// Moves what is at `from`, which the change set names `path`, to the Trash.
fn put_in_trash(trash: &Trash, path: &Path, from: &Path) -> Result<(), ApplyError> {
    trash.put(from).map_err(|source| ApplyError::Trash {
        path: path.to_owned(),
        source,
    })
}

/// Has the writer mark the tracks of the trashed files missing, or give them to a kept copy,
/// all at once, and waits until that is in the snapshot.
fn store_trashed(
    paths: Vec<PathBuf>,
    writer: &mpsc::UnboundedSender<library::Job>,
) -> Result<(), ApplyError> {
    if paths.is_empty() {
        return Ok(());
    }
    ask(writer, |done| {
        library::Request::Trashed { paths, done }.into()
    })
    .unwrap_or(Err(LibraryError::Stopped))
    .map_err(|source| ApplyError::TrashNotStored {
        source: Box::new(source),
    })
}

/// What is looked at before the folder at `path` goes to the Trash whole, in the same order for
/// a check and a write. `files` are those it was planned with: each must be as it was, and there
/// must be no other.
fn prepare_trash_folder<'a>(
    trash: &Trash,
    path: &Path,
    files: &'a BTreeMap<PathBuf, FileStamp>,
    seen: &mut Seen<'a>,
) -> Result<(), ApplyError> {
    let io = |source| {
        ApplyError::from(WriteError::Io {
            path: path.to_owned(),
            source,
        })
    };
    let folder = fs_err::symlink_metadata(path).map_err(io)?;
    if folder.is_symlink() {
        return Err(ApplyError::Symlink {
            path: path.to_owned(),
            target: tracks::resolved(path),
        });
    }
    if !folder.is_dir() {
        return Err(ApplyError::NotAFolder {
            path: path.to_owned(),
        });
    }
    if let Some(parent) = fs_err::canonicalize(path).map_err(io)?.parent() {
        relocate::writable_folder(parent)?;
    }
    trash.check(path).map_err(|source| ApplyError::Trash {
        path: path.to_owned(),
        source,
    })?;
    for (within, &stamp) in files {
        let (_, resolved) = relocate::as_planned(within, stamp, Original::Leaves)?;
        first_time(&resolved, within, seen)?;
        seen.insert(resolved, within);
    }
    if let Some(file) = relocate::unplanned_file(path, files).map_err(io)? {
        return Err(ApplyError::FolderHasMore {
            folder: path.to_owned(),
            file,
        });
    }
    Ok(())
}

/// What is looked at before the file that is now at `path` goes to the Trash, in the same order
/// for a check and a write.
fn prepare_trash<'a>(
    trash: &Trash,
    file: &'a FileChange,
    path: &Path,
    seen: &mut Seen<'a>,
) -> Result<(), ApplyError> {
    let (_, resolved) = relocate::as_planned(path, file.stamp(), Original::Leaves)?;
    trash.check(path).map_err(|source| ApplyError::Trash {
        path: file.path().to_owned(),
        source,
    })?;
    first_time(&resolved, file.path(), seen)?;
    seen.insert(resolved, file.path());
    Ok(())
}

/// Each file of the job so far, resolved, under the path its change names it by.
type Seen<'a> = HashMap<PathBuf, &'a Path>;

/// What is looked at before a file's contents, in the same order for a check and a write.
fn prepare<'a>(
    file: &'a FileChange,
    change: &TagChange,
    seen: &mut Seen<'a>,
) -> Result<WritableTags, ApplyError> {
    let path = file.path();
    let tags = WritableTags::try_from(change.after())?;
    let resolved = fs_err::canonicalize(path).map_err(|source| WriteError::Io {
        path: path.to_owned(),
        source,
    })?;
    first_time(&resolved, path, seen)?;
    // A file replaced by a copy needs no permission of its own, but one that is read-only says
    // that it is not to be changed.
    permitted(&resolved, Access::WRITE_OK, || ApplyError::ReadOnlyFile {
        path: path.to_owned(),
    })?;
    if let Some(folder) = resolved.parent() {
        permitted(folder, Access::WRITE_OK.union(Access::EXEC_OK), || {
            ApplyError::ReadOnlyFolder {
                path: folder.to_owned(),
            }
        })?;
    }
    seen.insert(resolved, path);
    Ok(tags)
}

/// The entry `path` ends in, inside its parent as `named` has it.
fn in_folder(path: &Path, named: impl FnOnce(&Path) -> PathBuf) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => named(parent).join(name),
        _ => path.to_owned(),
    }
}

/// What is looked at before the folder at `path` takes the name `to` ends in. `tracks` are the
/// audio files the change was planned with.
fn prepare_folder(
    plan: &Plan<'_>,
    path: &Path,
    to: &Path,
    tracks: &[PathBuf],
) -> Result<(), ApplyError> {
    let tracks: HashSet<&Path> = tracks.iter().map(PathBuf::as_path).collect();
    relocate::prepare_folder(path, to, |file| {
        tracks.contains(plan.before_renames(file).as_path())
    })
}

/// [`prepare`], for the move or copy of the file at `index`, from where it is now to `to`.
fn prepare_transfer<'a>(
    plan: &Plan<'_>,
    index: usize,
    file: &'a FileChange,
    (path, to): (&Path, &Path),
    seen: &mut Seen<'a>,
) -> Result<(), ApplyError> {
    if let Some(refusal) = plan.refusal(index) {
        return Err(refusal);
    }
    // A link is refused as one, not as the same file as what it points to.
    let resolved = fs_err::canonicalize(path)
        .ok()
        .filter(|_| !path.is_symlink());
    if let Some(resolved) = &resolved {
        first_time(resolved, file.path(), seen)?;
    }
    // A destination that a write has already freed reads as free; only a check finds it held.
    let transfer = match file.change() {
        Change::Copy { .. } | Change::CopyUnchanged { .. } => Transfer::Copy,
        Change::Convert { .. } => Transfer::Conversion,
        Change::Move { .. }
        | Change::Tags(_)
        | Change::FolderName { .. }
        | Change::Trash
        | Change::TrashFolder { .. } => Transfer::Move {
            freed: plan.holder(index).is_some(),
        },
    };
    relocate::prepare(path, file.stamp(), to, transfer)?;
    if let Some(resolved) = resolved {
        seen.insert(resolved, file.path());
    }
    Ok(())
}

/// Refuses a file that an earlier change of the job has under another path.
fn first_time(resolved: &Path, path: &Path, seen: &Seen<'_>) -> Result<(), ApplyError> {
    match seen.get(resolved) {
        Some(&first) => Err(ApplyError::SameFile {
            path: path.to_owned(),
            first: first.to_owned(),
        }),
        None => Ok(()),
    }
}

/// Asks the system whether `path` may be used as `wanted`, without opening it.
fn permitted(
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
