//! Scanning a directory into the library: the walk and the reads on threads of their own, and
//! the writes on the writer.
//!
//! The writer applies each batch in one transaction and publishes a snapshot after it. The channel
//! between them is short, so a fast scanner waits for a slow disk instead of filling memory, and
//! between batches the writer does the [`Request`]s that have arrived, so they wait for a batch
//! and not for the scan. A shutdown or an abandoned scan ends it. Another scan waits until it
//! ends.
//! The scanner looks at the scan's [`Stopper`] between two entries of the listing and between two
//! files, and the writer sets it to end the scanner too. A scan its caller stopped still writes
//! what was read, and marks nothing missing.
//!
//! - A parser that panics on one file makes that file unreadable, and the scan goes on.
//! - A file whose tags were read, and whose size and modification time equal the stored ones, is
//!   never opened. One that could not be read is tried again by every scan, since a change of
//!   permissions or a newer reader alters neither.
//! - A scan adds the files with an audio extension, and looks at every file that has a row,
//!   whatever its name: reading goes by content, so a track can be reconnected or added to a
//!   name the walk would not pick.
//! - The library folders never overlap. A scan of a directory inside one is of that part of it,
//!   and a scan of a directory that holds some takes their place.
//! - Symlinks are not followed. It adds no file below the directory scanned whose name, or the
//!   name of a folder on the way, starts with a dot, because macOS writes `._name.flac` companions with no audio on
//!   exFAT and network volumes.
//! - A walk that could not list a directory marks nothing missing, since its files would look gone.
//! - A library folder that is gone, or empty with rows under it, is not there, as when its disk
//!   is not mounted. A scan in it, or one that would take its place, fails and writes nothing
//!   but that. Those folders are looked at again before anything is marked missing: a scan one
//!   of them has left meanwhile fails the same way, and gives back the folders it replaced.
//! - A scan with nothing to do writes nothing.
//! - A scan that got through the whole tree also reconnects the tracks whose files have moved, as
//!   [`matching`] says which those are.
//! - A file read before aeri knew audio by its identity is read once more for it, and counts as
//!   unchanged.
//! - An older read never replaces a newer one. What was read of a file is stored only if its row
//!   is as it was when the scan looked at the rows: the same path, stamp and state, or still no
//!   row. A row that was never read only holds a place, and is filled in. Any other result is
//!   dropped and its file counts as unchanged, since something stored since knows better. A
//!   track is marked missing only under the same condition.
//! - A file with no row yet has none to show what aeri did with it meanwhile, so the scan is
//!   told: what aeri read back of one it wrote stands in for what the scan read, and one it moved
//!   is stored where it went.
//!
//! The last two rules hold for files being added too, which [`tracks`](crate::tracks) reads, and
//! for the files outside every folder that [`Library::rescan`](crate::Library::rescan) has read
//! there.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::Metadata;
use std::io;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use aeri_core::{Codec, FileStamp, JobKind, Stopper, caught};
use rayon::prelude::{ParallelIterator as _, ParallelSlice as _};
use rusqlite::{
    Connection, OptionalExtension as _, Statement, Transaction, TransactionBehavior, params,
};
use tokio::sync::oneshot;

use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::{Notify, Origin, Overtaken, Request, Writer, serve};
use crate::read::identity::AudioId;
use crate::read::{self, TrackRead};
use crate::reconnect::{self, matching};
use crate::running::Running;
use crate::store::{self, Store};
use crate::tracks::resolved;
use crate::watch::Watcher;

/// What a scan found, counted per file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScanReport {
    /// Files with no row yet, and files marked missing whose file is back.
    pub added: u64,
    /// Files with a row, read again: their size or modification time differs from the stored
    /// ones, or they had never been read.
    pub changed: u64,
    /// Files already read whose size and modification time both equal the stored ones, never
    /// opened, and files whose row changed while the scan ran, which keeps what it has.
    pub unchanged: u64,
    /// Rows newly marked missing: their file was not in the tree.
    pub missing: u64,
    /// Tracks reconnected to the path their file has now. Such a file counts in neither
    /// [`added`](Self::added) nor [`missing`](Self::missing).
    pub moved: u64,
    /// Files that could not be read. One with a row keeps its tags; one that was never read and
    /// is back where it was is counted in `added` too.
    pub unreadable: u64,
    /// Whether the scan was stopped before it had looked at every file. The counts are of what
    /// it did until then, and it marked nothing missing.
    pub stopped: bool,
}

/// What a scan has counted so far, and the rows it added.
#[derive(Default)]
struct Tally {
    report: ScanReport,
    arrived: HashSet<i64>,
    meanwhile: Meanwhile,
}

/// What aeri has done to files since a scan or an add began to read them, which their rows do
/// not all show.
#[derive(Default)]
pub(crate) struct Meanwhile {
    /// What aeri read back of files it wrote while they had no row, each by the path its file
    /// has now: newer than what may have been read of them.
    pub(crate) written: HashMap<PathBuf, Rewrite>,
    /// What aeri has moved, in the order it did.
    pub(crate) moves: Vec<(PathBuf, PathBuf)>,
    /// What aeri has moved to the Trash.
    pub(crate) trashed: HashSet<PathBuf>,
}

impl Meanwhile {
    pub(crate) fn hear(&mut self, overtaken: &Overtaken) {
        match overtaken {
            Overtaken::Nothing | Overtaken::Removed(_) => {}
            Overtaken::Trashed(paths) => self.trashed.extend(paths.iter().cloned()),
            Overtaken::Written(rewrites) => {
                for rewrite in rewrites {
                    if let aeri_core::Source::File(path) = &rewrite.read.track.source {
                        self.written.insert(path.clone(), rewrite.clone());
                    }
                }
            }
            Overtaken::Moved { from, to } => {
                let carried: Vec<(PathBuf, PathBuf)> = self
                    .written
                    .keys()
                    .filter_map(|path| Some((path.clone(), moved_by(path, from, to)?)))
                    .collect();
                for (old, new) in carried {
                    if let Some(rewrite) = self.written.remove(&old) {
                        self.written.insert(new, rewrite);
                    }
                }
                self.moves.push((from.clone(), to.clone()));
            }
        }
    }
}

/// Where moving `from` to `to` took `path`, if it did: the file itself, or one in the folder.
fn moved_by(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let within = path.strip_prefix(from).ok()?;
    // Not `join`, which ends the path of the moved file itself in a separator.
    Some(to.components().chain(within.components()).collect())
}

/// Where a scan's answer goes.
pub(crate) type Reply = oneshot::Sender<Result<ScanReport, LibraryError>>;

/// Files read and compared per message to the writer, and files of an add it stores at a time.
pub(crate) const CHUNK: usize = 256;

