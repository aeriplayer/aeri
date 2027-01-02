//! The library handle and its writer thread.
//!
//! The connection is opened, configured and migrated on the caller's thread, then moved to the
//! writer, `aeri-library-writer`, which owns every write. While it applies a scan's batches it
//! does every [`Request`] between two of them; another scan waits until the scan ends. Jobs
//! arrive on an unbounded channel, so dropping a handle can always send `Shutdown`, and dropping
//! the last handle joins the thread.
//! Snapshots go out on a `watch` channel whose only sender is the writer.
//!
//! Change sets are checked and written on a second thread, `aeri-library-apply`. It reads each
//! file it wrote again, sends the writer what it read, and waits until that is published before it
//! answers. It does the same for each file it moves, before it touches the next. The writer never
//! waits on it, and dropping the last handle joins it before stopping
//! the writer, so that the writer outlives it. Conversions have a thread of their own,
//! `aeri-library-convert`, which asks the writer nothing; the drop joins it too.
//!
//! Checks of the files run on a thread of their own, `aeri-library-health`, which asks the writer
//! for the folders and writes nothing. The writer never waits on it either.
//!
//! A fourth, `aeri-library-backup`, makes the daily copy of the database through a read-only
//! connection of its own. The drop of the last handle waits for it, which lets a copy under way
//! finish. The writer does too, but only on a database without a write-ahead log, where no commit
//! can land until the copy has read it.
//!
//! Each call of [`Library::tracks`] has a thread, `aeri-library-add`, which reads the files on a
//! pool of its own, so that no add waits for another or for the scan's pool. It asks the writer
//! for the rows, and hands it what it read, as [`tracks`] tells. The writer never
//! waits on it but when it closes: it then stops the adds and joins them.
//!
//! [`Library::rescan`] has two more: `aeri-library-rescan` asks for a scan of each folder in turn,
//! and ends when the writer does, unjoined, since it holds nothing; then an `aeri-library-add`
//! thread reads the files outside every folder.

use std::collections::VecDeque;
use std::future::{self, Future};
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use aeri_core::{ChangeSet, JobId, Stopper, Track};
use tokio::sync::{mpsc, oneshot, watch};

use crate::apply::{self, ApplyReport, CheckReport};
use crate::backup::{Daily, Schedule};
use crate::error::LibraryError;
use crate::file_check::{self, FileReport, Folders};
use crate::reconnect;
use crate::reconnect::doubtful::{self, DoubtfulMatch};
use crate::scan::{self, Rewrite, ScanReport};
use crate::schema;
use crate::session::{self, Edit, Session};
use crate::snapshot::Snapshot;
use crate::store::Store;
use crate::tracks::{self, Adds, resolved};
use crate::trash::Trash;
use crate::watch::{QUIET, Watcher, rescan_each};

/// What the library tells its owner, on the channel given to [`Library::open`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LibraryEvent {
    /// A job published a new snapshot: a scan, a rescan, a read of files the library had not
    /// seen, a reconnect, a write of a change set, or a play. A job that changed nothing sends nothing.
    Changed,
    /// Tracks moved to new paths, each as the path it had and the one it has. Sent before the
    /// [`Changed`](Self::Changed) of the snapshot that has them there.
    Moved(Vec<(PathBuf, PathBuf)>),
    /// A job started, or got further: the entry is what it is now.
    JobRunning(aeri_core::Job),
    /// The job ended, however it did. Its caller may have had its answer already.
    JobEnded(JobId),
}

/// How the library's threads report an event: the owner's channel, with the owner's message type behind it.
pub(crate) type Notify = Arc<dyn Fn(LibraryEvent) + Send + Sync>;

/// A cheap, cloneable handle to the library.
///
/// When the last handle is dropped, the library lets a daily copy under way finish, stores every
/// edit already sent, stops a scan that is running without finishing it, drops the adds that are
/// not done, and ends its threads. The drop waits for them. There is no
/// shutdown method to forget.
#[derive(Debug, Clone)]
pub struct Library {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    jobs: mpsc::UnboundedSender<Job>,
    snapshot: watch::Receiver<Arc<Snapshot>>,
    thread: Option<JoinHandle<()>>,
    /// Taken when the handle is dropped, which waits for a copy under way.
    backup: Option<Daily>,
    /// Taken when the handle is dropped: the apply thread ends when its sender is gone.
    apply: Option<(std::sync::mpsc::Sender<apply::Job>, JoinHandle<()>)>,
    /// As `apply`, for the conversion thread.
    convert: Option<(
        std::sync::mpsc::Sender<apply::ConversionJob>,
        JoinHandle<()>,
    )>,
    /// As `apply`, for the health thread.
    health: Option<(std::sync::mpsc::Sender<file_check::Job>, JoinHandle<()>)>,
}

#[derive(Debug)]
pub(crate) enum Job {
    Shutdown,
    Scan {
        root: PathBuf,
        reply: scan::Reply,
        origin: Origin,
    },
    Request(Request),
}

/// Who asked for a scan.
#[derive(Debug)]
pub(crate) enum Origin {
    /// A caller, who can stop it. It makes its directory a library folder where it is to be one.
    Caller(Stopper),
    /// The library itself, after a change under a folder. It never adds a folder: one that
    /// waited while its folder was removed does nothing.
    Rescan,
}

impl From<Request> for Job {
    fn from(request: Request) -> Self {
        Self::Request(request)
    }
}

