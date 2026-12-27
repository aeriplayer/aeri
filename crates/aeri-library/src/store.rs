//! What the writer thread owns: the connection, the shared strings, and what the snapshot is
//! built from.
//!
//! The catalog maps each row id to every present track's `Arc<Track>` and the stamp its file had
//! when it was read. A committed batch updates it, and publishing copies one pointer and one stamp
//! per track without a query. If an update fails after a commit, the store is marked stale and the
//! next publish rebuilds the catalog from the database. The interner lives as long as the library
//! and never evicts, and the time zone is the system's as it was when the library opened.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::tz::TimeZone;
use rusqlite::Connection;
use tokio::sync::watch;

use aeri_core::{FileStamp, Moves, Track};

use crate::error::LibraryError;
use crate::file_check::Folders;
use crate::intern::Interner;
use crate::plays;
use crate::read::TrackRead;
use crate::snapshot::{self, Catalog, Snapshot};

#[derive(Debug)]
pub(crate) struct Store {
    pub(crate) connection: Connection,
    /// Equal strings, from a scan and from a load alike, are one allocation for the life of the
    /// library.
    interner: Interner,
    /// The zone the time of a last play is read in.
    zone: TimeZone,
    catalog: Catalog,
    /// The files that moved since the library opened, for requests sent with a path from
    /// before.
    pub(crate) moves: Moves,
    publisher: watch::Sender<Arc<Snapshot>>,
    /// The catalog may differ from the database, so the next publish rebuilds it.
    stale: bool,
    /// How many snapshots have been published, so a job can tell whether it published one.
    published: u64,
}

impl Store {
    /// Loads the catalog and makes the first snapshot.
    pub(crate) fn open(
        connection: Connection,
    ) -> rusqlite::Result<(Self, watch::Receiver<Arc<Snapshot>>)> {
        let mut interner = Interner::default();
        let zone = TimeZone::try_system().unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot find the system's time zone; times are shown in UTC");
            TimeZone::UTC
        });
        let catalog = snapshot::load(&connection, &mut interner, &zone)?;
        let (publisher, receiver) = watch::channel(Arc::new(catalog.snapshot()));
        let store = Self {
            connection,
            interner,
            zone,
            catalog,
            moves: Moves::default(),
            publisher,
            stale: false,
            published: 0,
        };
        Ok((store, receiver))
    }

    /// The roots the library has been given, as they were stored.
    pub(crate) fn roots(&self) -> rusqlite::Result<Vec<PathBuf>> {
        folders(&self.connection)
    }

    /// Takes a root the database now holds into the catalog; whether it is a new one.
    pub(crate) fn rooted(&mut self, root: &Path) -> bool {
        self.catalog.add_folder(root)
    }

    /// The roots and the paths of the rows, for a check of the files.
    pub(crate) fn folders(&self) -> rusqlite::Result<Folders> {
        let mut statement = self.connection.prepare("SELECT path FROM track")?;
        let rows = statement.query_map([], |row| {
            Ok(PathBuf::from(OsStr::from_bytes(&row.get::<_, Vec<u8>>(0)?)))
        })?;
        Ok(Folders {
            roots: self.roots()?,
            known: rows.collect::<rusqlite::Result<_>>()?,
        })
    }

    /// Records a track that a committed batch wrote or rewrote, and the stamp its file had when
    /// it was read.
    pub(crate) fn written(
        &mut self,
        id: i64,
        read: &TrackRead,
        stamp: Option<FileStamp>,
    ) -> rusqlite::Result<()> {
        // A file says nothing of its plays: they are put back from the database.
        let plays = plays::of(&self.connection, id, &self.zone)?;
        let entry = snapshot::built(read, stamp, plays, &mut self.interner);
        self.catalog.insert(id, entry);
        Ok(())
    }

    /// Publishes what a committed play of the track in row `id` changed. Nothing is published
    /// for a track whose file is not there.
    pub(crate) fn played(&mut self, id: i64) -> rusqlite::Result<()> {
        let plays =
            plays::of(&self.connection, id, &self.zone).inspect_err(|_| self.stale = true)?;
        if self.catalog.set_plays(id, plays) {
            self.publish()?;
        }
        Ok(())
    }

    /// Records that a file is back, from the row the database holds for it.
    pub(crate) fn returned(&mut self, id: i64) -> rusqlite::Result<()> {
        let entry = snapshot::load_one(&self.connection, &mut self.interner, &self.zone, id)?;
        if let Some(entry) = entry {
            self.catalog.insert(id, entry);
        }
        Ok(())
    }

    /// A track by its row id: the catalog's own when the file is present, and what the database
    /// holds when it is not.
    pub(crate) fn track(&mut self, id: i64) -> rusqlite::Result<Option<Arc<Track>>> {
        if let Some(track) = self.catalog.get(id) {
            return Ok(Some(Arc::clone(track)));
        }
        let entry = snapshot::load_one(&self.connection, &mut self.interner, &self.zone, id)?;
        Ok(entry.map(snapshot::Entry::into_track))
    }

    /// What SQLite reported, as the library's error.
    pub(crate) fn error(&self, source: rusqlite::Error) -> LibraryError {
        LibraryError::database(
            self.connection
                .path()
                .map_or_else(|| Path::new(""), Path::new),
            source,
        )
    }

    /// Records that a file is gone.
    pub(crate) fn gone(&mut self, id: i64) {
        self.catalog.remove(id);
    }

    /// The catalog and the database may now differ: rebuild it from the database at the next
    /// publish.
    pub(crate) fn distrust(&mut self) {
        self.stale = true;
    }

    /// Publishes a snapshot of the catalog: one pointer and one stamp per track, no query.
    pub(crate) fn publish(&mut self) -> rusqlite::Result<()> {
        if self.stale {
            self.catalog = snapshot::load(&self.connection, &mut self.interner, &self.zone)?;
            self.stale = false;
        }
        self.publisher
            .send_replace(Arc::new(self.catalog.snapshot()));
        self.published += 1;
        Ok(())
    }

    /// How many snapshots have been published since the store opened.
    pub(crate) const fn published(&self) -> u64 {
        self.published
    }
}

