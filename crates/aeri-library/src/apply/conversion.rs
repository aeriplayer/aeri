//! A conversion: the copies of one change set, several at a time, on a thread of its own.
//!
//! The thread, `aeri-library-convert`, takes one conversion at a time. It looks at each file in
//! the change set's order, and gives the copy to a thread of its own, at most half the
//! processor's cores at once. It alone makes the folders, so that no copy removes one that
//! another is about to write into.

use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use aeri_core::{Change, ChangeSet, FileChange, JobKind, Stopper};
use tokio::sync::oneshot;

use crate::apply::convert::{self, Made, Started};
use crate::apply::relocate::{self, Plan};
use crate::apply::{
    Applied, ApplyError, ApplyReport, Failed, Seen, as_this_files_error, prepare_transfer, running,
};
use crate::library::Notify;
use crate::write::Normalization;

/// One conversion for the conversion thread, and where its report goes.
#[derive(Debug)]
pub(crate) struct ConversionJob {
    changes: Arc<ChangeSet>,
    reply: oneshot::Sender<ApplyReport>,
    stopper: Stopper,
}

impl ConversionJob {
    /// The job of doing `changes`, which is a conversion: a set of nothing but conversions and
    /// the copies taken unchanged, which leaves the user's files and the library as they are.
    /// `reply` is handed back when it is not.
    pub(crate) fn new(
        changes: &Arc<ChangeSet>,
        reply: oneshot::Sender<ApplyReport>,
        stopper: Stopper,
    ) -> Result<Self, oneshot::Sender<ApplyReport>> {
        if !changes.is_conversion() {
            return Err(reply);
        }
        Ok(Self {
            changes: Arc::clone(changes),
            reply,
            stopper,
        })
    }
}

/// The conversion thread: one job at a time, until the library drops its sender.
pub(crate) fn serve_conversions(jobs: Receiver<ConversionJob>, notify: &Notify) {
    for job in jobs {
        convert_all(job, notify);
    }
}

/// Where a copy goes, once its folders are there.
#[derive(Debug)]
pub(super) struct Target<'a> {
    /// The path the copy is to have.
    pub(super) to: &'a Path,
    /// The folders this write made that it is in, whose names are flushed with it.
    pub(super) made: Vec<PathBuf>,
}

/// The folders made for copies. Those nothing went into are removed when it is dropped.
#[derive(Debug, Default)]
pub(super) struct Folders(Vec<PathBuf>);

impl Folders {
    /// Makes the folders the copy of `path` at `to` needs.
    pub(super) fn make<'a>(&mut self, path: &Path, to: &'a Path) -> Result<Target<'a>, ApplyError> {
        if let Some(folder) = to.parent() {
            relocate::make_folders(folder, &mut self.0).map_err(|source: io::Error| {
                ApplyError::Convert {
                    path: path.to_owned(),
                    to: to.to_owned(),
                    source,
                }
            })?;
        }
        let holding = self.0.iter().filter(|folder| to.starts_with(folder));
        Ok(Target {
            to,
            made: holding.cloned().collect(),
        })
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        // Each was made after the one it is in.
        for folder in self.0.iter().rev() {
            // One with a copy in it stays, as it should.
            if let Err(error) = fs_err::remove_dir(folder) {
                tracing::debug!(%error, "a folder made for a copy stays");
            }
        }
    }
}

/// What became of one file: its copy and what that changes beside the format, `None` when its
/// program was stopped, or why there is no copy.
type Outcome = Result<Option<Applied>, ApplyError>;

/// A file that has been looked at, and what it takes to make its copy.
struct Copying<'a> {
    file: &'a FileChange,
    /// Its program, already running. `None` for a copy taken unchanged.
    conversion: Option<(convert::Ready<'a>, Started)>,
    target: Target<'a>,
}