/// A job the writer does as soon as it gets to it, between two batches of a scan as well. The
/// other jobs wait for a scan that is running: none of these may wait on the scan, or for files
/// to be read by its thread pool.
#[derive(Debug)]
pub(crate) enum Request {
    /// Changes to what the player keeps, made one by one and shown together.
    Edits(Vec<Edit>),
    /// `done` is answered once this is reached, and so once all that was sent before is done.
    Settled {
        done: oneshot::Sender<()>,
    },
    /// Looks at the files outside every folder that are in the library, on a thread of an add.
    Recheck,
    /// Takes a folder out of the library, and stops the scans of it.
    RemoveFolder {
        folder: PathBuf,
        reply: oneshot::Sender<Result<(), LibraryError>>,
    },
    /// Starts an add: its files are read on threads of its own.
    Tracks {
        paths: Vec<PathBuf>,
        given_up: Stopper,
        reply: tracks::Reply,
    },
    /// What an add asks of the writer.
    Add(tracks::Step),
    Reconnect {
        old: PathBuf,
        new: PathBuf,
        reply: reconnect::Reply,
    },
    Doubtful {
        reply: doubtful::Reply,
    },
    Dismiss {
        paths: Vec<PathBuf>,
        reply: doubtful::Dismissed,
    },
    Accept {
        matches: doubtful::Moves,
        reply: doubtful::Accepted,
    },
    /// A file the apply thread moved: its track moves with it, unpublished until
    /// [`Publish`](Self::Publish) or another job publishes. Answers whether a track moved.
    Moved {
        from: PathBuf,
        to: PathBuf,
        done: oneshot::Sender<Result<bool, LibraryError>>,
    },
    /// A folder the apply thread gave another name: every track in it moves with it, as
    /// [`Moved`](Self::Moved) moves one.
    FolderMoved {
        from: PathBuf,
        to: PathBuf,
        done: oneshot::Sender<Result<bool, LibraryError>>,
    },
    /// Files the apply thread moved to the Trash: their tracks are missing, or go to a kept
    /// copy. `done` is answered once that is published.
    Trashed {
        paths: Vec<PathBuf>,
        done: oneshot::Sender<Result<(), LibraryError>>,
    },
    /// Publishes the moves stored; `done` is answered once that is done.
    Publish {
        done: oneshot::Sender<()>,
    },
    /// Files the apply thread wrote; `done` is answered once they are published.
    Rewritten {
        rewrites: Vec<Rewrite>,
        done: oneshot::Sender<()>,
    },
    Session(std::sync::mpsc::Sender<Result<Session, LibraryError>>),
    /// What a check of the files starts from.
    Folders {
        reply: std::sync::mpsc::Sender<Result<Folders, LibraryError>>,
    },
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Before the writer is told to stop, so that its connection is the last to close and
        // folds the log into the database.
        drop(self.backup.take());
        // It ends the programs it runs, since nobody is left to await a report.
        if let Some((jobs, thread)) = self.convert.take() {
            drop(jobs);
            if thread.join().is_err() {
                tracing::error!("the library conversion thread panicked");
            }
        }
        // Before the writer is told to stop: the apply thread may be waiting on it.
        if let Some((jobs, thread)) = self.apply.take() {
            drop(jobs);
            if thread.join().is_err() {
                tracing::error!("the library apply thread panicked");
            }
        }
        // Also before: it may be waiting on the writer. It ends between two files, since nobody
        // is left to await a report.
        if let Some((jobs, thread)) = self.health.take() {
            drop(jobs);
            if thread.join().is_err() {
                tracing::error!("the library health thread panicked");
            }
        }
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
    /// A database an older aeri wrote is copied into `<path>.backups/` before it is migrated; the
    /// last three such copies are kept. While the library is open it is also copied there once a
    /// day, unless it has no tracks and no playlists; the last seven daily copies are kept, and
    /// one that fails is logged and tried again.
    ///
    /// Only one library may have a database open: `aeri-player` holds a lock to see to it.
    /// `events` is the caller's own channel: the writer sends a [`LibraryEvent`] on it,
    /// converted to the caller's message type, each time a job publishes a new snapshot and as
    /// each scan, check, write and check of the files starts, gets further and ends: checks and
    /// writes from `aeri-library-apply`, checks of the files from `aeri-library-health`.
    /// A send to a receiver that has gone is ignored.
    ///
    /// Blocks while it does: on an async executor, call it where blocking is acceptable.
    ///
    /// Every root the database holds, and every root scanned later, is watched: once nothing
    /// under a root has changed for two seconds, the root is scanned again and the snapshot
    /// follows. If the system cannot watch, the library works and is not live.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite cannot open, configure, migrate, or read the
    /// file, [`LibraryError::NewerSchema`] when a newer aeri wrote it,
    /// [`LibraryError::Backup`] when it cannot be copied before it is migrated, and
    /// [`LibraryError::Spawn`] when the operating system refuses one of the library's threads.
    pub fn open<E>(path: &Path, events: mpsc::UnboundedSender<E>) -> Result<Self, LibraryError>
    where
        E: From<LibraryEvent> + Send + 'static,
    {
        Self::open_quiet(path, QUIET, events)
    }

    /// Opens the library, and rescans a root once nothing under it has changed for `quiet`.
    pub(crate) fn open_quiet<E>(
        path: &Path,
        quiet: Duration,
        events: mpsc::UnboundedSender<E>,
    ) -> Result<Self, LibraryError>
    where
        E: From<LibraryEvent> + Send + 'static,
    {
        Self::open_with(path, quiet, Schedule::default(), events)
    }

