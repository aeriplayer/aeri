//! Resolving paths to tracks, reading the files the library has not read.
//!
//! Each add has a thread, `aeri-library-add`, and reads on a pool of its own. It asks the writer
//! for the rows of its paths ([`Step::Look`]), reads what needs reading, and hands that to the
//! writer to store a part at a time ([`Step::Store`]), which stores it by the rule a scan keeps:
//! an older read never replaces a newer one. A file aeri moved before the add could read it is
//! read again where it is. The writer does other jobs between two parts. Once all are stored, it
//! reconnects what has moved and answers ([`Step::Finish`]).
//!
//! Nothing is stored for an add until all of its files are read, so one that is given up, or that
//! the library drops, while it reads leaves nothing behind. The writer looks for a give-up before
//! each part and before the last step. What an add has stored by the time it is given up, or
//! dropped, stays.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::num::NonZeroUsize;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::thread::{self, JoinHandle};

use aeri_core::{Moves, Source, Stopper, Track, caught};
use rayon::prelude::{
    IntoParallelRefIterator as _, IntoParallelRefMutIterator as _, ParallelIterator as _,
};
use rayon::{ThreadPool, ThreadPoolBuilder};
use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot};

use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::{Job, LibraryEvent, Notify, Overtaken, Request};
use crate::read::{self, TrackRead};
use crate::reconnect::{self, matching};
use crate::scan::{
    self, CHUNK, Found, Known, KnownFiles, Meanwhile, Opened, Planned, Rechecked, Statements,
};
use crate::session;
use crate::store::Store;

/// Where the answer goes: `None` when the add was given up before it finished. The parts it had
/// stored by then stay.
pub(crate) type Reply = oneshot::Sender<Result<Option<Vec<Arc<Track>>>, LibraryError>>;

/// Where the writer answers a step of an add.
type Answer<T> = oneshot::Sender<Result<T, LibraryError>>;

/// What an add asks of the writer.
#[derive(Debug)]
pub(crate) enum Step {
    /// What the library knows of these paths, resolved. From here on the add is told what aeri
    /// does to files.
    Look {
        add: u64,
        paths: Vec<PathBuf>,
        answer: Answer<Lookup>,
    },
    /// Stores what was read of one part of the files.
    Store {
        add: u64,
        files: Vec<AddedFile>,
        progress: Progress,
        answer: Answer<Stored>,
    },
    /// Stores what a recheck read of some of the files outside every folder.
    Recheck {
        add: u64,
        part: Rechecked,
        answer: Answer<()>,
    },
    /// Every part is stored: reconnects what has moved, and gives a track for each file.
    Finish {
        add: u64,
        progress: Progress,
        answer: Answer<Option<Vec<Arc<Track>>>>,
    },
}

/// The writer's answer to [`Step::Look`].
#[derive(Debug)]
pub(crate) struct Lookup {
    /// Each file once.
    files: Vec<AddedFile>,
    /// For each path asked for, in order, which of `files` it is.
    order: Vec<usize>,
}

/// The writer's answer to [`Step::Store`].
#[derive(Debug)]
pub(crate) enum Stored {
    /// The part is stored.
    Part(Progress),
    /// Nothing of the part is stored: some of its files moved before they could be read, and are
    /// to be read first.
    Again {
        files: Vec<AddedFile>,
        progress: Progress,
    },
    /// Nothing of the part is stored: the add was given up.
    GivenUp,
}

/// What the parts of an add have stored so far. It goes to the writer with each step and comes
/// back with the answer.
#[derive(Debug, Default)]
pub(crate) struct Progress {
    /// Each file stored, in order.
    placed: Vec<Placed>,
    /// Whether a part wrote what a snapshot shows.
    changed: bool,
}

/// A file of an add whose part is stored. Its row is looked up again by its path at the end,
/// since other jobs run between parts and can move the track or join its row to another.
#[derive(Debug)]
struct Placed {
    path: PathBuf,
    /// How many moves the add had heard of when it was stored.
    since: usize,
    /// Whether the add found a file there.
    there: bool,
    /// The row the add made for it, if it made one: by the end, another may be at its path.
    added: Option<i64>,
}

/// One file of an add.
#[derive(Debug)]
pub(crate) struct AddedFile {
    path: PathBuf,
    /// The row at `path` when the writer looked.
    row: Option<Known>,
    /// How many moves the add had heard of by then: only later ones can have moved the file.
    since: usize,
    content: Content,
}