/// Messages the scanner may have queued before it waits for the writer.
const IN_FLIGHT: usize = 2;

/// How often the writer looks at its own queue while it waits for the scanner, and so the
/// longest a request waits for a scanner that is slow.
const LOOK_UP_EVERY: Duration = Duration::from_millis(10);

/// A row as the database held it when it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Known {
    pub(crate) id: i64,
    pub(crate) size: i64,
    pub(crate) mtime_ns: i64,
    /// Whether the tags came from the file: a row can hold its size and time without that.
    pub(crate) was_read: bool,
    /// Whether it was read without its audio's identity being taken.
    pub(crate) unidentified: bool,
    pub(crate) missing: bool,
}

impl Known {
    /// What to write when the file at this row's path, now of this size and time, cannot be read.
    /// The row keeps its tags, and one marked missing stays so if the file differs: nothing says
    /// that it is the same track.
    pub(crate) fn unreadable(&self, size: i64, mtime_ns: i64) -> Option<Found> {
        (self.missing && self.size == size && self.mtime_ns == mtime_ns)
            .then_some(Found::Returned { id: self.id })
    }
}

pub(crate) type KnownFiles = HashMap<Vec<u8>, Known>;

/// What the scanner tells the writer.
enum Message {
    /// The folder is listed, and holds this many files to look at.
    Listed(u64),
    Batch(Batch),
    Finished(Finished),
    /// The scanner was asked to stop, and has sent all that it read.
    Stopped,
}

#[derive(Debug, Default)]
struct Batch {
    /// The files looked at: the counts beside it overlap, so they do not add up to this.
    examined: u64,
    files: Vec<Planned>,
    unchanged: u64,
    unreadable: u64,
}

/// A file the writer has something to do for.
#[derive(Debug)]
pub(crate) enum Found {
    New {
        path: Vec<u8>,
        size: i64,
        mtime_ns: i64,
        read: TrackRead,
    },
    Rewritten {
        id: i64,
        size: i64,
        mtime_ns: i64,
        read: TrackRead,
        was_missing: bool,
    },
    Returned {
        id: i64,
    },
    /// A file that is as it was, read for its audio's identity.
    Identified {
        id: i64,
        audio: Option<AudioId>,
    },
}

/// Something to write for a file, and what it was planned from.
#[derive(Debug)]
pub(crate) struct Planned {
    pub(crate) path: PathBuf,
    /// The row at `path` when the scan or the add looked, if there was one.
    pub(crate) row: Option<Known>,
    pub(crate) found: Found,
    /// The file `found` was read from, where it was read whole.
    pub(crate) opened: Option<Opened>,
    /// Whether the batch already counts this file, as unchanged or unreadable.
    pub(crate) counted: bool,
}

/// What was found of some of the files outside every folder, which no walk lists.
#[derive(Debug, Default)]
pub(crate) struct Rechecked {
    batch: Batch,
    /// Rows whose files are gone from a folder that is there.
    gone: Vec<(PathBuf, Known)>,
}

impl Rechecked {
    /// Looks at the file of `row`, which is at `path`, by the rules of a scan.
    pub(crate) fn examine(&mut self, path: &Path, known: &KnownFiles, interner: &mut Interner) {
        let Some(row) = known.get(path.as_os_str().as_bytes()) else {
            return;
        };
        let gone = match fs_err::metadata(path) {
            Ok(metadata) => !metadata.is_file(),
            Err(error) => matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ),
        };
        if !gone {
            examine(path, known, interner, &mut self.batch);
        } else if path
            .parent()
            // A folder that is gone or empty may be a disk that is not there.
            .is_some_and(|folder| holds_anything(folder).unwrap_or(false))
        {
            self.gone.push((path.to_owned(), *row));
        }
    }
}

/// Stores what was found of files outside every folder, by the rules of a scan: what is not
/// older than what is stored, and then that files are gone, reconnecting those the library has
/// a copy of.
pub(crate) fn store_rechecked(
    store: &mut Store,
    part: Rechecked,
    notify: &Notify,
) -> rusqlite::Result<()> {
    // Every file has a row, so the row alone says whether aeri did something to it meanwhile.
    apply(store, part.batch, &mut Tally::default())?;

    let roots = store.roots()?;
    let transaction = writing(&mut store.connection)?;
    let mut vanished = BTreeSet::new();
    {
        let mut rows = Rows::prepare(&transaction)?;
        for (path, row) in &part.gone {
            if !row.missing && rows.at(path)? == Some(*row) {
                transaction.execute("UPDATE track SET missing = 1 WHERE id = ?1", [row.id])?;
                vanished.insert(row.id);
            }
        }
    }
    if vanished.is_empty() {
        return Ok(());
    }
    let moved = matching::of_trashed(&transaction, &roots, &vanished)?;
    transaction.commit()?;
    for id in &vanished {
        store.gone(*id);
    }
    reconnect::announce(store, &moved, notify)?;
    store.publish()
}

struct Finished {
    /// Rows under the root that the walk did not see.
    unseen: Vec<(PathBuf, Known)>,
    /// Whether the walk could read the whole tree.
    complete: bool,
}

/// The writer's own queue says what a running scan should do.
#[derive(Debug)]
pub(crate) enum Control {
    Continue,
    /// A request to do before the next batch.
    Serve(Request),
    /// Nobody waits for the answer any more: end the scan, keep serving.
    Abandon,
    /// The library is shutting down.
    Stop,
}

/// Scans `root` and answers `reply`; the writer's side of a scan.
pub(crate) fn run(
    store: &mut Store,
    root: &Path,
    reply: Reply,
    origin: Origin,
    writer: &mut Writer,
) {
    let result = match origin {
        Origin::Caller(stopper) => scan(store, root, &reply, Some(stopper), writer),
        Origin::Rescan => match store.roots() {
            Ok(folders) if folders.iter().any(|folder| root.starts_with(folder)) => {
                scan(store, root, &reply, None, writer)
            }
            // Removed while the rescan waited.
            Ok(_) => Some(Ok(ScanReport::default())),
            Err(source) => Some(Err(store.error(source))),
        },
    };
    if let Some(result) = result
        && reply.send(result).is_err()
    {
        tracing::debug!("nobody was waiting for the scan's report");
    }
}

