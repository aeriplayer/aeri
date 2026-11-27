//! The library handle and its writer thread (ADR 0032).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::LibraryError;
use crate::scan::{self, Flow, ScanReport};
use crate::schema;
use crate::snapshot::{self, Snapshot};

/// A cheap, cloneable handle to the library.
///
/// When the last handle is dropped, the writer thread finishes the jobs already queued and
/// exits, and the drop waits for it. There is no shutdown method to forget.
#[derive(Debug, Clone)]
pub struct Library {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    jobs: mpsc::UnboundedSender<Job>,
    snapshot: watch::Receiver<Arc<Snapshot>>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Debug)]
pub(crate) enum Job {
    Shutdown,
    Scan { root: PathBuf, reply: scan::Reply },
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Clones of the sender may outlive every handle, so the channel does not close by itself.
        if self.jobs.send(Job::Shutdown).is_err() {
            tracing::debug!("the library writer had already exited");
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the library writer thread panicked");
        }
    }
}

impl Library {
    /// Opens the database at `path`, creating it if it does not exist, and loads the snapshot.
    ///
    /// Blocks while it does: on an async executor, call it where blocking is acceptable.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite cannot open, configure, migrate, or read the
    /// file, [`LibraryError::NewerSchema`] when a newer aeri wrote it, and
    /// [`LibraryError::Spawn`] when the operating system refuses the writer thread.
    pub fn open(path: &Path) -> Result<Self, LibraryError> {
        let connection = schema::connect(path)?;
        let initial =
            snapshot::load(&connection).map_err(|source| LibraryError::database(path, source))?;
        let (publisher, snapshot) = watch::channel(Arc::new(initial));
        let (jobs, receiver) = mpsc::unbounded_channel();
        let thread = thread::Builder::new()
            .name("aeri-library-writer".into())
            .spawn(move || write(connection, receiver, publisher))
            .map_err(LibraryError::Spawn)?;
        Ok(Self {
            inner: Arc::new(Inner {
                jobs,
                snapshot,
                thread: Some(thread),
            }),
        })
    }

    /// Adds `root` to the library and scans it: new files are read, files whose size or modification
    /// time changed are read again, files that are gone are marked missing and kept, and files that
    /// have not changed are not opened. Completes when the scan has been committed (ADR 0037).
    ///
    /// # Errors
    ///
    /// [`LibraryError::Root`] when `root` is not a directory that can be resolved,
    /// [`LibraryError::Database`] when SQLite fails, and [`LibraryError::Stopped`] when the
    /// library shuts down first. A file that cannot be read is counted in the report, not an error.
    pub async fn scan(&self, root: PathBuf) -> Result<ScanReport, LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Job::Scan { root, reply })
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// The newest snapshot, and a way to wait for the next one.
    #[must_use]
    pub fn snapshot(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.inner.snapshot.clone()
    }
}

/// The writer's inbox: jobs in the order they were sent, with those a running scan has set aside
/// for later in front.
#[derive(Debug)]
pub(crate) struct Queue {
    jobs: mpsc::UnboundedReceiver<Job>,
    pending: VecDeque<Job>,
}

impl Queue {
    pub(crate) fn new(jobs: mpsc::UnboundedReceiver<Job>) -> Self {
        Self {
            jobs,
            pending: VecDeque::new(),
        }
    }

    /// The next job, waiting for one; `None` when every sender is gone.
    pub(crate) fn next(&mut self) -> Option<Job> {
        self.pending
            .pop_front()
            .or_else(|| self.jobs.blocking_recv())
    }

    /// Looks at what is queued for a running scan: a shutdown ends it, other jobs wait their
    /// turn, and a scan nobody awaits any more is dropped.
    pub(crate) fn look(&mut self, reply: &scan::Reply) -> scan::Control {
        while let Ok(job) = self.jobs.try_recv() {
            match job {
                Job::Shutdown => return scan::Control::Stop,
                other @ Job::Scan { .. } => self.pending.push_back(other),
            }
        }
        if reply.is_closed() {
            scan::Control::Abandon
        } else {
            scan::Control::Continue
        }
    }
}

fn write(
    connection: Connection,
    jobs: mpsc::UnboundedReceiver<Job>,
    publisher: watch::Sender<Arc<Snapshot>>,
) {
    let mut connection = connection;
    let mut queue = Queue::new(jobs);
    while let Some(job) = queue.next() {
        match job {
            Job::Shutdown => break,
            Job::Scan { root, reply } => {
                if scan::run(&mut connection, &root, reply, &mut queue, &publisher) == Flow::Stop {
                    break;
                }
            }
        }
    }
    if let Err((_, error)) = connection.close() {
        tracing::error!(%error, "the library database did not close cleanly");
    }
    drop(publisher);
}

#[cfg(test)]
mod tests;
