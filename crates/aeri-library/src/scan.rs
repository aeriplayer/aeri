//! Scanning a directory into the library: the walk and the reads on threads of their own, and
//! the writes on the writer.
//!
//! The writer applies each batch in one transaction and publishes a snapshot after it. The channel
//! between them is short, so a fast scanner waits for a slow disk instead of filling memory, and
//! between batches the writer checks its own queue, so a shutdown or an abandoned scan ends it.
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
//! - Symlinks are not followed. It adds no file below the root whose name, or the name of a folder
//!   on the way, starts with a dot, because macOS writes `._name.flac` companions with no audio on
//!   exFAT and network volumes.
//! - A walk that could not list a directory marks nothing missing, since its files would look gone.
//! - A scan with nothing to do writes nothing.
//! - A scan that got through the whole tree also reconnects the tracks whose files have moved, as
//!   [`matching`] says which those are.
//! - A file read before aeri knew audio by its identity is read once more for it, and counts as
//!   unchanged.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use aeri_core::{Codec, FileStamp, JobKind, Stopper, caught};
use rayon::prelude::{ParallelIterator as _, ParallelSlice as _};
use rusqlite::{Connection, OptionalExtension as _, Statement, Transaction, params};
use tokio::sync::oneshot;

use crate::error::LibraryError;
use crate::intern::Interner;
use crate::library::{Notify, Writer};
use crate::read::identity::AudioId;
use crate::read::{self, TrackRead};
use crate::reconnect::{self, matching};
use crate::running::Running;
use crate::store::Store;

/// What a scan found, counted per file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScanReport {
    /// Files with no row yet, and files marked missing whose file is back.
    pub added: u64,
    /// Files with a row, read again: their size or modification time differs from the stored
    /// ones, or they had never been read.
    pub changed: u64,
    /// Files already read whose size and modification time both equal the stored ones: never
    /// opened.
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
}

/// Where a scan's answer goes.
pub(crate) type Reply = oneshot::Sender<Result<ScanReport, LibraryError>>;

/// Files read and compared per message to the writer.
const CHUNK: usize = 256;

/// Messages the scanner may have queued before it waits for the writer.
const IN_FLIGHT: usize = 2;

/// How often the writer looks at its own queue while it waits for the scanner.
const LOOK_UP_EVERY: Duration = Duration::from_millis(100);

/// A row the database already holds under the root.
#[derive(Debug, Clone, Copy)]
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

type KnownFiles = HashMap<Vec<u8>, Known>;

/// What the scanner tells the writer.
enum Message {
    /// The folder is listed, and holds this many files to look at.
    Listed(u64),
    Batch(Batch),
    Finished(Finished),
    /// The scanner was asked to stop, and has sent all that it read.
    Stopped,
}

#[derive(Default)]
struct Batch {
    /// The files looked at: the counts beside it overlap, so they do not add up to this.
    examined: u64,
    files: Vec<Found>,
    unchanged: u64,
    unreadable: u64,
}

/// A file the writer has something to do for.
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

struct Finished {
    /// Rows under the root that the walk did not see, and whether each was marked missing
    /// already.
    unseen: HashMap<i64, bool>,
    /// Whether the walk could read the whole tree.
    complete: bool,
}

/// The writer's own queue says what a running scan should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Continue,
    /// Nobody waits for the answer any more: end the scan, keep serving.
    Abandon,
    /// The library is shutting down.
    Stop,
}