#[derive(Debug)]
enum Content {
    Unread,
    Read {
        /// What to write, or `None` when the row is right as it is, or there is no file. Boxed,
        /// so that a file yet to be read does not take the room of its tags.
        found: Option<Box<Found>>,
        /// The file `found` was read from, where it was read whole.
        opened: Option<Opened>,
        /// Whether there was a file.
        there: bool,
    },
}

/// The writer's side of the adds under way.
pub(crate) struct Adds {
    writer: mpsc::WeakUnboundedSender<Job>,
    /// Set when the library closes: no add reads a further file.
    halt: Stopper,
    running: HashMap<u64, Adding>,
    next: u64,
}

struct Adding {
    thread: JoinHandle<()>,
    /// Set by who asked for the add, who no longer wants it.
    given_up: Stopper,
    /// From the add's look at the rows until it ends.
    meanwhile: Option<Meanwhile>,
}

impl Adds {
    pub(crate) fn new(writer: mpsc::WeakUnboundedSender<Job>) -> Self {
        Self {
            writer,
            halt: Stopper::default(),
            running: HashMap::new(),
            next: 0,
        }
    }

    /// Starts reading `paths` on a thread that answers `reply`.
    pub(crate) fn start(&mut self, paths: Vec<PathBuf>, given_up: Stopper, reply: Reply) {
        self.running
            .retain(|_, adding| !adding.thread.is_finished());
        // Every handle is gone, so nobody waits for the answer.
        let Some(writer) = self.writer.upgrade() else {
            return;
        };
        self.next += 1;
        let add = self.next;
        let halt = Halt {
            closing: self.halt.clone(),
            given_up: given_up.clone(),
        };
        // Handed over once the thread runs, so that a refused thread leaves `reply` to say so.
        let (hand_over, work) = sync_channel::<(Vec<PathBuf>, Reply)>(1);
        let thread = thread::Builder::new()
            .name("aeri-library-add".into())
            .spawn(move || {
                let Ok((paths, reply)) = work.recv() else {
                    return;
                };
                if let Some(result) = read_and_store(add, &paths, &writer, &halt)
                    && reply.send(result).is_err()
                {
                    tracing::debug!("nobody was waiting for the tracks");
                }
            });
        match thread {
            Ok(thread) => {
                if hand_over.send((paths, reply)).is_err() {
                    tracing::error!("the library add thread ended before it had its files");
                }
                self.running.insert(
                    add,
                    Adding {
                        thread,
                        given_up,
                        meanwhile: None,
                    },
                );
            }
            Err(source) => {
                if reply.send(Err(LibraryError::Spawn(source))).is_err() {
                    tracing::debug!("nobody was waiting for the tracks");
                }
            }
        }
    }

    /// Starts looking at `files`, which have rows, on a thread and a pool as those of an add.
    /// What it finds comes back in [`Step::Recheck`].
    pub(crate) fn recheck(&mut self, files: KnownFiles) {
        self.running
            .retain(|_, adding| !adding.thread.is_finished());
        if files.is_empty() {
            return;
        }
        // Every handle is gone: nobody is left to want it.
        let Some(writer) = self.writer.upgrade() else {
            return;
        };
        self.next += 1;
        let add = self.next;
        let closing = self.halt.clone();
        let thread = thread::Builder::new()
            .name("aeri-library-add".into())
            .spawn(move || recheck(add, &files, &writer, &closing));
        match thread {
            Ok(thread) => {
                self.running.insert(
                    add,
                    Adding {
                        thread,
                        given_up: Stopper::default(),
                        // The rows were looked at just now, on the writer.
                        meanwhile: Some(Meanwhile::default()),
                    },
                );
            }
            Err(error) => {
                tracing::warn!(%error, "the files outside the folders are not looked at");
            }
        }
    }

    /// Whether who asked for the add no longer wants it.
    fn given_up(&self, add: u64) -> bool {
        self.running
            .get(&add)
            .is_some_and(|adding| adding.given_up.stop_requested())
    }

    /// Takes what an add has been told so far, to store by. It is told no more unless this is
    /// given back.
    fn take_meanwhile(&mut self, add: u64) -> Meanwhile {
        self.running
            .get_mut(&add)
            .and_then(|adding| adding.meanwhile.take())
            .unwrap_or_default()
    }

    /// Gives an add with parts still to store what was taken from it.
    fn give_back(&mut self, add: u64, meanwhile: Meanwhile) {
        if let Some(adding) = self.running.get_mut(&add) {
            adding.meanwhile = Some(meanwhile);
        }
    }

