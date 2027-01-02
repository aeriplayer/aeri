//! Following the library's roots on disk.
//!
//! Events are hints: an event names a root or does not, and nothing else in it is read. A root is
//! rescanned whole, through the writer's ordinary scan job, once nothing under it has stirred for
//! [`QUIET`]. A watcher that cannot start, or cannot watch a root, logs once and the library carries
//! on without it.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::sync::{mpsc as jobs, oneshot};

use crate::error::LibraryError;
use crate::library::{Job, Origin};

/// How long a root must be quiet before it is rescanned.
pub(crate) const QUIET: Duration = Duration::from_secs(2);

/// The writer's side of watching: it starts watching each root the library learns of, and a
/// thread of its own decides when a root has been quiet long enough to rescan.
///
/// A library that cannot watch continues without it, so a `Watcher` may do nothing.
#[derive(Default)]
pub(crate) struct Watcher {
    active: Option<Active>,
}

struct Active {
    notify: RecommendedWatcher,
    messages: Sender<Message>,
    thread: Option<JoinHandle<()>>,
    watched: HashSet<PathBuf>,
}

enum Message {
    Event(notify::Result<notify::Event>),
    Root(PathBuf),
    Unroot(PathBuf),
    Stop,
}

impl Watcher {
    /// Starts watching; rescans are sent to the writer as scan jobs on `jobs`.
    ///
    /// If the operating system will not give a watcher or a thread, it logs once and returns a
    /// `Watcher` that does nothing.
    pub(crate) fn start(jobs: jobs::UnboundedSender<Job>, quiet: Duration) -> Self {
        let (messages, inbox) = mpsc::channel();
        let events = messages.clone();
        let notify = match notify::recommended_watcher(move |event| {
            // The thread has stopped: nobody is left to tell.
            events.send(Message::Event(event)).ok();
        }) {
            Ok(notify) => notify,
            Err(error) => {
                tracing::warn!(%error, "the library cannot watch the file system and will not follow changes");
                return Self::default();
            }
        };
        let thread = match thread::Builder::new()
            .name("aeri-library-watch".into())
            .spawn(move || run(&inbox, &jobs, quiet))
        {
            Ok(thread) => thread,
            Err(error) => {
                tracing::warn!(%error, "the library cannot start its watcher thread and will not follow changes");
                return Self::default();
            }
        };
        Self {
            active: Some(Active {
                notify,
                messages,
                thread: Some(thread),
                watched: HashSet::new(),
            }),
        }
    }

    /// Watches `root`, a canonical path, unless it is watched already. Failing to is logged: the
    /// library works, it is just not live under that root until a later call succeeds.
    pub(crate) fn add(&mut self, root: &Path) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.watched.contains(root) {
            return;
        }
        // The thread must know the root before the first event under it can arrive.
        if active
            .messages
            .send(Message::Root(root.to_owned()))
            .is_err()
        {
            tracing::debug!("the library watcher had already stopped");
            return;
        }
        match active.notify.watch(root, RecursiveMode::Recursive) {
            Ok(()) => {
                active.watched.insert(root.to_owned());
            }
            // Not counted as watched, so that the next scan of it tries again.
            Err(error) => {
                tracing::warn!(%error, root = %root.display(), "the library cannot watch this root and will not follow changes under it");
                if active
                    .messages
                    .send(Message::Unroot(root.to_owned()))
                    .is_err()
                {
                    tracing::debug!("the library watcher had already stopped");
                }
            }
        }
    }

    /// Watches `root` anew: a watch holds on to the directory it was given, not to what is at
    /// its path since a disk was mounted there, taken away or put back.
    pub(crate) fn refresh(&mut self, root: &Path) {
        // Only the watch itself: the thread keeps the root, and a rescan of it that is due.
        if let Some(active) = &mut self.active
            && active.watched.remove(root)
            && let Err(error) = active.notify.unwatch(root)
        {
            tracing::debug!(%error, root = %root.display(), "there was no watch on this root");
        }
        self.add(root);
    }

    /// Stops watching `root`, which is a root no longer. A watch that never started has nothing
    /// to stop.
    pub(crate) fn remove(&mut self, root: &Path) {
        let Some(active) = &mut self.active else {
            return;
        };
        if !active.watched.remove(root) {
            return;
        }
        if active
            .messages
            .send(Message::Unroot(root.to_owned()))
            .is_err()
        {
            tracing::debug!("the library watcher had already stopped");
        }
        if let Err(error) = active.notify.unwatch(root) {
            tracing::debug!(%error, root = %root.display(), "there was no watch on this root");
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.messages.send(Message::Stop).is_err() {
            tracing::debug!("the library watcher had already stopped");
        }
        if let Some(thread) = active.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the library watcher thread panicked");
        }
    }
}