    /// Opens the library, and makes its daily copies by `daily`.
    pub(crate) fn open_with<E>(
        path: &Path,
        quiet: Duration,
        daily: Schedule,
        events: mpsc::UnboundedSender<E>,
    ) -> Result<Self, LibraryError>
    where
        E: From<LibraryEvent> + Send + 'static,
    {
        Self::start(path, quiet, daily, Trash::system(), events)
    }

    /// As [`open`](Self::open), with the folder `trash` in the place of the system's Trash, for
    /// tests.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    #[cfg(any(test, feature = "test-util"))]
    pub fn open_with_trash<E>(
        path: &Path,
        trash: PathBuf,
        events: mpsc::UnboundedSender<E>,
    ) -> Result<Self, LibraryError>
    where
        E: From<LibraryEvent> + Send + 'static,
    {
        let daily = Schedule::default();
        Self::start(path, QUIET, daily, Trash::Folder(trash), events)
    }

    fn start<E>(
        path: &Path,
        quiet: Duration,
        daily: Schedule,
        trash: Trash,
        events: mpsc::UnboundedSender<E>,
    ) -> Result<Self, LibraryError>
    where
        E: From<LibraryEvent> + Send + 'static,
    {
        let notify: Notify = Arc::new(move |event| {
            if events.send(event.into()).is_err() {
                tracing::debug!("nobody was listening for a library event");
            }
        });
        let connection = schema::connect(path)?;
        let (store, snapshot) =
            Store::open(connection).map_err(|source| LibraryError::database(path, source))?;
        let (jobs, receiver) = mpsc::unbounded_channel();
        let mut watcher = Watcher::start(jobs.clone(), quiet);
        for root in store
            .roots()
            .map_err(|source| LibraryError::database(path, source))?
        {
            watcher.add(&root);
        }
        // Before the writer: if the writer then fails to start, this one ends with its sender,
        // while the writer's channel is also held by the watcher and would never close.
        let (change_sets, inbox) = std::sync::mpsc::channel();
        let applier = thread::Builder::new()
            .name("aeri-library-apply".into())
            .spawn({
                let writer = jobs.clone();
                let notify = Arc::clone(&notify);
                move || apply::serve(inbox, &writer, &notify, &trash)
            })
            .map_err(LibraryError::Spawn)?;
        let (conversions, inbox) = std::sync::mpsc::channel();
        let converter = thread::Builder::new()
            .name("aeri-library-convert".into())
            .spawn({
                let notify = Arc::clone(&notify);
                move || apply::serve_conversions(inbox, &notify)
            })
            .map_err(LibraryError::Spawn)?;
        let (checks, inbox) = std::sync::mpsc::channel();
        let checker = thread::Builder::new()
            .name("aeri-library-health".into())
            .spawn({
                let writer = jobs.clone();
                let notify = Arc::clone(&notify);
                move || file_check::serve(inbox, &writer, &notify)
            })
            .map_err(LibraryError::Spawn)?;
        let thread = thread::Builder::new()
            .name("aeri-library-writer".into())
            .spawn({
                // Weak: the writer's own sender must not be what keeps its channel open.
                let adds = Adds::new(jobs.downgrade());
                move || {
                    let queue = Queue::new(receiver);
                    write(
                        store,
                        Writer {
                            queue,
                            watcher,
                            notify,
                            adds,
                        },
                    );
                }
            })
            .map_err(LibraryError::Spawn)?;
        let mut inner = Inner {
            jobs,
            snapshot,
            thread: Some(thread),
            backup: None,
            apply: Some((change_sets, applier)),
            convert: Some((conversions, converter)),
            health: Some((checks, checker)),
        };
        // Last, so that the load is not slowed by it, and `inner` ends the others if it fails.
        inner.backup = Some(Daily::start(path, daily).map_err(LibraryError::Spawn)?);
        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    /// Adds `root` to the library and scans it: new files are read, files whose size or modification
    /// time changed are read again, as are files that could not be read before, files that are gone
    /// are marked missing and kept, and files already read that have not changed are not opened.
    /// Completes when the scan has been committed.
    ///
    /// Library folders never overlap. A `root` that is not inside one becomes one, in place of
    /// those inside it, and the library follows changes under it; the snapshot has the new folder
    /// before any of its files is read. One inside a library folder is scanned as that part of it,
    /// adds no folder, and marks nothing missing outside itself.
    ///
    /// A library folder that does not exist, or is empty though the library knows tracks under it,
    /// is not there, as when its disk is not mounted. Its scan, or one of a directory in it,
    /// fails, marks nothing missing, and has the snapshot say so
    /// ([`Snapshot::is_absent`]) until a scan that is not stopped finds it. So does a scan of a
    /// directory that would take its place, which replaces nothing; [`remove_folder`] lets that
    /// scan go ahead. A folder that goes while it is being scanned fails the scan the same way. A
    /// directory in no library folder that is gone or empty, with tracks the library knows under
    /// it, is not added.
    ///
    /// [`remove_folder`]: Self::remove_folder
    ///
    /// The library goes on with everything else while it runs: an [`edit`](Self::edit) is stored,
    /// a track is reconnected and a write reports without waiting for the scan. Another scan
    /// waits for it. A result the scan has for a file whose row
    /// changed meanwhile is dropped, and the file counts as unchanged.
    ///
    /// A scan of the whole tree also reconnects a track whose file is now at another path, as
    /// [`reconnect`](Self::reconnect) would, when it is the one match for its audio: a
    /// [`LibraryEvent::Moved`] says so before the snapshot in which it would be missing, and
    /// [`ScanReport::moved`] counts it. A database written before aeri stored audio identities is
    /// filled in by the next scan of each folder, which reads those files once.
    ///
    /// While it runs, the scan is on the list of jobs with a [`Stopper`]. A scan that is stopped
    /// before it has looked at every file answers with what it did until then,
    /// [`ScanReport::stopped`] set, and marks nothing missing. Dropping the future ends the scan without a report.
    ///
    /// # Errors
    ///
    /// [`LibraryError::NotThere`] as above, [`LibraryError::Root`] when `root` is otherwise not a
    /// directory that can be resolved,
    /// [`LibraryError::Database`] when SQLite fails, and [`LibraryError::Stopped`] when the
    /// library shuts down first. A file that cannot be read is counted in the report, not an error.
    pub async fn scan(&self, root: PathBuf) -> Result<ScanReport, LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Job::Scan {
                root,
                reply,
                origin: Origin::Caller(Stopper::default()),
            })
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// Notices what changed while nothing was watching: scans every library folder, one after
    /// another, and then looks at the files outside them that are in the library. Returns at
    /// once.
    ///
    /// Each scan is one that nobody asked for: on the list of jobs without a [`Stopper`]. A folder
    /// removed before its turn is not scanned, and one whose scan fails does not stop the rest.
    ///
    /// A file outside every folder is read again on a thread of its own when its size or
    /// modification time changed, and marked missing when it is gone, unless the folder it was in
    /// is not there: gone, or empty. What was read is stored by the rule a scan keeps. This comes
    /// after the folders, whose scans can reconnect a gone track to a file outside them, which
    /// would discard what was being read of that file.
    ///
    /// Dropping the library ends all of this between two files.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Spawn`] when the operating system refuses a thread.
    pub fn rescan(&self) -> Result<(), LibraryError> {
        let folders = self.inner.snapshot.borrow().folders().to_vec();
        let jobs = self.inner.jobs.clone();
        thread::Builder::new()
            .name("aeri-library-rescan".into())
            .spawn(move || {
                if rescan_each(&jobs, folders) && jobs.send(Request::Recheck.into()).is_err() {
                    tracing::debug!("the library closed before its files were looked at");
                }
            })
            .map_err(LibraryError::Spawn)?;
        Ok(())
    }