fn scan(
    store: &mut Store,
    root: &Path,
    reply: &Reply,
    stopper: Option<Stopper>,
    writer: &mut Writer,
) -> Option<Result<ScanReport, LibraryError>> {
    let canonical = match look_for(store, root) {
        Ok(path) => path,
        Err(error) => return Some(Err(error)),
    };
    let halt_is_callers = stopper.is_some();
    // What ends the scanner. A rescan nobody asked for has one too, which only the writer holds.
    let halt = stopper.clone().unwrap_or_default();
    let notify = Arc::clone(&writer.notify);
    let mut running = Running::start(
        &notify,
        JobKind::Scan {
            root: canonical.clone(),
        },
        None,
        stopper,
    );
    // Listed first: on Linux, watching a folder walks its whole tree.
    let entered = enter(store, &canonical, &mut writer.watcher, halt_is_callers);
    let Entered {
        folder,
        replaced,
        known,
    } = match entered {
        Ok(entered) => entered,
        Err(source) => return Some(Err(LibraryError::database(&canonical, source))),
    };
    let added = replaced.is_some();
    let published = store.published();

    let (sender, receiver) = sync_channel(IN_FLIGHT);
    let walker = canonical.clone();
    let scanner_halt = halt.clone();
    let scanner = match thread::Builder::new()
        .name("aeri-library-scan".into())
        .spawn(move || {
            if scan_tree(&walker, &known, &scanner_halt, &sender).is_err() {
                tracing::debug!("the writer left the scan before it finished");
            }
        }) {
        Ok(scanner) => scanner,
        Err(source) => return Some(Err(LibraryError::Spawn(source))),
    };

    let mut tally = Tally::default();
    // Whether the folder being scanned has left the library, which ends the scan as stopped.
    let mut removed = false;
    let outcome = loop {
        match writer.queue.look(reply) {
            Control::Continue => {}
            Control::Serve(request) => {
                let overtaken = serve(store, request, writer);
                if let Overtaken::Removed(folder) = &overtaken
                    && canonical.starts_with(folder)
                {
                    removed = true;
                    halt.stop();
                }
                tally.meanwhile.hear(&overtaken);
                continue;
            }
            Control::Abandon => break None,
            Control::Stop => break Some(Err(LibraryError::Stopped)),
        }
        match receiver.recv_timeout(LOOK_UP_EVERY) {
            Ok(Message::Listed(total)) => running.has_total(total),
            Ok(Message::Batch(batch)) => {
                let examined = batch.examined;
                if let Err(source) = apply(store, batch, &mut tally) {
                    break Some(Err(LibraryError::database(&canonical, source)));
                }
                running.advance(examined);
            }
            // The scanner may have got to its end before it saw that it should stop.
            Ok(Message::Finished(finished)) if !removed => {
                let there = look_again(store, &folder, replaced.as_deref(), &mut writer.watcher);
                break Some(there.and_then(|()| {
                    finish(store, &canonical, &finished, &writer.notify, &mut tally)
                }));
            }
            Ok(Message::Finished(_) | Message::Stopped) => {
                tally.report.stopped = true;
                break Some(Ok(tally.report));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Some(Err(LibraryError::Stopped)),
        }
    };
    // A scan that did not get to its answer may leave the scanner listing. One that did is left
    // alone, so that its stopper says only what was asked of it.
    if !matches!(outcome, Some(Ok(_))) {
        halt.stop();
    }
    drop(receiver);
    if scanner.join().is_err() {
        tracing::error!("the library scan thread panicked");
    }
    // A folder that left the library has nothing to record.
    let folder = (!removed).then_some(folder.as_path());
    if let Err(source) = settle(store, folder, added, published, outcome.as_ref()) {
        return Some(Err(LibraryError::database(&canonical, source)));
    }
    if let Some(Ok(done)) = &outcome {
        tracing::info!(report = ?done, root = %canonical.display(), "scan finished");
    }
    outcome
}

/// Records and shows what a scan that has ended says of `folder`, the library folder it was in.
fn settle(
    store: &mut Store,
    folder: Option<&Path>,
    added: bool,
    published: u64,
    outcome: Option<&Result<ScanReport, LibraryError>>,
) -> rusqlite::Result<()> {
    // A stopped scan says nothing about whether the folder is there.
    if let Some(folder) = folder
        && matches!(outcome, Some(Ok(report)) if !report.stopped)
    {
        store.set_absent(folder, false)?;
    }
    // A new root shows in the snapshot even when the scan found nothing to publish.
    if added && store.published() == published {
        store.publish()?;
    }
    Ok(())
}

/// Fails when a library folder that a scan of `root` is in, or would take the place of, is not
/// there, or `root` itself when it is in none. A disk that is not mounted leaves no folder, or an
/// empty one: its tracks are not to be marked missing, and an empty directory that had tracks is
/// not taken for a new folder. Otherwise returns `root` resolved.
fn look_for(store: &mut Store, root: &Path) -> Result<PathBuf, LibraryError> {
    let named = resolved(&std::path::absolute(root).unwrap_or_else(|_| root.to_owned()));
    let folders = store.roots().map_err(|source| store.error(source))?;
    if let Some(folder) = folders.iter().find(|folder| named.starts_with(folder)) {
        require_there(store, std::slice::from_ref(folder))?;
        return resolve(root);
    }
    if is_gone(&store.connection, &named, false).map_err(|source| store.error(source))? {
        return Err(LibraryError::NotThere { path: named });
    }
    let canonical = resolve(root)?;
    let inside: Vec<PathBuf> = folders
        .into_iter()
        .filter(|folder| folder.starts_with(&canonical))
        .collect();
    require_there(store, &inside)?;
    Ok(canonical)
}

/// Fails when one of the library folders `folders` is not there, naming the first, and records
/// that of each that is not.
fn require_there(store: &mut Store, folders: &[PathBuf]) -> Result<(), LibraryError> {
    let gone = gone_of(&store.connection, folders).map_err(|source| store.error(source))?;
    record_absent(store, &gone)
}

/// Asks of a scan that has got to its end what [`look_for`] asked before it: whether `folder`,
/// the library folder it was in, and those it `replaced` to become one are still there. A disk
/// that went meanwhile was listed as an empty folder. If one is not there, the library folders
/// are as they were before the scan.
fn look_again(
    store: &mut Store,
    folder: &Path,
    replaced: Option<&[Replaced]>,
    watcher: &mut Watcher,
) -> Result<(), LibraryError> {
    let folders: Vec<PathBuf> = std::iter::once(folder)
        .chain(replaced.into_iter().flatten().map(|old| old.path.as_path()))
        .map(Path::to_owned)
        .collect();
    let gone = gone_of(&store.connection, &folders).map_err(|source| store.error(source))?;
    if !gone.is_empty()
        && let Some(replaced) = replaced
    {
        unplace(store, folder, replaced, watcher).map_err(|source| store.error(source))?;
    }
    record_absent(store, &gone)
}

fn gone_of(connection: &Connection, folders: &[PathBuf]) -> rusqlite::Result<Vec<PathBuf>> {
    let mut gone = Vec::new();
    for folder in folders {
        if is_gone(connection, folder, true)? {
            gone.push(folder.clone());
        }
    }
    Ok(gone)
}

/// Records that the folders `gone` are not there, and fails naming the first, if there is one.
fn record_absent(store: &mut Store, gone: &[PathBuf]) -> Result<(), LibraryError> {
    let roots = store.roots().map_err(|source| store.error(source))?;
    // A folder the scan had only just added is a library folder no longer.
    for folder in gone.iter().filter(|folder| roots.contains(folder)) {
        store
            .set_absent(folder, true)
            .map_err(|source| store.error(source))?;
    }
    gone.first().map_or(Ok(()), |path| {
        Err(LibraryError::NotThere { path: path.clone() })
    })
}

/// Whether `place` is not there: gone, or empty with rows under it. A library folder (`rooted`)
/// that is gone is not there whether or not it has rows.
fn is_gone(connection: &Connection, place: &Path, rooted: bool) -> rusqlite::Result<bool> {
    match holds_anything(place) {
        Ok(false) => knows_tracks_under(connection, place),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(rooted || knows_tracks_under(connection, place)?)
        }
        // It is there, whatever else is wrong with it: the walk says what.
        Ok(true) | Err(_) => Ok(false),
    }
}

