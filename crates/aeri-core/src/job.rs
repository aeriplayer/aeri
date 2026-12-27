//! Work that takes time, as it is listed while it runs.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::ChangeSet;

/// Names one job: no two jobs of one run of aeri share an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(u64);

impl JobId {
    /// The id as a number, to key what is kept for one job where only numbers go.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.0
    }
}

/// Asks one job to stop, and it still answers its caller with a report of what it did.
///
/// A job that writes ends between two files once asked, and one that only reads may drop the files
/// it is in the middle of. Asking a job that has ended does nothing.
///
/// Clones ask the same job, and are equal to each other and to nothing else.
///
/// Its flag is the one state threads share and change, which invariant 4 of `ARCHITECTURE.md`
/// allows because it only goes from unset to set, guards no other data and no thread waits on it.
#[derive(Debug, Clone, Default)]
pub struct Stopper(Arc<AtomicBool>);

impl Stopper {
    /// Asks the job to stop, and returns without waiting for it to.
    pub fn stop(&self) {
        // The flag guards no other data, so no ordering with other memory is needed.
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether the job has been asked to stop: what the thread doing it looks at.
    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl PartialEq for Stopper {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Stopper {}

/// What a job does, and to what.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobKind {
    /// A folder being scanned into the library.
    Scan {
        /// The folder, with symlinks resolved.
        root: PathBuf,
    },
    /// A change set being checked: a write of it in all but the writing.
    Check {
        /// The change set as its caller gave it: [`Arc::ptr_eq`] tells a caller its own.
        changes: Arc<ChangeSet>,
    },
    /// A change set being written to its files.
    Write {
        /// The change set as its caller gave it: [`Arc::ptr_eq`] tells a caller its own.
        changes: Arc<ChangeSet>,
    },
    /// Tracks being measured for their `ReplayGain` values.
    ReplayGain,
    /// The files in the library's folders being looked at for what is wrong with them.
    FileCheck,
}

/// One running job and how far along it is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Job {
    /// Stays the same for as long as the job runs.
    pub id: JobId,
    /// What it does.
    pub kind: JobKind,
    /// The files it has finished with, whatever became of each.
    pub done: u64,
    /// The files it will have finished with when it ends, once it knows. A scan does not until
    /// it has listed its folder.
    pub total: Option<u64>,
    /// Stops the job. Only a job that a caller started has one: the caller is there to have the
    /// report.
    pub stopper: Option<Stopper>,
}

impl Job {
    /// A job that has done nothing yet, under a new id.
    #[must_use]
    pub fn new(kind: JobKind) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            // Only that the ids differ matters, not their order between threads.
            id: JobId(NEXT.fetch_add(1, Ordering::Relaxed)),
            kind,
            done: 0,
            total: None,
            stopper: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_job_has_done_nothing_and_has_an_id_of_its_own() {
        let kind = || JobKind::Scan {
            root: PathBuf::from("/music"),
        };

        let (first, second) = (Job::new(kind()), Job::new(kind()));

        assert_eq!((first.done, first.total), (0, None));
        assert_ne!(first.id, second.id);
        assert_ne!(first.id.number(), second.id.number());
    }

    #[test]
    fn asking_to_stop_reaches_every_clone_of_the_stopper_and_no_other() {
        let (stopper, other) = (Stopper::default(), Stopper::default());
        let listed = stopper.clone();
        assert!(!stopper.stop_requested());

        listed.stop();

        assert!(stopper.stop_requested());
        assert!(!other.stop_requested());
        assert_eq!(stopper, listed);
        assert_ne!(stopper, other);
    }
}