    /// Takes `folder`, one of [`Snapshot::folders`], out of the library, and stops following
    /// changes under it. It need not exist any more, and no file is touched.
    ///
    /// Its tracks leave the snapshot, except those that a playlist or the queue holds. No row is
    /// deleted, so [`scan`](Self::scan)ning the folder again brings back what the library knew
    /// without reading the files that have not changed.
    ///
    /// A scan of the folder, or of a directory in it, is stopped first, one still waiting
    /// included, and answers as a stopped scan does. A scan of another folder goes on.
    ///
    /// # Errors
    ///
    /// [`LibraryError::NotAFolder`] when `folder` is not a library folder,
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first. Nothing changes on an error.
    pub async fn remove_folder(&self, folder: PathBuf) -> Result<(), LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Request::RemoveFolder { folder, reply }.into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// A track for each path, in order. A file the library has not read (never, or not yet
    /// successfully), or that changed, is read now. One that cannot be read keeps the row it has,
    /// tags and all, and stays missing if it was and the file differs; without a row it is given
    /// one with no tags. One that is not there is given a row marked missing, so that a playlist
    /// entry can always point at it.
    ///
    /// A track's path is the one a scan stores, with symlinks resolved, so it can differ from the
    /// path given: a file reached two ways is one track.
    ///
    /// A file that a track has moved to is reconnected as [`scan`](Self::scan) would, so that
    /// naming it before any scan gives that track.
    ///
    /// The files are read away from the writer, so the library goes on with everything else
    /// meanwhile, a scan and other adds included. What was read of a file is stored by the rule a
    /// scan keeps: one whose row changed since it was looked at keeps what it has, and one aeri
    /// wrote or moved meanwhile is stored as it is now. A large add is stored a part at a time,
    /// and the library does other jobs between two parts.
    ///
    /// Dropping the library drops an add that has not read all of its files. One it drops while
    /// storing keeps the parts already stored, as a stopped scan keeps its batches.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first, and [`LibraryError::Spawn`] when the operating system refuses
    /// the threads that read.
    pub async fn tracks(&self, paths: Vec<PathBuf>) -> Result<Vec<Arc<Track>>, LibraryError> {
        // Nothing gives this one up, so it is never answered with `None`.
        self.tracks_unless(paths, future::pending())
            .await?
            .ok_or(LibraryError::Stopped)
    }

