//! Work that takes time, as it is listed while it runs.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ChangeSet;

/// Names one job: no two jobs of one run of aeri share an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(u64);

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
}

/// One running job and how far it has got.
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
    }
}