/// Whether any row, of a file that is there or not, is of a file under `folder`.
fn knows_tracks_under(connection: &Connection, folder: &Path) -> rusqlite::Result<bool> {
    let [from, until] = under(folder);
    connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM track WHERE path >= ?1 AND path < ?2)",
        [from, until],
        |row| row.get(0),
    )
}

/// The directory as the library knows it: resolved, so two spellings are one directory.
fn resolve(root: &Path) -> Result<PathBuf, LibraryError> {
    let root_error = |source| LibraryError::Root {
        path: root.to_owned(),
        source,
    };
    let canonical = fs_err::canonicalize(root).map_err(root_error)?;
    if !fs_err::metadata(&canonical).map_err(root_error)?.is_dir() {
        return Err(root_error(io::ErrorKind::NotADirectory.into()));
    }
    Ok(canonical)
}

/// Where a scanned directory is among the library folders, which never overlap.
enum Place {
    /// It is this folder, or inside it.
    Within(PathBuf),
    /// It is a folder of its own from now on.
    New {
        /// The folders that were inside it.
        replaced: Vec<Replaced>,
    },
}

/// A library folder that another has taken the place of.
struct Replaced {
    /// Its row, which says where it comes in the order of the folders.
    id: i64,
    path: PathBuf,
}

/// Makes `scanned` a library folder, in place of those inside it, unless it is in one already.
fn place(connection: &mut Connection, scanned: &Path) -> rusqlite::Result<Place> {
    let mut folders = store::folders(connection)?;
    if let Some(folder) = folders.iter().find(|folder| scanned.starts_with(folder)) {
        return Ok(Place::Within(folder.clone()));
    }
    folders.retain(|folder| folder.starts_with(scanned));
    let transaction = writing(connection)?;
    let mut replaced = Vec::with_capacity(folders.len());
    for path in folders {
        let id = transaction.query_row(
            "DELETE FROM root WHERE path = ?1 RETURNING id",
            [path.as_os_str().as_bytes()],
            |row| row.get(0),
        )?;
        replaced.push(Replaced { id, path });
    }
    transaction.execute(
        "INSERT INTO root (path) VALUES (?1)",
        [scanned.as_os_str().as_bytes()],
    )?;
    transaction.commit()?;
    Ok(Place::New { replaced })
}

/// Undoes a [`place`] that made `scanned` a folder: those it `replaced` are library folders
/// again, in place of it. The rows the scan added stay.
fn unplace(
    store: &mut Store,
    scanned: &Path,
    replaced: &[Replaced],
    watcher: &mut Watcher,
) -> rusqlite::Result<()> {
    let transaction = writing(&mut store.connection)?;
    transaction.execute(
        "DELETE FROM root WHERE path = ?1",
        [scanned.as_os_str().as_bytes()],
    )?;
    for folder in replaced {
        transaction.execute(
            "INSERT INTO root (id, path) VALUES (?1, ?2)",
            params![folder.id, folder.path.as_os_str().as_bytes()],
        )?;
    }
    transaction.commit()?;
    // First, as in `enter`.
    watcher.remove(scanned);
    for folder in replaced {
        watcher.add(&folder.path);
    }
    store.distrust();
    store.publish()
}

/// A directory taken up for a scan.
struct Entered {
    /// The library folder that is it, or that it is in.
    folder: PathBuf,
    /// The folders it took the place of, if it is a new one.
    replaced: Option<Vec<Replaced>>,
    /// The rows under the directory.
    known: KnownFiles,
}

/// Takes up `scanned` for a scan: makes it a library folder where it is to be one, watches the
/// folder it is in, and reads the rows under it.
///
/// A scan a caller asked for watches the folder anew: the watch there may be of a directory that
/// a disk has since covered or left.
fn enter(
    store: &mut Store,
    scanned: &Path,
    watcher: &mut Watcher,
    asked: bool,
) -> rusqlite::Result<Entered> {
    let (folder, replaced) = match place(&mut store.connection, scanned)? {
        Place::Within(folder) => {
            if asked {
                watcher.refresh(&folder);
            } else {
                watcher.add(&folder);
            }
            (folder, None)
        }
        Place::New { replaced } => {
            store.rooted(scanned);
            // First, since on Linux the watch on a folder is also that on the folders in it.
            for folder in &replaced {
                watcher.remove(&folder.path);
            }
            watcher.add(scanned);
            (scanned.to_owned(), Some(replaced))
        }
    };
    Ok(Entered {
        folder,
        replaced,
        known: rows_under(&store.connection, scanned)?,
    })
}

/// The columns of a [`Known`], after its path.
const ROW: &str = "SELECT path, id, size, mtime_ns, missing, codec IS NOT NULL, \
                   codec IS NOT NULL AND audio IS NULL FROM track";

/// The rows of the files under `root`.
fn rows_under(connection: &Connection, root: &Path) -> rusqlite::Result<KnownFiles> {
    known_files(
        connection,
        &format!("{ROW} WHERE path >= ?1 AND path < ?2"),
        under(root),
    )
}

/// Every row there is.
pub(crate) fn every_row(connection: &Connection) -> rusqlite::Result<KnownFiles> {
    known_files(connection, ROW, [])
}

fn known_files(
    connection: &Connection,
    query: &str,
    values: impl rusqlite::Params,
) -> rusqlite::Result<KnownFiles> {
    let mut statement = connection.prepare(query)?;
    let rows = statement.query_map(values, |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            Known {
                id: row.get(1)?,
                size: row.get(2)?,
                mtime_ns: row.get(3)?,
                missing: row.get::<_, i64>(4)? != 0,
                was_read: row.get(5)?,
                unidentified: row.get(6)?,
            },
        ))
    })?;
    rows.collect()
}