/// The watch thread: collects hints, and rescans the roots they name once none has come for
/// `quiet`.
fn run(inbox: &Receiver<Message>, jobs: &jobs::UnboundedSender<Job>, quiet: Duration) {
    let mut roots = Roots::default();
    let mut last_hint: Option<Instant> = None;
    loop {
        let message = match last_hint {
            None => match inbox.recv() {
                Ok(message) => message,
                Err(_) => break,
            },
            Some(at) => {
                match inbox.recv_timeout((at + quiet).saturating_duration_since(Instant::now())) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => {
                        last_hint = None;
                        if !rescan_each(jobs, roots.take_dirty()) {
                            break;
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        };
        match message {
            Message::Stop => break,
            Message::Root(root) => roots.add(root),
            Message::Unroot(root) => roots.remove(&root),
            Message::Event(event) => {
                if let Err(error) = &event {
                    tracing::warn!(%error, "the file system watcher reported an error; every root will be rescanned");
                }
                if roots.hint(&event) {
                    last_hint = Some(Instant::now());
                }
            }
        }
    }
}

/// Scans each root through the writer, one at a time; false once the writer has stopped.
pub(crate) fn rescan_each(jobs: &jobs::UnboundedSender<Job>, roots: Vec<PathBuf>) -> bool {
    for root in roots {
        let (reply, answer) = oneshot::channel();
        let job = Job::Scan {
            root: root.clone(),
            reply,
            origin: Origin::Rescan,
        };
        if jobs.send(job).is_err() {
            return false;
        }
        match answer.blocking_recv() {
            Ok(Ok(_)) => {}
            Ok(Err(LibraryError::Stopped)) | Err(_) => return false,
            Ok(Err(error)) => {
                tracing::warn!(%error, root = %root.display(), "rescanning a folder failed");
            }
        }
    }
    true
}

/// The roots being watched, and which of them have had a hint since they were last rescanned.
#[derive(Debug, Default)]
struct Roots {
    watched: Vec<PathBuf>,
    dirty: BTreeSet<PathBuf>,
}

impl Roots {
    fn add(&mut self, root: PathBuf) {
        if !self.watched.contains(&root) {
            self.watched.push(root);
        }
    }

    fn remove(&mut self, root: &Path) {
        self.watched.retain(|watched| watched != root);
        self.dirty.remove(root);
    }

    /// Notes what an event says, and whether it said anything: an access is not a change, and a
    /// path under no root is not ours. A failure of the watcher, or a request to rescan, names
    /// every root, because something may have been missed.
    fn hint(&mut self, event: &notify::Result<notify::Event>) -> bool {
        let Ok(event) = event else {
            return self.everything();
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return false;
        }
        if event.need_rescan() {
            return self.everything();
        }
        let mut named = false;
        for root in &self.watched {
            if event.paths.iter().any(|path| path.starts_with(root)) {
                self.dirty.insert(root.clone());
                named = true;
            }
        }
        named
    }

    fn everything(&mut self) -> bool {
        self.dirty.extend(self.watched.iter().cloned());
        !self.watched.is_empty()
    }

    /// The roots to rescan now, forgetting that they were dirty.
    fn take_dirty(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.dirty).into_iter().collect()
    }
}

#[cfg(test)]
mod tests;
