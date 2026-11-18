//! The library handle and its writer thread (ADR 0032).

use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use rusqlite::Connection;
use tokio::sync::{mpsc, watch};

use crate::error::LibraryError;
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
enum Job {
    Shutdown,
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

    /// The newest snapshot, and a way to wait for the next one.
    #[must_use]
    pub fn snapshot(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.inner.snapshot.clone()
    }
}

fn write(
    connection: Connection,
    mut jobs: mpsc::UnboundedReceiver<Job>,
    publisher: watch::Sender<Arc<Snapshot>>,
) {
    match jobs.blocking_recv() {
        Some(Job::Shutdown) | None => {}
    }
    if let Err((_, error)) = connection.close() {
        tracing::error!(%error, "the library database did not close cleanly");
    }
    drop(publisher);
}

#[cfg(test)]
mod tests;