/// The roots the database holds, in the order they were added.
pub(crate) fn folders(connection: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    let mut statement = connection.prepare("SELECT path FROM root ORDER BY id")?;
    let rows = statement.query_map([], |row| {
        Ok(PathBuf::from(OsStr::from_bytes(&row.get::<_, Vec<u8>>(0)?)))
    })?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use aeri_core::Source;

    use super::*;
    use crate::read_track;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    fn store() -> (Store, watch::Receiver<Arc<Snapshot>>, tempfile::TempDir) {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        let connection =
            crate::schema::connect(&directory.path().join("library.db")).expect("opens");
        let (store, receiver) = Store::open(connection).expect("the store opens");
        (store, receiver, directory)
    }

    fn insert_row(store: &Store, id: i64, path: &str, title: &str) {
        store
            .connection
            .execute(
                "INSERT INTO track (id, path, size, mtime_ns) VALUES (?1, ?2, 1, 1)",
                rusqlite::params![id, path.as_bytes()],
            )
            .expect("the track is inserted");
        store
            .connection
            .execute(
                "INSERT INTO tag (track_id, field, ordinal, value, source_key) \
                 VALUES (?1, 'TITLE', 0, ?2, 'TIT2')",
                rusqlite::params![id, title],
            )
            .expect("the tag is inserted");
    }

    #[test]
    fn a_written_track_is_published_as_the_reader_found_it() {
        let (mut store, receiver, _directory) = store();
        let read = read_track(&fixture("id3v24-multi-artist.mp3")).expect("the file reads");

        store.written(7, &read, None).expect("it is shown");
        store.publish().expect("publishes");

        let published = receiver.borrow().clone();
        assert_eq!(published.tracks().len(), 1);
        assert_eq!(published.tracks()[0].tags, read.track.tags);
        assert_eq!(published.tracks()[0].properties, read.track.properties);
    }

    #[test]
    fn a_track_that_is_gone_is_not_published_and_one_that_is_back_is_loaded_from_its_row() {
        let (mut store, receiver, _directory) = store();
        insert_row(&store, 3, "/music/a.flac", "Song");

        store.returned(3).expect("the row loads");
        store.publish().expect("publishes");
        assert_eq!(receiver.borrow().tracks()[0].tags.title(), Some("Song"));

        store.gone(3);
        store.publish().expect("publishes");
        assert_eq!(receiver.borrow().tracks().len(), 0);
    }

    #[test]
    fn a_row_that_is_not_there_returns_nothing() {
        let (mut store, receiver, _directory) = store();

        store.returned(99).expect("a missing row is not an error");
        store.publish().expect("publishes");

        assert_eq!(receiver.borrow().tracks().len(), 0);
    }

    #[test]
    fn a_distrusted_catalog_is_rebuilt_from_the_database_when_published() {
        let (mut store, receiver, _directory) = store();
        let read = read_track(&fixture("no-tags.flac")).expect("the file reads");
        store.written(1, &read, None).expect("it is shown");
        insert_row(&store, 2, "/music/b.flac", "From the database");

        store.distrust();
        store.publish().expect("publishes");

        let published = receiver.borrow().clone();
        assert_eq!(published.tracks().len(), 1);
        assert_eq!(
            published.tracks()[0].source,
            Source::File(PathBuf::from("/music/b.flac"))
        );
    }
}