/// The bounds of the paths under `root`. Paths are stored as raw bytes, so what lies under
/// `/music` is what sorts from `/music/` up to, not including, `/music0`: `0` is the byte after
/// `/`.
pub(crate) fn under(root: &Path) -> [Vec<u8>; 2] {
    let bytes = root.as_os_str().as_bytes();
    let base = bytes.strip_suffix(b"/").unwrap_or(bytes);
    [[base, b"/"].concat(), [base, b"0"].concat()]
}

/// Whether `folder` has an entry of any name. A disk that is not mounted can leave an empty folder
/// behind, so a folder with none does not show that its files are gone.
pub(crate) fn holds_anything(folder: &Path) -> io::Result<bool> {
    fs_err::read_dir(folder)?
        .next()
        .transpose()
        .map(|entry| entry.is_some())
}

/// The files a walk found for the scan to look at.
struct Listing {
    candidates: Vec<PathBuf>,
    /// Whether the walk could read the whole tree.
    complete: bool,
}

/// The walk of `root`, where `known` are the files that have a row. It passes over names that
/// start with a dot, except on the way to such a file, and for the names `also` picks.
pub(crate) fn walk<'a>(
    root: &Path,
    known: impl Iterator<Item = &'a Path>,
    also: fn(&OsStr) -> bool,
) -> jwalk::WalkDir {
    let kept: HashSet<PathBuf> = known
        .flat_map(|path| path.ancestors().take_while(|ancestor| *ancestor != root))
        .filter(|path| path.file_name().is_some_and(is_dotted))
        .map(Path::to_owned)
        .collect();
    jwalk::WalkDir::new(root)
        .skip_hidden(false)
        .process_read_dir(move |depth, _, (), children| {
            // Without a depth the one child is the root, which is walked whatever its name.
            if depth.is_some() {
                children.retain(|child| {
                    child.as_ref().ok().is_none_or(|entry| {
                        !is_dotted(entry.file_name())
                            || kept.contains(&entry.path())
                            || !entry.file_type().is_dir() && also(entry.file_name())
                    })
                });
            }
        })
}

fn is_dotted(name: &OsStr) -> bool {
    name.as_bytes().starts_with(b".")
}

fn known_paths(known: &KnownFiles) -> impl Iterator<Item = &Path> {
    known.keys().map(|path| Path::new(OsStr::from_bytes(path)))
}

/// Collects the files among `entries`, a walk of `root`, that the scan looks at: those with a row,
/// and those it would add. `None` once `halt` asks, without taking the rest.
fn list(
    entries: impl IntoIterator<Item = jwalk::Result<jwalk::DirEntry<((), ())>>>,
    root: &Path,
    known: &KnownFiles,
    halt: &Stopper,
) -> Option<Listing> {
    let mut candidates = Vec::new();
    let mut complete = true;
    for entry in entries {
        if halt.stop_requested() {
            return None;
        }
        match entry {
            Ok(entry) => {
                // A directory that cannot be listed is reported on the entry that names it.
                if let Some(error) = entry
                    .read_children
                    .as_ref()
                    .and_then(jwalk::ReadChildren::error)
                {
                    complete = false;
                    tracing::warn!(%error, "cannot read part of the tree; nothing is marked missing");
                }
                if entry.file_type().is_file() {
                    let path = entry.path();
                    if known.contains_key(path.as_os_str().as_bytes()) || is_new_audio(&path, root)
                    {
                        candidates.push(path);
                    }
                }
            }
            Err(error) => {
                complete = false;
                tracing::warn!(%error, "cannot read part of the tree; nothing is marked missing");
            }
        }
    }
    Some(Listing {
        candidates,
        complete,
    })
}

/// Walks `root`, compares, reads what needs it, and sends the results to the writer, until
/// `halt` asks it to stop.
fn scan_tree(
    root: &Path,
    known: &KnownFiles,
    halt: &Stopper,
    sender: &SyncSender<Message>,
) -> Result<(), Unheard> {
    let send = |message| sender.send(message).map_err(|_| Unheard);
    #[cfg(test)]
    crate::testing::before_listing(root);
    let Some(Listing {
        candidates,
        complete,
    }) = list(walk(root, known_paths(known), |_| false), root, known, halt)
    else {
        return send(Message::Stopped);
    };

    let seen: HashSet<&[u8]> = candidates
        .iter()
        .map(|path| path.as_os_str().as_bytes())
        .collect();
    let unseen = known
        .iter()
        .filter(|(path, _)| !seen.contains(path.as_slice()))
        .map(|(path, row)| (PathBuf::from(OsStr::from_bytes(path)), *row))
        .collect();

    let count = |files: usize| u64::try_from(files).unwrap_or(u64::MAX);
    send(Message::Listed(count(candidates.len())))?;
    // `None` when a chunk was left short, or could not be sent.
    let whole = candidates.par_chunks(CHUNK).try_for_each(|chunk| {
        let mut interner = Interner::default();
        let mut batch = Batch::default();
        for path in chunk {
            if halt.stop_requested() {
                break;
            }
            examine(path, known, &mut interner, &mut batch);
            batch.examined += 1;
        }
        let all = batch.examined == count(chunk.len());
        send(Message::Batch(batch)).ok()?;
        all.then_some(())
    });
    send(match whole {
        Some(()) => Message::Finished(Finished { unseen, complete }),
        None => Message::Stopped,
    })
}

/// The writer has stopped listening.
#[derive(Debug)]
struct Unheard;

/// Whether a scan of `root` adds the file at `path`, which has no row.
pub(crate) fn is_new_audio(path: &Path, root: &Path) -> bool {
    // A folder kept for a file with a row holds others that are still passed over.
    path.strip_prefix(root)
        .is_ok_and(|below| !below.iter().any(is_dotted))
        && path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| Codec::from_extension(extension).is_some())
}