    /// Tells every add that has looked at the rows what aeri did to files.
    pub(crate) fn hear(&mut self, overtaken: &Overtaken) {
        for meanwhile in self
            .running
            .values_mut()
            .filter_map(|adding| adding.meanwhile.as_mut())
        {
            meanwhile.hear(overtaken);
        }
    }

    /// Has every add read no further file.
    pub(crate) fn stop(&self) {
        self.halt.stop();
    }

    /// Waits for the adds' threads. The writer's queue must be gone by now, or one could wait on it.
    pub(crate) fn join(self) {
        for adding in self.running.into_values() {
            if adding.thread.join().is_err() {
                tracing::error!("a library add thread panicked");
            }
        }
    }
}

/// What has an add read no further file.
struct Halt {
    closing: Stopper,
    given_up: Stopper,
}

impl Halt {
    fn requested(&self) -> bool {
        self.closing.stop_requested() || self.given_up.stop_requested()
    }
}

/// An add's thread. `None` when the library closes first.
fn read_and_store(
    add: u64,
    paths: &[PathBuf],
    writer: &mpsc::UnboundedSender<Job>,
    halt: &Halt,
) -> Option<Result<Option<Vec<Arc<Track>>>, LibraryError>> {
    let pool = match pool_for(paths.len()) {
        Ok(pool) => pool,
        Err(error) => return Some(Err(LibraryError::Spawn(io::Error::other(error)))),
    };
    let named: Option<Vec<PathBuf>> = pool.install(|| {
        paths
            .par_iter()
            .map(|path| (!halt.requested()).then(|| resolved(path)))
            .collect()
    });
    let Some(named) = named else {
        return Some(Ok(None));
    };
    let lookup = ask(writer, |answer| Step::Look {
        add,
        paths: named,
        answer,
    })?;
    let Lookup { mut files, order } = match lookup {
        Ok(lookup) => lookup,
        Err(error) => return Some(Err(error)),
    };
    if read_files(&pool, &mut files, || halt.requested()).is_none() {
        return Some(Ok(None));
    }
    let mut progress = Progress::default();
    let mut rest = files.into_iter();
    loop {
        let mut part: Vec<AddedFile> = rest.by_ref().take(CHUNK).collect();
        if part.is_empty() {
            break;
        }
        progress = loop {
            let stored = ask(writer, |answer| Step::Store {
                add,
                files: part,
                progress,
                answer,
            })?;
            match stored {
                Ok(Stored::Part(progress)) => {
                    #[cfg(test)]
                    if let Some(placed) = progress.placed.last() {
                        crate::testing::part_stored(&placed.path);
                    }
                    break progress;
                }
                Ok(Stored::Again {
                    files,
                    progress: so_far,
                }) => {
                    (part, progress) = (files, so_far);
                    // Cut short or not: the writer looks for a give-up before it stores.
                    read_files(&pool, &mut part, || halt.requested());
                }
                Ok(Stored::GivenUp) => return Some(Ok(None)),
                Err(error) => return Some(Err(error)),
            }
        };
    }
    let tracks = ask(writer, |answer| Step::Finish {
        add,
        progress,
        answer,
    })?;
    Some(tracks.map(|tracks| {
        tracks.map(|tracks| {
            order
                .into_iter()
                .map(|at| Arc::clone(&tracks[at]))
                .collect()
        })
    }))
}

/// The thread of a recheck: reads `files` a part at a time, until the library closes.
fn recheck(add: u64, files: &KnownFiles, writer: &mpsc::UnboundedSender<Job>, closing: &Stopper) {
    let pool = match pool_for(files.len()) {
        Ok(pool) => pool,
        Err(error) => {
            tracing::warn!(%error, "the files outside the folders are not looked at");
            return;
        }
    };
    let paths: Vec<&Path> = files
        .keys()
        .map(|path| Path::new(OsStr::from_bytes(path)))
        .collect();
    for paths in paths.chunks(CHUNK) {
        let part = pool.install(|| {
            paths
                .par_iter()
                .fold(
                    || (Rechecked::default(), Interner::default()),
                    |(mut part, mut interner), path| {
                        if !closing.stop_requested() {
                            part.examine(path, files, &mut interner);
                        }
                        (part, interner)
                    },
                )
                .map(|(part, _)| part)
                .reduce(Rechecked::default, |mut all, part| {
                    all.merge(part);
                    all
                })
        });
        if closing.stop_requested() {
            return;
        }
        match ask(writer, |answer| Step::Recheck { add, part, answer }) {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                tracing::warn!(%error, "what was read outside the folders is not stored");
                return;
            }
            None => return,
        }
    }
}