/// Scans `root` and answers `reply`; the writer's side of a scan. `stopper` is there when a
/// caller started the scan.
pub(crate) fn run(
    store: &mut Store,
    root: &Path,
    reply: Reply,
    stopper: Option<Stopper>,
    writer: &mut Writer,
) {
    let result = scan(store, root, &reply, stopper, writer);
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
    let canonical = match resolve(root) {
        Ok(path) => path,
        Err(error) => return Some(Err(error)),
    };
    // What ends the scanner. A rescan nobody asked for has one too, which only the writer holds.
    let halt = stopper.clone().unwrap_or_default();
    let mut running = Running::start(
        &writer.notify,
        JobKind::Scan {
            root: canonical.clone(),
        },
        None,
        stopper,
    );
    // Listed first: on Linux, watching a folder walks its whole tree.
    writer.watcher.add(&canonical);
    let known = match prepare(&store.connection, &canonical) {
        Ok(known) => known,
        Err(source) => {
            return Some(Err(LibraryError::database(&canonical, source)));
        }
    };
    let added = store.rooted(&canonical);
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
    let outcome = loop {
        match writer.queue.look(reply) {
            Control::Continue => {}
            Control::Abandon => break None,
            Control::Stop => break Some(Err(LibraryError::Stopped)),
        }
        match receiver.recv_timeout(LOOK_UP_EVERY) {
            Ok(Message::Listed(total)) => running.has_total(total),
            Ok(Message::Batch(batch)) => {
                if let Err(source) = apply(store, &batch, &mut tally) {
                    break Some(Err(LibraryError::database(&canonical, source)));
                }
                running.advance(batch.examined);
            }
            Ok(Message::Finished(finished)) => {
                break Some(finish(
                    store,
                    &canonical,
                    &finished,
                    &writer.notify,
                    &mut tally,
                ));
            }
            Ok(Message::Stopped) => {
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
    // A new root shows in the snapshot even when the scan found nothing to publish.
    if added
        && store.published() == published
        && let Err(source) = store.publish()
    {
        return Some(Err(LibraryError::database(&canonical, source)));
    }
    if let Some(Ok(done)) = &outcome {
        tracing::info!(report = ?done, root = %canonical.display(), "scan finished");
    }
    outcome
}

/// The directory as the library knows it: resolved, so two spellings are one root.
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

/// Records the root if it is new, and reads the rows under it.
fn prepare(connection: &Connection, root: &Path) -> rusqlite::Result<KnownFiles> {
    let bytes = root.as_os_str().as_bytes();
    let stored: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM root WHERE path = ?1)",
        [bytes],
        |row| row.get(0),
    )?;
    if !stored {
        connection.execute("INSERT INTO root (path) VALUES (?1)", [bytes])?;
    }

    let [from, until] = under(root);
    let mut statement = connection.prepare(
        "SELECT path, id, size, mtime_ns, missing, codec IS NOT NULL, \
         codec IS NOT NULL AND audio IS NULL FROM track WHERE path >= ?1 AND path < ?2",
    )?;
    let rows = statement.query_map([from, until], |row| {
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
        .map(|(_, row)| (row.id, row.missing))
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
    let same = row.filter(|row| row.size == size && row.mtime_ns == mtime_ns);
    if let Some(row) = same
        && row.was_read
        && !row.unidentified
    {
        if row.missing {
            batch.files.push(Found::Returned { id: row.id });
        } else {
            batch.unchanged += 1;
        }
        return;
    }
    // A panic costs this file only. The batch is not touched until the read returns, the
    // interner's two caches are valid at any length, and the rest is the read's own.
    let read = caught(|| read::read_with(path, interner))
        .map_err(|reason| format!("aeri or its tag parser panicked: {reason}"))
        .and_then(|read| read.map_err(|error| error.to_string()));
    match read {
        Ok(read) if same.is_some_and(|row| row.was_read) => {
            if let Some(row) = same {
                if row.missing {
                    batch.files.push(Found::Returned { id: row.id });
                } else {
                    batch.unchanged += 1;
                }
                batch.files.push(Found::Identified {
                    id: row.id,
                    audio: read.audio,
                });
            }
        }
        Ok(read) => batch.files.push(match row {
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
        }),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read the file");
            batch.unreadable += 1;
            batch
                .files
                .extend(row.and_then(|row| row.unreadable(size, mtime_ns)));
        }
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

/// Writes one batch in one transaction, shows it in the catalog, publishes, and counts it.
fn apply(store: &mut Store, batch: &Batch, tally: &mut Tally) -> rusqlite::Result<()> {
    let Tally { report, arrived } = tally;
    if !batch.files.is_empty() {
        let transaction = store.connection.transaction()?;
        let mut ids = Vec::with_capacity(batch.files.len());
        {
            let mut statements = Statements::prepare(&transaction)?;
            for found in &batch.files {
                ids.push(statements.store(found)?);
            }
        }
        transaction.commit()?;
        if let Err(error) = remember(store, &batch.files, &ids) {
            store.distrust();
            return Err(error);
        }
        // An identity is not part of the snapshot.
        if batch
            .files
            .iter()
            .any(|found| !matches!(found, Found::Identified { .. }))
        {
            store.publish()?;
        }
        for (found, id) in batch.files.iter().zip(ids) {
            match found {
                Found::Identified { .. } => {}
                Found::Rewritten {
                    was_missing: false, ..
                } => report.changed += 1,
                Found::New { .. } => {
                    report.added += 1;
                    arrived.insert(id);
                }
                Found::Rewritten { .. } | Found::Returned { .. } => report.added += 1,
            }
        }
    }
    report.unchanged += batch.unchanged;
    report.unreadable += batch.unreadable;
    Ok(())
}

/// A file aeri has written, as read back from the path `read` names.
#[derive(Debug)]
pub(crate) struct Rewrite {
    pub(crate) size: i64,
    pub(crate) mtime_ns: i64,
    pub(crate) read: TrackRead,
}

/// Stores what was read of written files as one batch of a scan would, and publishes once. A
/// file without a row is one the library does not have, and is left out.
pub(crate) fn store_rewrites(store: &mut Store, rewrites: Vec<Rewrite>) -> rusqlite::Result<()> {
    let mut batch = Batch::default();
    {
        let mut row = store
            .connection
            .prepare("SELECT id FROM track WHERE path = ?1")?;
        for Rewrite {
            size,
            mtime_ns,
            read,
        } in rewrites
        {
            let aeri_core::Source::File(path) = &read.track.source else {
                continue;
            };
            let id = row
                .query_row([path.as_os_str().as_bytes()], |row| row.get(0))
                .optional()?;
            if let Some(id) = id {
                batch.files.push(Found::Rewritten {
                    id,
                    size,
                    mtime_ns,
                    read,
                    was_missing: false,
                });
            }
        }
    }
    apply(store, &batch, &mut Tally::default())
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
    let Tally { report, arrived } = tally;
    if !finished.complete {
        return Ok(*report);
    }
    let database = |source| LibraryError::database(root, source);
    let roots = store.roots().map_err(database)?;
    let vanished: Vec<i64> = finished
        .unseen
        .iter()
        .filter_map(|(id, was_missing)| (!was_missing).then_some(*id))
        .collect();
    let transaction = store.connection.transaction().map_err(database)?;
    for id in &vanished {
        transaction
            .execute("UPDATE track SET missing = 1 WHERE id = ?1", [id])
            .map_err(database)?;
    }
    let moved = matching::after_scan(&transaction, &roots, root, &finished.unseen, arrived)
        .map_err(database)?;
    let found = found_again(&transaction, root, &finished.unseen).map_err(database)?;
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