/// Compares one file with its row and reads it when it is new or different.
fn examine(path: &Path, known: &KnownFiles, interner: &mut Interner, batch: &mut Batch) {
    let Some((size, mtime_ns)) = stat(path) else {
        tracing::warn!(path = %path.display(), "cannot look at the file");
        batch.unreadable += 1;
        return;
    };
    let row = known.get(path.as_os_str().as_bytes());
    let planned = |found, counted| Planned {
        path: path.to_owned(),
        row: row.copied(),
        found,
        opened: None,
        counted,
    };
    let same = row.filter(|row| row.size == size && row.mtime_ns == mtime_ns);
    if let Some(row) = same
        && row.was_read
        && !row.unidentified
    {
        if row.missing {
            batch
                .files
                .push(planned(Found::Returned { id: row.id }, false));
        } else {
            batch.unchanged += 1;
        }
        return;
    }
    // A panic costs this file only. The batch is not touched until the read returns, the
    // interner's two caches are valid at any length, and the rest is the read's own.
    let read = caught(|| read::read_opened(path, interner))
        .map_err(|reason| format!("aeri or its tag parser panicked: {reason}"))
        .and_then(|read| read.map_err(|error| error.to_string()))
        .and_then(|(read, metadata)| {
            let opened = Opened::of(&metadata).ok_or("its time cannot be held")?;
            Ok((read, opened))
        });
    match read {
        Ok((read, _)) if same.is_some_and(|row| row.was_read) => {
            if let Some(row) = same {
                if row.missing {
                    batch
                        .files
                        .push(planned(Found::Returned { id: row.id }, false));
                } else {
                    batch.unchanged += 1;
                }
                let identified = Found::Identified {
                    id: row.id,
                    audio: read.audio,
                };
                batch.files.push(planned(identified, true));
            }
        }
        // The size and time stored with the tags are those of the file they were read from.
        Ok((read, opened)) => {
            let (size, mtime_ns) = opened.stamp;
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
            batch.files.push(Planned {
                opened: Some(opened),
                ..planned(found, false)
            });
        }
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read the file");
            batch.unreadable += 1;
            let returned = row.and_then(|row| row.unreadable(size, mtime_ns));
            batch
                .files
                .extend(returned.map(|found| planned(found, true)));
        }
    }
}

/// A file as it was when it was opened to be read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Opened {
    /// Its size and modification time, as their columns hold them.
    pub(crate) stamp: (i64, i64),
    device: u64,
    inode: u64,
}