    /// As [`tracks`](Self::tracks), giving the add up once `give_up` resolves: it then reads no
    /// further file, stores no further part and answers `None`. The parts of a large add that
    /// were stored by then stay. An add whose last step has begun answers with its tracks, so
    /// `None` always means that the add was not finished.
    ///
    /// # Errors
    ///
    /// As [`tracks`](Self::tracks).
    pub async fn tracks_unless(
        &self,
        paths: Vec<PathBuf>,
        give_up: impl Future<Output = ()>,
    ) -> Result<Option<Vec<Arc<Track>>>, LibraryError> {
        let stopper = Stopper::default();
        let (reply, mut answer) = oneshot::channel();
        let request = Request::Tracks {
            paths,
            given_up: stopper.clone(),
            reply,
        };
        self.inner
            .jobs
            .send(request.into())
            .map_err(|_| LibraryError::Stopped)?;
        let mut give_up = pin!(give_up);
        future::poll_fn(|context| {
            // Once it has resolved, it is not polled again.
            if !stopper.stop_requested() && give_up.as_mut().poll(context) == Poll::Ready(()) {
                stopper.stop();
            }
            Pin::new(&mut answer).poll(context)
        })
        .await
        .map_err(|_| LibraryError::Stopped)?
    }

    /// Says that the file of the track at `old` is now the one at `new`: the track takes that
    /// path, with what the file holds now, and so keeps its entries. A track the library
    /// already has at `new` joins it: its entries become the moved track's, and it goes. No
    /// file is touched.
    ///
    /// `old` and `new` are resolved as [`tracks`](Self::tracks) resolves a path, and a track
    /// stored under a linked path can also be named by that path. Requests sent later, or
    /// still queued, that name `old` reach the moved track, for as long as the library is open
    /// and no new file is at `old`.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Unknown`] when the library has no track at `old`,
    /// [`LibraryError::StillThere`] when the file at `old` is there and is not the one at
    /// `new`, [`LibraryError::Unreadable`] when `new` cannot be read, [`LibraryError::Look`]
    /// when whether `old` has a file cannot be told, [`LibraryError::Database`] when SQLite
    /// fails and [`LibraryError::Stopped`] when the library shuts down first. Nothing changes
    /// on an error.
    pub async fn reconnect(&self, old: PathBuf, new: PathBuf) -> Result<(), LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Request::Reconnect { old, new, reply }.into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// The tracks a scan would not reconnect by itself, ordered by path: each one that is in a
    /// playlist, an autoplaylist included, or in the queue, whose file is gone, and that some
    /// file there may be. Its audio and length are that file's, or, for a track that lost its file before
    /// its audio was stored, its format, length, title, artist and album. Looks at the disk,
    /// and changes nothing.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first.
    pub async fn doubtful_matches(&self) -> Result<Vec<DoubtfulMatch>, LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Request::Doubtful { reply }.into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// Marks the tracks at `paths` as [`dismissed`](DoubtfulMatch::dismissed). They are still
    /// listed, until a scan or a reconnect finds their files again and clears the mark. A path
    /// without a track is ignored.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first. Nothing changes on an error.
    pub async fn dismiss_matches(&self, paths: Vec<PathBuf>) -> Result<(), LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Request::Dismiss { paths, reply }.into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// Accepts [`doubtful matches`](Self::doubtful_matches), each as the track's path and one
    /// of its candidates'. Each track takes its new path as [`reconnect`](Self::reconnect)
    /// would give it, and all are moved in one step. A pair that is not a match by now, or
    /// whose track or file an earlier pair took, is left alone. Returns the pairs it moved.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first. Nothing changes on an error.
    pub async fn accept_matches(
        &self,
        matches: Vec<(PathBuf, PathBuf)>,
    ) -> Result<Vec<(PathBuf, PathBuf)>, LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Request::Accept { matches, reply }.into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    /// Says what [`apply`](Self::apply) would do to each file of `changes`, and changes nothing.
    ///
    /// Each file is checked in turn, a failure of one not stopping the next.
    ///
    /// While it runs, the check is on the list of jobs with a [`Stopper`]. A check that is
    /// stopped answers for the files it looked at, names the others in
    /// [`CheckReport::not_attempted`] and has not passed. Dropping the future ends the check
    /// between files, without a report.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Stopped`] when the library has shut down. What is wrong with a file is
    /// in the report, not an error.
    pub async fn check(&self, changes: Arc<ChangeSet>) -> Result<CheckReport, LibraryError> {
        let (reply, answer) = oneshot::channel();
        self.hand_over(apply::Job::Check {
            changes,
            reply,
            stopper: Stopper::default(),
        })?;
        answer.await.map_err(|_| LibraryError::Stopped)
    }