/// Reads each of `files` that is yet to be read. `None` once `halted`, without reading the rest.
fn read_files(
    pool: &ThreadPool,
    files: &mut [AddedFile],
    halted: impl Fn() -> bool + Sync,
) -> Option<()> {
    pool.install(|| {
        files
            .par_iter_mut()
            .try_for_each_init(Interner::default, |interner, file| {
                if halted() {
                    return None;
                }
                if matches!(file.content, Content::Unread) {
                    file.content = read_file(&file.path, file.row.as_ref(), interner);
                }
                Some(())
            })
    })
}

/// A pool for one add, so that none waits for the files of another, or for the scan.
fn pool_for(files: usize) -> Result<ThreadPool, rayon::ThreadPoolBuildError> {
    let cores = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    ThreadPoolBuilder::new()
        .num_threads(files.clamp(1, cores))
        .thread_name(|index| format!("aeri-library-add-{index}"))
        .build()
}

/// Sends the writer a step and waits for its answer. `None` when the writer has gone.
fn ask<T>(
    writer: &mpsc::UnboundedSender<Job>,
    step: impl FnOnce(Answer<T>) -> Step,
) -> Option<Result<T, LibraryError>> {
    let (answer, answered) = oneshot::channel();
    writer.send(Request::Add(step(answer)).into()).ok()?;
    answered.blocking_recv().ok()
}

/// What there is to store for the file at `path`, whose row is `row`.
fn read_file(path: &Path, row: Option<&Known>, interner: &mut Interner) -> Content {
    let Some((size, mtime_ns)) = scan::stat(path) else {
        return Content::Read {
            found: None,
            opened: None,
            there: false,
        };
    };
    if let Some(row) = row
        && row.was_read
        && row.size == size
        && row.mtime_ns == mtime_ns
    {
        return Content::Read {
            found: row
                .missing
                .then(|| Box::new(Found::Returned { id: row.id })),
            opened: None,
            there: true,
        };
    }
    // A panic costs this file only: the interner's two caches are valid at any length, and the
    // rest is the read's own.
    let read = caught(|| read::read_opened(path, interner))
        .map_err(|reason| format!("aeri or its tag parser panicked: {reason}"))
        .and_then(|read| read.map_err(|error| error.to_string()))
        .and_then(|(read, metadata)| {
            let opened = Opened::of(&metadata).ok_or("its time cannot be held")?;
            Ok((read, opened))
        });
    // The size and time stored with the tags are those of the file they were read from.
    let (read, (size, mtime_ns), opened) = match read {
        Ok((read, opened)) => (read, opened.stamp, Some(opened)),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read the file");
            if let Some(row) = row {
                return Content::Read {
                    found: row.unreadable(size, mtime_ns).map(Box::new),
                    opened: None,
                    there: true,
                };
            }
            let untagged = TrackRead {
                track: Track::new(Source::File(path.to_owned())),
                tags: Box::new([]),
                audio: None,
            };
            (untagged, (size, mtime_ns), None)
        }
    };
    let found = match row {
        Some(row) => Found::Rewritten {
            id: row.id,
            size,
            mtime_ns,
            read,
            was_missing: row.missing,
        },
        None => Found::New {
            path: path.as_os_str().as_bytes().to_vec(),
            size,
            mtime_ns,
            read,
        },
    };
    Content::Read {
        found: Some(Box::new(found)),
        opened,
        there: true,
    }
}

/// `path` as a scan would store it, with its symlinks resolved. For a file that is not there,
/// those of the folders that are; a path none of which can be resolved stays as given.
#[must_use]
pub fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let mut canonical = fs_err::canonicalize(ancestor).ok()?;
            canonical.extend(path.strip_prefix(ancestor).ok()?);
            Some(canonical)
        })
        .unwrap_or_else(|| path.to_owned())
}