impl Opened {
    pub(crate) fn of(metadata: &Metadata) -> Option<Self> {
        Some(Self {
            stamp: stamp_columns(FileStamp::of(metadata).ok()?)?,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// Whether the file at `path` is the one that was opened: of its size and time, and on its
    /// disk the same file, since two files can share both. A move to another disk is a copy,
    /// which has only the size and time to show.
    fn is_at(self, path: &Path) -> bool {
        fs_err::metadata(path)
            .ok()
            .and_then(|metadata| Self::of(&metadata))
            .is_some_and(|now| {
                now.stamp == self.stamp && (now.device != self.device || now.inode == self.inode)
            })
    }
}

/// The size and modification time (nanoseconds after the epoch) the library compares.
pub(crate) fn stat(path: &Path) -> Option<(i64, i64)> {
    let metadata = fs_err::metadata(path).ok()?;
    stamp_columns(FileStamp::of(&metadata).ok()?)
}

/// A stamp as the `size` and `mtime_ns` columns hold it. `None` for one they cannot hold: a time
/// before the epoch, or a number past `i64`.
pub(crate) fn stamp_columns(stamp: FileStamp) -> Option<(i64, i64)> {
    let size = i64::try_from(stamp.size).ok()?;
    let since_epoch = stamp.modified.duration_since(UNIX_EPOCH).ok()?;
    Some((size, i64::try_from(since_epoch.as_nanos()).ok()?))
}

/// The stamp the columns hold. `None` for a negative number, which no stamp is stored as.
pub(crate) fn stamp_of(size: i64, mtime_ns: i64) -> Option<FileStamp> {
    let since_epoch = Duration::from_nanos(u64::try_from(mtime_ns).ok()?);
    Some(FileStamp {
        size: u64::try_from(size).ok()?,
        modified: UNIX_EPOCH.checked_add(since_epoch)?,
    })
}

/// Looks rows up by their paths, with one statement for all of them.
pub(crate) struct Rows<'c>(Statement<'c>);

impl<'c> Rows<'c> {
    pub(crate) fn prepare(connection: &'c Connection) -> rusqlite::Result<Self> {
        connection
            .prepare(
                "SELECT id, size, mtime_ns, missing, codec IS NOT NULL, \
                 codec IS NOT NULL AND audio IS NULL FROM track WHERE path = ?1",
            )
            .map(Self)
    }

    /// The row at `path` as it is now.
    pub(crate) fn at(&mut self, path: &Path) -> rusqlite::Result<Option<Known>> {
        self.0
            .query_row([path.as_os_str().as_bytes()], |row| {
                Ok(Known {
                    id: row.get(0)?,
                    size: row.get(1)?,
                    mtime_ns: row.get(2)?,
                    missing: row.get::<_, i64>(3)? != 0,
                    was_read: row.get(4)?,
                    unidentified: row.get(5)?,
                })
            })
            .optional()
    }
}

/// Where `moves` took the file that was at `path`, if it is no longer there: `opened` is the file
/// that was read from there, where one was.
pub(crate) fn followed(
    path: &Path,
    opened: Option<Opened>,
    moves: &[(PathBuf, PathBuf)],
) -> Option<PathBuf> {
    // The paths read are spelled as the disk spells them, so a file that answers to one under
    // another spelling has moved: a change of case alone, on a disk that ignores it.
    if moves.is_empty()
        || opened.is_none_or(|opened| opened.is_at(path))
            && fs_err::canonicalize(path).is_ok_and(|real| real == path)
    {
        return None;
    }
    let to_path = carried(path, moves);
    (to_path != path).then_some(to_path)
}

/// Where `moves`, each in turn, take what is at `path`. Unlike [`followed`] it does not ask the
/// disk: for a path known to have held the file before the first of them, such as a stored row's.
pub(crate) fn carried(path: &Path, moves: &[(PathBuf, PathBuf)]) -> PathBuf {
    let mut at = path.to_owned();
    for (from, to) in moves {
        if let Some(next) = moved_by(&at, from, to) {
            at = next;
        }
    }
    at
}

impl Planned {
    /// Takes a file that had no row to where `moves` took it, unless the file that was read is
    /// still at its path.
    pub(crate) fn follow(&mut self, moves: &[(PathBuf, PathBuf)]) {
        if self.row.is_none()
            && self.opened.is_some()
            && let Some(path) = followed(&self.path, self.opened, moves)
        {
            self.path = path;
        }
    }

    /// What to write now that the row at the path is `now`, or nothing when a newer write has
    /// overtaken what this was planned from. `written` is what aeri read of the file since, if it
    /// wrote it while it had no row.
    pub(crate) fn still(self, now: Option<Known>, written: Option<Rewrite>) -> Option<Found> {
        if self.row.is_some() {
            return (self.row == now).then_some(self.found);
        }
        let Found::New {
            mut size,
            mut mtime_ns,
            mut read,
            ..
        } = self.found
        else {
            return None;
        };
        if let Some(newer) = written {
            (size, mtime_ns, read) = (newer.size, newer.mtime_ns, newer.read);
        }
        // Wherever it was read, it is stored where the file is now.
        let path = self.path.as_os_str().as_bytes().to_vec();
        read.track.source = aeri_core::Source::File(self.path);
        match now {
            None => Some(Found::New {
                path,
                size,
                mtime_ns,
                read,
            }),
            Some(place) if !place.was_read => Some(Found::Rewritten {
                id: place.id,
                size,
                mtime_ns,
                read,
                was_missing: place.missing,
            }),
            Some(_) => None,
        }
    }
}

/// Writes what of one batch is not older than what is stored, and counts the batch.
fn apply(store: &mut Store, batch: Batch, tally: &mut Tally) -> rusqlite::Result<()> {
    let Tally {
        report,
        arrived,
        meanwhile: Meanwhile { written, moves, .. },
    } = tally;
    report.unchanged += batch.unchanged;
    report.unreadable += batch.unreadable;
    // A batch with nothing to write takes no write lock.
    if batch.files.is_empty() {
        return Ok(());
    }
    let transaction = writing(&mut store.connection)?;
    // Every row is looked at before any is written: two writes can be for one file.
    let mut files = Vec::with_capacity(batch.files.len());
    let mut added = Vec::with_capacity(batch.files.len());
    // The paths of the files with no row: a move can bring two reads of one file to one path.
    let mut unrowed = HashSet::new();
    {
        let mut rows = Rows::prepare(&transaction)?;
        for mut planned in batch.files {
            let (had_no_row, counted) = (planned.row.is_none(), planned.counted);
            planned.follow(moves);
            let newer = written.remove(&planned.path);
            let now = rows.at(&planned.path)?;
            let taken = had_no_row && !unrowed.insert(planned.path.clone());
            match planned.still(now, newer).filter(|_| !taken) {
                Some(found) => {
                    files.push(found);
                    added.push(had_no_row);
                }
                None if !counted => report.unchanged += 1,
                None => {}
            }
        }
    }
    let ids = commit(transaction, &files)?;
    show(store, &files, &ids)?;
    for ((found, id), had_no_row) in files.iter().zip(ids).zip(added) {
        match found {
            Found::Identified { .. } => {}
            _ if had_no_row => {
                report.added += 1;
                arrived.insert(id);
            }
            Found::Rewritten {
                was_missing: false, ..
            } => report.changed += 1,
            Found::New { .. } | Found::Rewritten { .. } | Found::Returned { .. } => {
                report.added += 1;
            }
        }
    }
    Ok(())
}

/// A transaction that holds the write lock from its start: it can look rows up before it writes,
/// which one that takes the lock at its first write cannot, having then no way to wait for it.
/// The lookups cost far less inside it than each on its own.
pub(crate) fn writing(connection: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    connection.transaction_with_behavior(TransactionBehavior::Immediate)
}

/// Writes `files` and commits. Returns their rows, in order.
fn commit(transaction: Transaction<'_>, files: &[Found]) -> rusqlite::Result<Vec<i64>> {
    let mut ids = Vec::with_capacity(files.len());
    {
        let mut statements = Statements::prepare(&transaction)?;
        for found in files {
            ids.push(statements.store(found)?);
        }
    }
    transaction.commit()?;
    Ok(ids)
}

/// Shows what a committed write did in the catalog, and publishes it.
fn show(store: &mut Store, files: &[Found], ids: &[i64]) -> rusqlite::Result<()> {
    if let Err(error) = remember(store, files, ids) {
        store.distrust();
        return Err(error);
    }
    // An identity is not part of the snapshot.
    if files
        .iter()
        .any(|found| !matches!(found, Found::Identified { .. }))
    {
        store.publish()?;
    }
    Ok(())
}

/// A file aeri has written, as read back from the path `read` names.
#[derive(Debug, Clone)]
pub(crate) struct Rewrite {
    pub(crate) size: i64,
    pub(crate) mtime_ns: i64,
    pub(crate) read: TrackRead,
}

/// Stores what was read of written files as one batch of a scan would, and publishes once. A
/// file without a row is one the library does not have: it is not stored, and is handed back.
pub(crate) fn store_rewrites(
    store: &mut Store,
    rewrites: Vec<Rewrite>,
) -> rusqlite::Result<Vec<Rewrite>> {
    let mut files = Vec::new();
    let mut unstored = Vec::new();
    let transaction = writing(&mut store.connection)?;
    let mut rows = Rows::prepare(&transaction)?;
    for rewrite in rewrites {
        let aeri_core::Source::File(path) = &rewrite.read.track.source else {
            continue;
        };
        match rows.at(path)? {
            Some(row) => files.push(Found::Rewritten {
                id: row.id,
                size: rewrite.size,
                mtime_ns: rewrite.mtime_ns,
                read: rewrite.read,
                was_missing: false,
            }),
            None => unstored.push(rewrite),
        }
    }
    drop(rows);
    let ids = commit(transaction, &files)?;
    show(store, &files, &ids)?;
    Ok(unstored)
}

/// Shows what a committed batch wrote in the catalog; `ids` are its rows, in order.
fn remember(store: &mut Store, files: &[Found], ids: &[i64]) -> rusqlite::Result<()> {
    for (found, id) in files.iter().zip(ids) {
        remember_one(store, found, *id)?;
    }
    Ok(())
}

/// Shows what one committed write did in the catalog.
pub(crate) fn remember_one(store: &mut Store, found: &Found, id: i64) -> rusqlite::Result<()> {
    match found {
        Found::New {
            size,
            mtime_ns,
            read,
            ..
        }
        | Found::Rewritten {
            size,
            mtime_ns,
            read,
            ..
        } => store.written(id, read, stamp_of(*size, *mtime_ns))?,
        Found::Returned { .. } => store.returned(id)?,
        Found::Identified { .. } => {}
    }
    Ok(())
}

/// The statements one batch uses, prepared once for all of its files.
pub(crate) struct Statements<'t> {
    insert: Statement<'t>,
    update: Statement<'t>,
    returned: Statement<'t>,
    identified: Statement<'t>,
    delete_tags: Statement<'t>,
    insert_tag: Statement<'t>,
}

impl<'t> Statements<'t> {
    pub(crate) fn prepare(transaction: &'t Transaction<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            insert: transaction.prepare(
                "INSERT INTO track (path, size, mtime_ns, missing, duration_ns, sample_rate, \
                 channels, bit_depth, bitrate, codec, audio) \
                 VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?,
            update: transaction.prepare(
                "UPDATE track SET size = ?2, mtime_ns = ?3, missing = 0, duration_ns = ?4, \
                 sample_rate = ?5, channels = ?6, bit_depth = ?7, bitrate = ?8, codec = ?9, \
                 audio = ?10 WHERE id = ?1",
            )?,
            returned: transaction.prepare("UPDATE track SET missing = 0 WHERE id = ?1")?,
            identified: transaction.prepare("UPDATE track SET audio = ?2 WHERE id = ?1")?,
            delete_tags: transaction.prepare("DELETE FROM tag WHERE track_id = ?1")?,
            insert_tag: transaction.prepare(
                "INSERT INTO tag (track_id, field, ordinal, value, source_key) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?,
        })
    }