    /// Carries out `changes` file by file, and stops at the first that fails. There is no
    /// rollback: the report says which files were written. New tags replace the file whole, as
    /// [`write()`](crate::write()) does.
    ///
    /// A move renames the file, making the folders it needs, and replaces nothing. To another
    /// disk it is copied, and the original is removed only once the copy is on the disk for good.
    /// Its track moves with it, keeping its entries, before the next file is touched, and a
    /// [`LibraryEvent::Moved`] says so. Files move in the order that frees each destination.
    ///
    /// A copy is made as a move to another disk makes one, and leaves the original and the
    /// library as they are. It keeps the modification time, permissions and attributes, as far
    /// as its disk holds them.
    ///
    /// A trashed file goes to the system's Trash, on Linux that of the freedesktop.org
    /// specification. Its
    /// track keeps its places and is marked missing once the write ends, however it ends, or
    /// goes at once to a copy the library keeps, by the rules of a [`scan`](Self::scan), which
    /// a [`LibraryEvent::Moved`] then says. When the library cannot record that, the files are in
    /// the Trash all the same, and [`ApplyReport::trash_not_stored`] says why.
    ///
    /// Each file is looked at as [`check`](Self::check) looks at it just before it is written.
    /// The files written that the library has are read again, and their new tags are in the
    /// snapshot when this returns, with no scan.
    ///
    /// While it runs, the write is on the list of jobs with a [`Stopper`]. A write that is
    /// stopped ends between files, never within one, and answers as above, with the files it
    /// never reached in [`ApplyReport::not_attempted`]. Dropping the future ends the write the
    /// same way, without a report, and logs how many were written.
    ///
    /// A conversion, which is a change set of nothing but conversions and the copies taken
    /// unchanged, is made on a thread of its own: other writes do not wait for it, and it waits
    /// only for another conversion. It makes as many copies at once as half the processor's
    /// cores. Stopping it, or dropping the future or the library, also ends the programs it
    /// runs, and leaves no temporary file.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Stopped`] when the library has shut down. A file that cannot be written
    /// is in the report, not an error.
    pub async fn apply(&self, changes: Arc<ChangeSet>) -> Result<ApplyReport, LibraryError> {
        let (reply, answer) = oneshot::channel();
        let stopper = Stopper::default();
        match apply::ConversionJob::new(&changes, reply, stopper.clone()) {
            Ok(job) => {
                let (jobs, _) = self.inner.convert.as_ref().ok_or(LibraryError::Stopped)?;
                jobs.send(job).map_err(|_| LibraryError::Stopped)?;
            }
            Err(reply) => self.hand_over(apply::Job::Apply {
                changes,
                reply,
                stopper,
            })?,
        }
        answer.await.map_err(|_| LibraryError::Stopped)
    }

    /// Says what is wrong with the files in the library's folders: what cannot be opened or
    /// read as FLAC or MP3, what a write of its own tags would refuse, and the copies a crashed
    /// write left. Nothing is changed.
    ///
    /// It walks the folders by the rules of a [`scan`](Self::scan), so files that were never in
    /// the library are looked at too, and hidden ones only for a write's leftovers.
    ///
    /// While it runs, the check is on the list of jobs with a [`Stopper`]. A check that is
    /// stopped answers with what it found, [`FileReport::stopped`] set. Dropping the future ends
    /// the check between two files, without a report.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first. What is wrong with a file is in the report, not an error.
    pub async fn check_files(&self) -> Result<FileReport, LibraryError> {
        let (reply, answer) = oneshot::channel();
        let (jobs, _) = self.inner.health.as_ref().ok_or(LibraryError::Stopped)?;
        jobs.send(file_check::Job {
            reply,
            stopper: Stopper::default(),
        })
        .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)?
    }

    fn hand_over(&self, job: apply::Job) -> Result<(), LibraryError> {
        let (jobs, _) = self.inner.apply.as_ref().ok_or(LibraryError::Stopped)?;
        jobs.send(job).map_err(|_| LibraryError::Stopped)
    }

    /// Queues one change to what the player keeps across restarts. It is written in
    /// the order sent; a failed write is logged.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Stopped`] when the library has shut down.
    pub fn edit(&self, edit: Edit) -> Result<(), LibraryError> {
        self.edits(vec![edit])
    }

    /// As [`edit`](Self::edit), for the changes that one action makes: they are written one by
    /// one, and only what they add up to decides which tracks join or leave the library, so a
    /// track that one of them lets go of and the next takes up never leaves it.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Stopped`] when the library has shut down.
    pub fn edits(&self, edits: Vec<Edit>) -> Result<(), LibraryError> {
        self.inner
            .jobs
            .send(Request::Edits(edits).into())
            .map_err(|_| LibraryError::Stopped)
    }

    /// Completes once every edit sent before this call is stored, and the snapshot has the
    /// tracks that they brought into the library. It does not wait for a scan.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Stopped`] when the library has shut down.
    pub async fn settled(&self) -> Result<(), LibraryError> {
        let (done, answer) = oneshot::channel();
        self.inner
            .jobs
            .send(Request::Settled { done }.into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.await.map_err(|_| LibraryError::Stopped)
    }

    /// Everything the player stored, after every edit sent before this call.
    ///
    /// Blocks while the writer loads it: on an async executor, call it where blocking is
    /// acceptable.
    ///
    /// # Errors
    ///
    /// [`LibraryError::Database`] when SQLite fails and [`LibraryError::Stopped`] when the
    /// library shuts down first.
    pub fn session(&self) -> Result<Session, LibraryError> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.inner
            .jobs
            .send(Request::Session(reply).into())
            .map_err(|_| LibraryError::Stopped)?;
        answer.recv().map_err(|_| LibraryError::Stopped)?
    }

    /// The newest snapshot, and a way to wait for the next one.
    #[must_use]
    pub fn snapshot(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.inner.snapshot.clone()
    }
}