/// The writer's side of an add.
pub(crate) fn step(store: &mut Store, step: Step, adds: &mut Adds, notify: &Notify) {
    match step {
        Step::Look { add, paths, answer } => {
            if let Some(adding) = adds.running.get_mut(&add) {
                adding.meanwhile = Some(Meanwhile::default());
            }
            let result = look(store, paths).map_err(|source| store.error(source));
            if answer.send(result).is_err() {
                tracing::debug!("the add had already ended");
            }
        }
        Step::Store {
            add,
            files,
            progress,
            answer,
        } => {
            let earlier = progress.changed;
            let mut meanwhile = adds.take_meanwhile(add);
            // Looked at here, so that the add's one answer says how far it got.
            let result = if adds.given_up(add) {
                Ok(Stored::GivenUp)
            } else {
                keep(store, files, progress, &mut meanwhile).map_err(|source| store.error(source))
            };
            if matches!(result, Ok(Stored::Part(_) | Stored::Again { .. })) {
                adds.give_back(add, meanwhile);
            } else if earlier {
                show_stored(store, notify);
            }
            if answer.send(result).is_err() {
                tracing::debug!("the add had already ended");
            }
        }
        Step::Recheck { add, part, answer } => {
            let published = store.published();
            let mut meanwhile = adds.take_meanwhile(add);
            let result = scan::store_rechecked(store, part, &mut meanwhile, notify)
                .map_err(|source| store.error(source));
            adds.give_back(add, meanwhile);
            if store.published() != published {
                notify(LibraryEvent::Changed);
            }
            if answer.send(result).is_err() {
                tracing::debug!("the recheck had already ended");
            }
        }
        Step::Finish {
            add,
            progress,
            answer,
        } => {
            let meanwhile = adds.take_meanwhile(add);
            let published = store.published();
            let changed = progress.changed;
            let result = if adds.given_up(add) {
                Ok(None)
            } else {
                finish(store, progress, &meanwhile, notify)
                    .map(Some)
                    .map_err(|source| store.error(source))
            };
            if store.published() != published {
                notify(LibraryEvent::Changed);
            } else if changed && !matches!(result, Ok(Some(_))) {
                show_stored(store, notify);
            }
            // After the events, so that the owner has them before the caller has its answer.
            if answer.send(result).is_err() {
                tracing::debug!("the add had already ended");
            }
        }
    }
}

/// Shows the parts an add has stored, when it fails or is given up after them.
fn show_stored(store: &mut Store, notify: &Notify) {
    match store.publish() {
        Ok(()) => notify(LibraryEvent::Changed),
        Err(source) => {
            let error = store.error(source);
            tracing::warn!(%error, "what was added is not shown yet");
        }
    }
}

/// The files `paths` name, each once, with the rows they have.
fn look(store: &Store, mut paths: Vec<PathBuf>) -> rusqlite::Result<Lookup> {
    for path in &mut paths {
        if let Some(to) = since_moved(&store.connection, &store.moves, path)? {
            *path = to;
        }
    }
    let mut rows = scan::Rows::prepare(&store.connection)?;
    let mut index: HashMap<PathBuf, usize> = HashMap::new();
    let mut files = Vec::new();
    let mut order = Vec::with_capacity(paths.len());
    for path in paths {
        let at = if let Some(at) = index.get(&path) {
            *at
        } else {
            let at = files.len();
            files.push(AddedFile {
                row: rows.at(&path)?,
                path: path.clone(),
                since: 0,
                content: Content::Unread,
            });
            index.insert(path, at);
            at
        };
        order.push(at);
    }
    Ok(Lookup { files, order })
}

/// Where the track that was at `path` is now, when it has moved and left no file there.
fn since_moved(
    connection: &Connection,
    moves: &Moves,
    path: &Path,
) -> rusqlite::Result<Option<PathBuf>> {
    Ok(reconnect::moved_to(connection, moves, path)?
        .filter(|_| !path.exists())
        .map(Path::to_owned))
}