    /// Writes one file and gives the id of its row.
    pub(crate) fn store(&mut self, found: &Found) -> rusqlite::Result<i64> {
        match found {
            Found::Returned { id } => {
                self.returned.execute([id])?;
                Ok(*id)
            }
            Found::Identified { id, audio } => {
                self.identified
                    .execute(params![id, identity_column(audio.as_ref())])?;
                Ok(*id)
            }
            Found::New {
                path,
                size,
                mtime_ns,
                read,
            } => {
                let properties = Columns::of(read);
                let id = self.insert.insert(params![
                    path,
                    size,
                    mtime_ns,
                    properties.duration_ns,
                    properties.sample_rate,
                    properties.channels,
                    properties.bit_depth,
                    properties.bitrate_kbps,
                    properties.codec,
                    properties.audio,
                ])?;
                self.store_tags(id, read)?;
                Ok(id)
            }
            Found::Rewritten {
                id,
                size,
                mtime_ns,
                read,
                ..
            } => {
                let properties = Columns::of(read);
                self.update.execute(params![
                    id,
                    size,
                    mtime_ns,
                    properties.duration_ns,
                    properties.sample_rate,
                    properties.channels,
                    properties.bit_depth,
                    properties.bitrate_kbps,
                    properties.codec,
                    properties.audio,
                ])?;
                self.delete_tags.execute([id])?;
                self.store_tags(*id, read)?;
                Ok(*id)
            }
        }
    }

    fn store_tags(&mut self, id: i64, read: &TrackRead) -> rusqlite::Result<()> {
        let mut next: HashMap<&str, i64> = HashMap::new();
        for entry in &read.tags {
            let ordinal = next.entry(entry.field.as_str()).or_insert(0);
            self.insert_tag.execute(params![
                id,
                entry.field.as_str(),
                *ordinal,
                &*entry.value,
                &*entry.source_key
            ])?;
            *ordinal += 1;
        }
        Ok(())
    }
}

/// A track's properties as the columns hold them.
struct Columns<'r> {
    duration_ns: Option<i64>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    bit_depth: Option<u8>,
    bitrate_kbps: Option<u32>,
    codec: Option<&'static str>,
    audio: Option<&'r [u8]>,
}

/// The `audio` column of a file that was read: empty when it has no audio.
fn identity_column(audio: Option<&AudioId>) -> &[u8] {
    audio.map_or(&[], |id| &id.0)
}

impl<'r> Columns<'r> {
    fn of(read: &'r TrackRead) -> Self {
        let properties = &read.track.properties;
        Self {
            duration_ns: properties
                .duration
                .and_then(|length| i64::try_from(length.as_nanos()).ok()),
            sample_rate: properties.sample_rate.map(aeri_core::SampleRate::get),
            channels: properties.channels.map(aeri_core::Channels::get),
            bit_depth: properties.bit_depth.map(NonZeroU8::get),
            bitrate_kbps: properties.bitrate_kbps.map(NonZeroU32::get),
            codec: properties
                .codec
                .and_then(|codec| codec.extensions().first().copied()),
            // A file that could not be read has no codec, and is still to be identified.
            audio: properties
                .codec
                .map(|_| identity_column(read.audio.as_ref())),
        }
    }
}

/// Clears [`dismissed`](crate::DoubtfulMatch::dismissed) for the tracks under `root` whose files
/// the walk saw, and returns how many it did.
fn found_again(
    connection: &Connection,
    root: &Path,
    unseen: &HashMap<i64, bool>,
) -> rusqlite::Result<usize> {
    let dismissed: Vec<i64> = connection
        .prepare("SELECT id FROM track WHERE dismissed AND path >= ?1 AND path < ?2")?
        .query_map(under(root), |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut clear = connection.prepare("UPDATE track SET dismissed = 0 WHERE id = ?1")?;
    let mut cleared = 0;
    for id in dismissed.iter().filter(|id| !unseen.contains_key(id)) {
        cleared += clear.execute([id])?;
    }
    Ok(cleared)
}

/// Marks the rows the walk did not see, reconnects those whose files have moved, and counts
/// both. A walk that could not read the whole tree does neither.
fn finish(
    store: &mut Store,
    root: &Path,
    finished: &Finished,
    notify: &Notify,
    tally: &mut Tally,
) -> Result<ScanReport, LibraryError> {
    let Tally {
        report, arrived, ..
    } = tally;
    if !finished.complete {
        return Ok(*report);
    }
    let database = |source| LibraryError::database(root, source);
    let roots = store.roots().map_err(database)?;
    let transaction = writing(&mut store.connection).map_err(database)?;
    // A row that changed since the scan looked says nothing about a file it did not see.
    let mut unseen = HashMap::new();
    {
        let mut rows = Rows::prepare(&transaction).map_err(database)?;
        for (path, row) in &finished.unseen {
            if rows.at(path).map_err(database)? == Some(*row) {
                unseen.insert(row.id, row.missing);
            }
        }
    }
    let vanished: Vec<i64> = unseen
        .iter()
        .filter_map(|(id, was_missing)| (!was_missing).then_some(*id))
        .collect();
    for id in &vanished {
        transaction
            .execute("UPDATE track SET missing = 1 WHERE id = ?1", [id])
            .map_err(database)?;
    }
    let moved =
        matching::after_scan(&transaction, &roots, root, &unseen, arrived).map_err(database)?;
    let found = found_again(&transaction, root, &unseen).map_err(database)?;
    // Dropped uncommitted otherwise: a scan with nothing to do writes nothing.
    if vanished.is_empty() && moved.is_empty() && found == 0 {
        return Ok(*report);
    }
    transaction.commit().map_err(database)?;
    for id in &vanished {
        store.gone(*id);
    }
    reconnect::announce(store, &moved, notify).map_err(database)?;
    store.publish().map_err(database)?;

    let count = |tracks: usize| u64::try_from(tracks).unwrap_or(u64::MAX);
    let reconnected: HashSet<i64> = moved.iter().map(|track| track.id).collect();
    report.missing = count(
        vanished
            .iter()
            .filter(|id| !reconnected.contains(id))
            .count(),
    );
    report.added -= count(
        moved
            .iter()
            .filter(|track| arrived.contains(&track.joined))
            .count(),
    );
    report.moved = count(moved.len());
    Ok(*report)
}

#[cfg(test)]
mod tests;