/// The writer's inbox: jobs in the order they were sent, with those that waited for a running
/// scan in front.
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

    /// Answers every waiting scan of `folder`, or of a directory in it, as stopped. Every such
    /// scan sent before the request being done has been taken from the channel by then.
    pub(crate) fn stop_scans_within(&mut self, folder: &Path) {
        for job in std::mem::take(&mut self.pending) {
            match job {
                Job::Scan { root, reply, .. } if resolved(&root).starts_with(folder) => {
                    let report = ScanReport {
                        stopped: true,
                        ..ScanReport::default()
                    };
                    if reply.send(Ok(report)).is_err() {
                        tracing::debug!("nobody was waiting for the scan's report");
                    }
                }
                other => self.pending.push_back(other),
            }
        }
    }

    /// The next job, waiting for one; `None` when every sender is gone.
    pub(crate) fn next(&mut self) -> Option<Job> {
        self.pending
            .pop_front()
            .or_else(|| self.jobs.blocking_recv())
    }

    /// Looks at what is queued for a running scan: a request is handed back to be done now,
    /// another scan waits for this one, a shutdown ends it, and a scan nobody
    /// awaits any more is dropped.
    ///
    /// Every request sent before a shutdown has been handed back by then, so the edits are
    /// stored. The scans still waiting are dropped: they can take long, and nobody is left to want
    /// them.
    pub(crate) fn look(&mut self, reply: &scan::Reply) -> scan::Control {
        while let Ok(job) = self.jobs.try_recv() {
            match job {
                Job::Shutdown => {
                    self.pending.clear();
                    self.pending.push_back(Job::Shutdown);
                    return scan::Control::Stop;
                }
                Job::Request(request) => return scan::Control::Serve(request),
                waits @ Job::Scan { .. } => self.pending.push_back(waits),
            }
        }
        if reply.is_closed() {
            scan::Control::Abandon
        } else {
            scan::Control::Continue
        }
    }
}

/// What the writer works with beside its store.
pub(crate) struct Writer {
    pub(crate) queue: Queue,
    pub(crate) watcher: Watcher,
    pub(crate) notify: Notify,
    pub(crate) adds: Adds,
}

/// Tells the apply thread how storing what it moved went.
fn answer_move(
    store: &Store,
    result: rusqlite::Result<bool>,
    done: oneshot::Sender<Result<bool, LibraryError>>,
) {
    if done
        .send(result.map_err(|source| store.error(source)))
        .is_err()
    {
        tracing::debug!("nobody was waiting for what was moved");
    }
}

fn write(mut store: Store, mut writer: Writer) {
    while let Some(job) = writer.queue.next() {
        let published = store.published();
        match job {
            Job::Shutdown => break,
            Job::Scan {
                root,
                reply,
                origin,
            } => {
                scan::run(&mut store, &root, reply, origin, &mut writer);
                if store.published() != published {
                    (writer.notify)(LibraryEvent::Changed);
                }
            }
            // No scan is running: only the adds have older reads waiting to be stored.
            Job::Request(request) => {
                serve(&mut store, request, &mut writer);
            }
        }
    }
    // The watcher may be waiting for an answer from a job still in the queue: dropping the queue
    // drops the job and its reply, which lets the watcher stop.
    let Writer {
        queue,
        watcher,
        adds,
        ..
    } = writer;
    // The adds are told first, so that they read no further file, and joined once the queue is
    // gone: one may be waiting for an answer from it.
    adds.stop();
    drop(queue);
    drop(watcher);
    adds.join();
}

/// What a request did to files that a running scan or an add may have read before it, and that
/// have no row to show it.
#[derive(Debug)]
pub(crate) enum Overtaken {
    Nothing,
    /// What was read back of written files that have no row.
    Written(Vec<Rewrite>),
    /// A file or folder that aeri moved.
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    /// Files that aeri moved to the Trash.
    Trashed(Vec<PathBuf>),
    /// A folder that is no longer in the library.
    Removed(PathBuf),
}

/// Does one request, and tells the adds what it did to files.
pub(crate) fn serve(store: &mut Store, request: Request, writer: &mut Writer) -> Overtaken {
    let overtaken = handle(store, request, writer);
    writer.adds.hear(&overtaken);
    overtaken
}

fn handle(store: &mut Store, request: Request, writer: &mut Writer) -> Overtaken {
    let notify = &Arc::clone(&writer.notify);
    let adds = &mut writer.adds;
    let published = store.published();
    let changed = |store: &Store| {
        if store.published() != published {
            notify(LibraryEvent::Changed);
        }
    };
    match request {
        Request::Reconnect { old, new, reply } => {
            let result = reconnect::run(store, &old, &new, notify);
            changed(store);
            // After the events, so that the owner has them before the caller has its answer.
            if reply.send(result).is_err() {
                tracing::debug!("nobody was waiting for the reconnect");
            }
        }
        Request::Doubtful { reply } => {
            let result = doubtful::find(store).map_err(|source| store.error(source));
            if reply.send(result).is_err() {
                tracing::debug!("nobody was waiting for the doubtful matches");
            }
        }
        Request::Dismiss { paths, reply } => {
            let result = doubtful::dismiss(&mut store.connection, &paths)
                .map_err(|source| store.error(source));
            if reply.send(result).is_err() {
                tracing::debug!("nobody was waiting for the dismissed matches");
            }
        }
        Request::Accept { matches, reply } => {
            let result =
                doubtful::accept(store, &matches, notify).map_err(|source| store.error(source));
            changed(store);
            // After the events, so that the owner has them before the caller has its answer.
            if reply.send(result).is_err() {
                tracing::debug!("nobody was waiting for the accepted matches");
            }
        }
        Request::Tracks {
            paths,
            given_up,
            reply,
        } => adds.start(paths, given_up, reply),
        Request::Add(step) => tracks::step(store, step, adds, notify),
        Request::Recheck => recheck(store, adds),
        Request::Edits(edits) => {
            store_edits(store, &edits);
            changed(store);
        }
        Request::Settled { done } => {
            if done.send(()).is_err() {
                tracing::debug!("nobody was waiting for the edits");
            }
        }
        // Returns what it took away, for the scans and the adds to hear of.
        Request::RemoveFolder { folder, reply } => return removal(store, &folder, reply, writer),
        Request::Moved { from, to, done } => {
            let result = reconnect::moved(store, &from, &to, notify);
            answer_move(store, result, done);
            return Overtaken::Moved { from, to };
        }
        Request::FolderMoved { from, to, done } => {
            let result = reconnect::folder_moved(store, &from, &to, notify);
            answer_move(store, result, done);
            return Overtaken::Moved { from, to };
        }
        Request::Trashed { paths, done } => {
            let result = reconnect::trashed(store, &paths, notify);
            changed(store);
            if done
                .send(result.map_err(|source| store.error(source)))
                .is_err()
            {
                tracing::debug!("nobody was waiting for the trashed files");
            }
            return Overtaken::Trashed(paths);
        }
        Request::Publish { done } => {
            if let Err(source) = store.publish() {
                tracing::warn!(error = %store.error(source), "the moved files were not published");
            }
            changed(store);
            if done.send(()).is_err() {
                tracing::debug!("nobody was waiting for the moved files");
            }
        }
        Request::Rewritten { rewrites, done } => {
            let unstored = scan::store_rewrites(store, rewrites).unwrap_or_else(|source| {
                tracing::warn!(error = %store.error(source), "the written files were not stored; a rescan reads them");
                Vec::new()
            });
            changed(store);
            if done.send(()).is_err() {
                tracing::debug!("nobody was waiting for the written files");
            }
            return Overtaken::Written(unstored);
        }
        Request::Folders { reply } => send_folders(store, &reply),
        Request::Session(reply) => send_session(store, &reply),
    }
    Overtaken::Nothing
}

