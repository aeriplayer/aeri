//! A job the library is running, as its owner is told of it.

use aeri_core::{Job, JobKind, Stopper};

use crate::library::{LibraryEvent, Notify};

/// Tells the owner that a job started, how far along it is, and, when it is dropped, that it
/// ended: by returning, by an error or by a panic.
pub(crate) struct Running<'a> {
    notify: &'a Notify,
    job: Job,
}

impl<'a> Running<'a> {
    pub(crate) fn start(
        notify: &'a Notify,
        kind: JobKind,
        total: Option<u64>,
        stopper: Option<Stopper>,
    ) -> Self {
        let mut job = Job::new(kind);
        job.total = total;
        job.stopper = stopper;
        let running = Self { notify, job };
        running.tell();
        running
    }

    /// The job turned out to have `total` files to do.
    pub(crate) fn has_total(&mut self, total: u64) {
        self.job.total = Some(total);
        self.tell();
    }

    /// The job finished with `files` more files.
    pub(crate) fn advance(&mut self, files: u64) {
        self.job.done = self.job.done.saturating_add(files);
        self.tell();
    }

    fn tell(&self) {
        (self.notify)(LibraryEvent::JobRunning(self.job.clone()));
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        (self.notify)(LibraryEvent::JobEnded(self.job.id));
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{self, AssertUnwindSafe};
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_job_whose_thread_panics_still_ends() {
        let (sender, events) = mpsc::channel();
        let notify: Notify =
            std::sync::Arc::new(move |event| sender.send(event).expect("listening"));
        let kind = JobKind::Scan {
            root: "/music".into(),
        };

        let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
            let _running = Running::start(&notify, kind, None, None);
            panic!("the job failed");
        }));

        assert!(panicked.is_err());
        let events: Vec<LibraryEvent> = events.try_iter().collect();
        let [LibraryEvent::JobRunning(job), LibraryEvent::JobEnded(ended)] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(*ended, job.id);
    }
}