/// Stores one part of an add. A file that cannot be read keeps the row it has, as in a scan, or
/// gets one without tags, and one that is not there gets a row marked missing, so that an entry
/// can always point at it.
fn keep(
    store: &mut Store,
    mut files: Vec<AddedFile>,
    mut progress: Progress,
    meanwhile: &mut Meanwhile,
) -> rusqlite::Result<Stored> {
    if unread_moves(store, &mut files, &meanwhile.moves)? {
        return Ok(Stored::Again { files, progress });
    }
    let transaction = scan::writing(&mut store.connection)?;
    let mut stored = Vec::new();
    {
        let mut rows = scan::Rows::prepare(&transaction)?;
        let mut statements = Statements::prepare(&transaction)?;
        for file in files {
            let AddedFile {
                path,
                row,
                since,
                content,
            } = file;
            let (found, opened, there) = match content {
                Content::Read {
                    found,
                    opened,
                    there,
                } => (found, opened, there),
                // Every file was read before this: a row is all one could get without.
                Content::Unread => (None, None, false),
            };
            let moves = meanwhile.moves.get(since..).unwrap_or_default();
            // Where the file is now, which is where its track is: aeri moved it, or its track
            // was reconnected meanwhile.
            let at = scan::followed(&path, opened, moves).unwrap_or_else(|| path.clone());
            let at = since_moved(&transaction, &store.moves, &at)?.unwrap_or(at);
            // A file with no row that aeri has trashed since is gone, whatever was read of it.
            let trashed = row.is_none() && meanwhile.trashed.contains(&at) && !at.exists();
            let newer = if let Some(found) = found.filter(|_| !trashed) {
                let mut planned = Planned {
                    path,
                    row,
                    found: *found,
                    opened,
                    counted: false,
                };
                planned.follow(moves);
                let written = meanwhile.written.remove(&planned.path);
                // Looked up after the writes before it: a move can bring two of an add's files
                // to one path.
                let now = rows.at(&planned.path)?;
                planned.still(now, written)
            } else {
                None
            };
            let mut added = None;
            if let Some(found) = newer {
                let id = statements.store(&found)?;
                added = matches!(found, Found::New { .. }).then_some(id);
                stored.push((found, id));
            } else {
                session::track_row(&transaction, &at)?;
            }
            progress.placed.push(Placed {
                path: at,
                since: meanwhile.moves.len(),
                there,
                added,
            });
        }
    }
    transaction.commit()?;

    for (found, id) in &stored {
        if let Err(error) = scan::remember_one(store, found, *id) {
            store.distrust();
            return Err(error);
        }
    }
    progress.changed |= !stored.is_empty();
    Ok(Stored::Part(progress))
}

/// Reconnects what has moved among the files of an add, by the rules of a scan, and gives a
/// track for each, in order. All parts are stored by now: a match is one to one only among all
/// of them.
fn finish(
    store: &mut Store,
    progress: Progress,
    meanwhile: &Meanwhile,
    notify: &Notify,
) -> rusqlite::Result<Vec<Arc<Track>>> {
    let roots = store.roots()?;
    let transaction = scan::writing(&mut store.connection)?;
    let count = progress.placed.len();
    let mut paths = Vec::with_capacity(count);
    let mut ids = Vec::with_capacity(count);
    let mut arrived = HashSet::new();
    let mut there = HashSet::new();
    for placed in progress.placed {
        let moves = meanwhile.moves.get(placed.since..).unwrap_or_default();
        // The stored row has gone where aeri moved the file, whatever has taken its name since.
        let at = scan::carried(&placed.path, moves);
        let at = since_moved(&transaction, &store.moves, &at)?.unwrap_or(at);
        let id = session::track_row(&transaction, &at)?;
        if placed.added == Some(id) {
            arrived.insert(id);
        }
        if placed.there && !meanwhile.trashed.contains(&at) {
            there.insert(id);
        }
        ids.push(id);
        paths.push(at);
    }
    // A file named before a scan has seen it move is reconnected here, by the same rules.
    let moved = matching::of_files(&transaction, &roots, &ids, &arrived, &there)?;
    transaction.commit()?;

    reconnect::announce(store, &moved, notify)?;
    for track in &moved {
        for id in ids.iter_mut().filter(|id| **id == track.joined) {
            *id = track.id;
        }
    }
    if progress.changed || !moved.is_empty() {
        store.publish()?;
    }

    let mut tracks = Vec::with_capacity(ids.len());
    for (path, id) in paths.into_iter().zip(ids) {
        tracks.push(
            store
                .track(id)?
                .unwrap_or_else(|| Arc::new(Track::new(Source::File(path)))),
        );
    }
    Ok(tracks)
}

/// Turns each file that had no row, and that aeri moved before it could be read, back into one to
/// read where it is now. Whether there is such a file.
fn unread_moves(
    store: &Store,
    files: &mut [AddedFile],
    moves: &[(PathBuf, PathBuf)],
) -> rusqlite::Result<bool> {
    let mut rows = scan::Rows::prepare(&store.connection)?;
    let mut any = false;
    for file in files {
        if file.row.is_some() || !matches!(file.content, Content::Read { opened: None, .. }) {
            continue;
        }
        let since = moves.get(file.since..).unwrap_or_default();
        let Some(path) = scan::followed(&file.path, None, since) else {
            continue;
        };
        *file = AddedFile {
            row: rows.at(&path)?,
            path,
            since: moves.len(),
            content: Content::Unread,
        };
        any = true;
    }
    Ok(any)
}

#[cfg(test)]
mod tests;