/// Starts looking at the files outside every folder that are in the library.
fn recheck(store: &Store, adds: &mut Adds) {
    match store.outside() {
        Ok(files) => adds.recheck(files),
        Err(source) => {
            let error = store.error(source);
            tracing::warn!(%error, "the files outside the folders are not looked at");
        }
    }
}

/// Removes the folder that `named` names, sees to it that nothing scans or watches it any more,
/// and answers `reply`. Returns what it did to the scans and the adds.
fn removal(
    store: &mut Store,
    named: &Path,
    reply: oneshot::Sender<Result<(), LibraryError>>,
    writer: &mut Writer,
) -> Overtaken {
    let (result, overtaken) = match remove_folder(store, named) {
        Ok(removed) => {
            writer.watcher.remove(&removed);
            writer.queue.stop_scans_within(&removed);
            (writer.notify)(LibraryEvent::Changed);
            (Ok(()), Overtaken::Removed(removed))
        }
        Err(error) => (Err(error), Overtaken::Nothing),
    };
    // After the event, so that the owner has it before the caller has its answer.
    if reply.send(result).is_err() {
        tracing::debug!("nobody was waiting for the removed folder");
    }
    overtaken
}

/// Takes the library folder that `named` names out of the library, publishes what is left, and
/// returns the folder as it was stored.
fn remove_folder(store: &mut Store, named: &Path) -> Result<PathBuf, LibraryError> {
    let folders = store.roots().map_err(|source| store.error(source))?;
    let absolute = std::path::absolute(named).unwrap_or_else(|_| named.to_owned());
    // As it is spelled first: a folder that is gone, or on a disk that is not there, is named so.
    let find = |path: &Path| folders.iter().find(|folder| *folder == path).cloned();
    let folder = find(&absolute)
        .or_else(|| find(&resolved(&absolute)))
        .ok_or_else(|| LibraryError::NotAFolder {
            path: named.to_owned(),
        })?;
    store
        .unroot(&folder)
        .map_err(|source| store.error(source))?;
    // It is removed from here on: an error of the publishing must not say otherwise.
    if let Err(source) = store.publish() {
        tracing::warn!(error = %store.error(source), "the folder is removed but not shown yet");
    }
    Ok(folder)
}

/// Stores changes to what the player keeps, and shows what they did. A failure is logged: nobody
/// waits for an answer.
fn store_edits(store: &mut Store, edits: &[Edit]) {
    let mut rehold = false;
    for edit in edits {
        match session::apply(store, edit) {
            Err(source) => {
                tracing::warn!(error = %store.error(source), ?edit, "a change to the stored player state was not written");
            }
            Ok(played) => {
                rehold |= edit.changes_what_is_held();
                if let Some(track) = played
                    && let Err(source) = store.played(track)
                {
                    tracing::warn!(error = %store.error(source), ?edit, "a play is stored but not shown yet; its count shows at the next change");
                }
            }
        }
    }
    if rehold && let Err(source) = store.rehold() {
        tracing::warn!(error = %store.error(source), "the tracks the playlists hold are not shown yet");
    }
}

/// Loads what the player keeps across restarts, and sends it.
fn send_session(store: &mut Store, reply: &std::sync::mpsc::Sender<Result<Session, LibraryError>>) {
    let result = session::load(store).map_err(|source| store.error(source));
    if reply.send(result).is_err() {
        tracing::debug!("nobody was waiting for the session");
    }
}

/// Answers a check of the files with what it starts from.
fn send_folders(store: &Store, reply: &std::sync::mpsc::Sender<Result<Folders, LibraryError>>) {
    let result = store.folders().map_err(|source| store.error(source));
    if reply.send(result).is_err() {
        tracing::debug!("nobody was waiting for the folders");
    }
}

#[cfg(test)]
mod tests;