impl<'a> Copying<'a> {
    /// Looks at the file at `index`, as the check does, makes the folders its copy needs and
    /// starts the program that converts it. `None` for a change [`ConversionJob::new`] lets no conversion have.
    fn prepare(
        plan: &Plan<'_>,
        index: usize,
        file: &'a FileChange,
        seen: &mut Seen<'a>,
        folders: &mut Folders,
    ) -> Result<Option<Self>, ApplyError> {
        as_this_files_error(file.path(), || {
            let (to, conversion) = match file.change() {
                Change::Convert { to, conversion } => (to, Some(conversion)),
                Change::CopyUnchanged { to } => (to, None),
                Change::Tags(_)
                | Change::Move { .. }
                | Change::Copy { .. }
                | Change::FolderName { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => return Ok(None),
            };
            prepare_transfer(plan, index, file, (file.path(), to), seen)?;
            let ready = conversion.map(|it| convert::check(it)).transpose()?;
            let target = folders.make(file.path(), to)?;
            let conversion = match ready {
                Some(ready) => {
                    let started = ready.start(file.path(), &target)?;
                    Some((ready, started))
                }
                None => None,
            };
            Ok(Some(Self {
                file,
                conversion,
                target,
            }))
        })
    }

    /// Makes the copy, unless `stop` says to end the program that does.
    fn make(self, stop: &dyn Fn() -> bool) -> Outcome {
        let Self {
            file,
            conversion,
            target,
        } = self;
        let path = file.path();
        as_this_files_error(path, || {
            let (normalizations, made) = if let Some((ready, started)) = conversion {
                let made = ready.finish(file, &target, started, stop)?;
                (ready.normalizations(), made)
            } else {
                relocate::duplicate_into(path, &target)?;
                (Box::<[Normalization]>::default(), Made::Copy(None))
            };
            Ok(match made {
                Made::Copy(stream_change) => Some(Applied {
                    path: path.to_owned(),
                    normalizations,
                    stream_change,
                }),
                Made::Stopped => None,
            })
        })
    }
}

/// Makes each copy until it is asked to stop or nobody awaits the report any more. One that
/// fails does not stop the others.
fn convert_all(job: ConversionJob, notify: &Notify) {
    let ConversionJob {
        changes,
        reply,
        stopper,
    } = job;
    let kind = |changes| JobKind::Write { changes };
    let mut running = running(notify, &changes, kind, &stopper);
    let stop = || reply.is_closed() || stopper.stop_requested();
    let files = changes.files();
    let mut outcomes: Vec<Option<Outcome>> = files.iter().map(|_| None).collect();
    make_copies(&changes, &stop, |index, outcome| {
        if !matches!(outcome, Ok(None)) {
            running.advance(1);
        }
        if let Some(slot) = outcomes.get_mut(index) {
            *slot = Some(outcome);
        }
    });
    if let Err(report) = reply.send(report(files, outcomes)) {
        tracing::warn!(written = report.applied.len(), "a conversion was abandoned");
    }
}

/// Makes the copies of `changes`, several at once, and gives `record` what became of each that
/// was started, as it ends.
fn make_copies(
    changes: &ChangeSet,
    stop: &(dyn Fn() -> bool + Sync),
    mut record: impl FnMut(usize, Outcome),
) {
    let limit = copies_at_once(thread::available_parallelism().map_or(1, NonZeroUsize::get));
    let plan = Plan::of(changes);
    let mut seen = Seen::new();
    // Dropped once every copy has ended.
    let mut folders = Folders::default();
    thread::scope(|scope| {
        let (done, finished) = mpsc::channel();
        let mut busy = 0;
        let mut next = changes.files().iter().enumerate();
        loop {
            // Looked at and started here, one after another, and finished on threads of their
            // own.
            while busy < limit
                && !stop()
                && let Some((index, file)) = next.next()
            {
                let copying = match Copying::prepare(&plan, index, file, &mut seen, &mut folders) {
                    Ok(Some(copying)) => copying,
                    Ok(None) => continue,
                    Err(error) => {
                        record(index, Err(error));
                        continue;
                    }
                };
                let done = done.clone();
                let spawned = thread::Builder::new()
                    .name("aeri-library-copy".into())
                    .spawn_scoped(scope, move || {
                        // The receiver is not dropped while a copy is counted as busy.
                        if done.send((index, copying.make(stop))).is_err() {
                            tracing::error!("nobody was waiting for a copy");
                        }
                    });
                match spawned {
                    Ok(_) => busy += 1,
                    Err(source) => record(index, Err(ApplyError::NoThread { source })),
                }
            }
            if busy == 0 {
                break;
            }
            let Ok((index, outcome)) = finished.recv() else {
                break;
            };
            busy -= 1;
            record(index, outcome);
        }
    });
}

/// The report of a conversion of `files`, in their order. A file without an outcome, or whose
/// program was stopped, was not attempted.
fn report(files: &[FileChange], outcomes: Vec<Option<Outcome>>) -> ApplyReport {
    let mut applied = Vec::new();
    let mut unconverted = Vec::new();
    let mut not_attempted = Vec::new();
    for (file, outcome) in files.iter().zip(outcomes) {
        let path = file.path().to_owned();
        match outcome {
            Some(Ok(Some(copy))) => applied.push(copy),
            Some(Err(error)) => unconverted.push(Failed { path, error }),
            Some(Ok(None)) | None => not_attempted.push(path),
        }
    }
    ApplyReport {
        applied: applied.into(),
        failed: None,
        unconverted: unconverted.into(),
        not_attempted: not_attempted.into(),
        trash_not_stored: None,
    }
}

/// Half of `cores`, and at least one, so that playing and drawing go on undisturbed.
fn copies_at_once(cores: usize) -> usize {
    (cores / 2).max(1)
}

#[cfg(test)]
mod tests;
