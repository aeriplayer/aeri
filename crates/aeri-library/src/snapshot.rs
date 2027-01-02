//! The in-memory view of the library.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aeri_core::{
    AudioProperties, Channels, Codec, FieldName, FileStamp, Keyed, Plays, SampleRate, Source, Tags,
    Track,
};
use jiff::tz::TimeZone;
use rusqlite::{Connection, Row};

use crate::intern::Interner;
use crate::plays;
use crate::read::TrackRead;
use crate::scan;
use crate::store;

/// What stays of a track when its file is moved: aeri's own handle, which no file holds.
///
/// Compare ids of snapshots that follow one another: the id of a track that another took in is
/// free for a track added later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TrackId(i64);

/// Every track in the library whose file is present, immutable and shared by `Arc`.
///
/// A track is in the library when it is under a library folder, or when an ordinary playlist or
/// the queue holds it, what is playing included. A track marked missing is not in it.
#[derive(Debug, Default)]
pub struct Snapshot {
    tracks: Box<[Arc<Track>]>,
    /// Index for index with `tracks`, or empty for a snapshot made without ids.
    ids: Box<[TrackId]>,
    /// Index for index with `tracks`.
    stamps: Box<[Option<FileStamp>]>,
    /// Indices into `tracks`, ordered by path; built the first time a path is looked up.
    by_path: OnceLock<Box<[usize]>>,
    folders: Arc<[PathBuf]>,
    /// Those of `folders` that the last scan of each did not find.
    absent: Arc<[PathBuf]>,
}

impl Snapshot {
    /// A snapshot of `tracks`, in that order, for tests of what reads a snapshot: the library
    /// publishes the real ones.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn from_tracks(tracks: Vec<Arc<Track>>) -> Self {
        Self::from_stamped_tracks(tracks.into_iter().map(|track| (track, None)).collect())
    }

    /// As [`from_tracks`](Self::from_tracks), with each track's stamp.
    ///
    /// Each stamp is stored as given, even for a track with no codec, which the library's own
    /// snapshots never give one.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn from_stamped_tracks(tracks: Vec<(Arc<Track>, Option<FileStamp>)>) -> Self {
        let (tracks, stamps): (Vec<_>, Vec<_>) = tracks.into_iter().unzip();
        Self {
            tracks: tracks.into(),
            ids: Box::default(),
            stamps: stamps.into(),
            by_path: OnceLock::new(),
            folders: Arc::default(),
            absent: Arc::default(),
        }
    }

    /// This snapshot with an id for each track, in the tracks' order. Without them
    /// [`id`](Self::id) finds none.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn with_ids(mut self, ids: Vec<i64>) -> Self {
        self.ids = ids.into_iter().map(TrackId).collect();
        self
    }

    /// This snapshot with `folders` as the library's.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn with_folders(mut self, folders: Vec<PathBuf>) -> Self {
        self.folders = folders.into();
        self
    }

    /// The folders the library has been given to scan, resolved, in the order they were added.
    /// One may be inside another.
    #[must_use]
    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    /// Whether the last scan of the library folder `folder` found it not there: gone, or empty
    /// though the library knows tracks under it. A stopped scan changes nothing here.
    #[must_use]
    pub fn is_absent(&self, folder: &Path) -> bool {
        self.absent.iter().any(|absent| absent == folder)
    }

    /// The tracks, in the order they were first added to the library.
    #[must_use]
    pub fn tracks(&self) -> &[Arc<Track>] {
        &self.tracks
    }

    /// The track for the file at `path`, if the library has it and it is present.
    ///
    /// The first lookup on a snapshot orders its tracks by path; every later one is a binary
    /// search, and a snapshot nobody looks a path up in never pays for the order.
    #[must_use]
    pub fn get(&self, path: &Path) -> Option<&Arc<Track>> {
        self.tracks.get(self.index_of(path)?)
    }

    /// The id of the track for the file at `path`, which is the same in a later snapshot once
    /// aeri has moved the file and the track with it.
    #[must_use]
    pub fn id(&self, path: &Path) -> Option<TrackId> {
        self.ids.get(self.index_of(path)?).copied()
    }

    /// The size and modification time the file at `path` had when its tags in this snapshot were
    /// read. `None` when the library does not have the file, or has not read it.
    ///
    /// Take a track's tags and its stamp from the same snapshot: a later one may hold newer tags,
    /// and a change planned from old tags with a new stamp would overwrite them.
    #[must_use]
    pub fn stamp(&self, path: &Path) -> Option<FileStamp> {
        self.stamps.get(self.index_of(path)?).copied().flatten()
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        let order = self.by_path.get_or_init(|| {
            let mut order: Vec<usize> = (0..self.tracks.len()).collect();
            order.sort_unstable_by(|a, b| {
                path_bytes(&self.tracks[*a]).cmp(path_bytes(&self.tracks[*b]))
            });
            order.into_boxed_slice()
        });
        let wanted = path.as_os_str().as_bytes();
        let found = order
            .binary_search_by(|index| path_bytes(&self.tracks[*index]).cmp(wanted))
            .ok()?;
        order.get(found).copied()
    }
}

fn path_bytes(track: &Track) -> &[u8] {
    match &track.source {
        Source::File(path) => path.as_os_str().as_bytes(),
        _ => &[],
    }
}

/// A track, and the stamp its file had when its tags were read.
#[derive(Debug)]
pub(crate) struct Entry {
    track: Arc<Track>,
    stamp: Option<FileStamp>,
    /// Whether the track is under a library folder, as the catalog that has it says.
    in_folder: bool,
}

impl Entry {
    fn new(track: Arc<Track>, stamp: Option<FileStamp>) -> Self {
        // A file that could not be read has a row with its size and time but no codec: its empty
        // tags did not come from it, so a change must not be planned against them.
        let stamp = stamp.filter(|_| track.properties.codec.is_some());
        Self {
            track,
            stamp,
            in_folder: false,
        }
    }

    pub(crate) fn into_track(self) -> Arc<Track> {
        self.track
    }
}

/// Every present track by its row id, in id order: what snapshots are built from, and what the
/// writer updates as batches commit, so that publishing copies and queries nothing.
///
/// It keeps the tracks that are not in the library too, ready for when they join it: a snapshot
/// leaves them out.
#[derive(Debug, Default)]
pub(crate) struct Catalog {
    tracks: BTreeMap<i64, Entry>,
    /// Shared with each snapshot, and replaced when a folder is added or removed.
    folders: Arc<[PathBuf]>,
    /// Those of `folders` that are not there, shared as `folders` is.
    absent: Arc<[PathBuf]>,
    /// The rows that a playlist or the queue holds, which keeps a track outside every folder in
    /// the library. `None` until it is asked for, which only such a track needs.
    held: Option<HashSet<i64>>,
}

impl Catalog {
    /// A snapshot of the tracks in the library: one pointer and one stamp per track.
    pub(crate) fn snapshot(&self) -> Snapshot {
        let mut ids = Vec::with_capacity(self.tracks.len());
        let mut tracks = Vec::with_capacity(self.tracks.len());
        let mut stamps = Vec::with_capacity(self.tracks.len());
        for (&id, entry) in &self.tracks {
            if self.in_library(id, entry) {
                ids.push(TrackId(id));
                tracks.push(Arc::clone(&entry.track));
                stamps.push(entry.stamp);
            }
        }
        Snapshot {
            tracks: tracks.into(),
            ids: ids.into(),
            stamps: stamps.into(),
            by_path: OnceLock::new(),
            folders: Arc::clone(&self.folders),
            absent: Arc::clone(&self.absent),
        }
    }

    fn in_library(&self, id: i64, entry: &Entry) -> bool {
        entry.in_folder || self.held.as_ref().is_some_and(|held| held.contains(&id))
    }

    /// Whether a snapshot has the track in row `id`.
    pub(crate) fn shows(&self, id: i64) -> bool {
        self.tracks
            .get(&id)
            .is_some_and(|entry| self.in_library(id, entry))
    }

    /// Whether a track is outside every folder, so that what holds it decides whether it is in
    /// the library.
    pub(crate) fn any_outside(&self) -> bool {
        self.tracks.values().any(|entry| !entry.in_folder)
    }

    /// Whether what holds the tracks must be given before the next snapshot.
    pub(crate) fn needs_held(&self) -> bool {
        self.held.is_none() && self.any_outside()
    }

    /// Takes the rows that are held now, and says whether that may have a track join or leave.
    pub(crate) fn hold(&mut self, held: HashSet<i64>) -> bool {
        let Some(before) = self.held.replace(held) else {
            return true;
        };
        let now = self.held.as_ref();
        self.tracks.iter().any(|(id, entry)| {
            !entry.in_folder && before.contains(id) != now.is_some_and(|now| now.contains(id))
        })
    }

    /// What is held has changed, and is asked for again when it is needed.
    pub(crate) fn forget_held(&mut self) {
        self.held = None;
    }

    /// Adds a folder of the library, which was in none, and drops those inside it.
    pub(crate) fn add_folder(&mut self, folder: &Path) {
        let folders = self.folders.iter().filter(|old| !old.starts_with(folder));
        self.folders = folders.cloned().chain([folder.to_owned()]).collect();
        let absent = self.absent.iter().filter(|old| !old.starts_with(folder));
        self.absent = absent.cloned().collect();
        self.place_tracks();
    }

    /// Takes a folder out of the library.
    pub(crate) fn remove_folder(&mut self, folder: &Path) {
        let folders = self.folders.iter().filter(|old| *old != folder);
        self.folders = folders.cloned().collect();
        self.set_absent(folder, false);
        self.place_tracks();
    }

    /// Says whether a library folder is not there, and whether that is news.
    pub(crate) fn set_absent(&mut self, folder: &Path, absent: bool) -> bool {
        if self.absent.iter().any(|old| old == folder) == absent {
            return false;
        }
        let others = self.absent.iter().filter(|old| *old != folder);
        let also = absent.then(|| folder.to_owned());
        self.absent = others.cloned().chain(also).collect();
        true
    }

    /// Says of each track whether it is under a folder, after the folders changed.
    fn place_tracks(&mut self) {
        for entry in self.tracks.values_mut() {
            entry.in_folder = under_any(&entry.track, &self.folders);
        }
    }

    pub(crate) fn insert(&mut self, id: i64, mut entry: Entry) {
        entry.in_folder = under_any(&entry.track, &self.folders);
        self.tracks.insert(id, entry);
    }

    pub(crate) fn get(&self, id: i64) -> Option<&Arc<Track>> {
        self.tracks.get(&id).map(|entry| &entry.track)
    }

    pub(crate) fn remove(&mut self, id: i64) {
        self.tracks.remove(&id);
    }

    /// Gives a track its plays. A snapshot already published keeps the track as it was.
    /// Whether the catalog has the track.
    pub(crate) fn set_plays(&mut self, id: i64, plays: Option<Plays>) -> bool {
        self.tracks
            .get_mut(&id)
            .map(|entry| Arc::make_mut(&mut entry.track).plays = plays)
            .is_some()
    }
}

fn under_any(track: &Track, folders: &[PathBuf]) -> bool {
    track
        .source
        .file()
        .is_some_and(|path| folders.iter().any(|folder| path.starts_with(folder)))
}

/// An entry built from what the reader found, with its strings shared through `interner`.
pub(crate) fn built(
    read: &TrackRead,
    stamp: Option<FileStamp>,
    plays: Option<Plays>,
    interner: &mut Interner,
) -> Entry {
    let mut track = Track::new(read.track.source.clone());
    track.properties = read.track.properties.clone();
    track.plays = plays;
    track.tags = read
        .tags
        .iter()
        .map(|entry| {
            (
                FieldName::from(interner.intern(entry.field.as_str())),
                interner.keyed(&entry.value),
            )
        })
        .collect();
    Entry::new(Arc::new(track), stamp)
}

const TRACKS: &str = "SELECT id, path, duration_ns, sample_rate, channels, bit_depth, bitrate, codec, \
                      size, mtime_ns FROM track WHERE missing = 0 ORDER BY id";

const TAGS: &str = "SELECT track_id, field, value FROM tag \
                    WHERE track_id IN (SELECT id FROM track WHERE missing = 0) \
                    ORDER BY track_id, field, ordinal";

const ONE_TRACK: &str = "SELECT id, path, duration_ns, sample_rate, channels, bit_depth, bitrate, codec, \
                         size, mtime_ns FROM track WHERE id = ?1";

const ONE_TRACKS_TAGS: &str = "SELECT track_id, field, value FROM tag WHERE track_id = ?1 \
                               ORDER BY field, ordinal";

/// Every present track, from two ordered queries and one of the plays, which are read in
/// `zone`.
pub(crate) fn load(
    connection: &Connection,
    interner: &mut Interner,
    zone: &TimeZone,
) -> rusqlite::Result<Catalog> {
    let mut plays = plays::all(connection, zone)?;
    let mut track_statement = connection.prepare(TRACKS)?;
    let mut tag_statement = connection.prepare(TAGS)?;
    let track_rows =
        track_statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, track(row)?)))?;
    let mut tag_rows = tag_statement
        .query_map([], |row| {
            let (field, value) = tag_pair(row, interner)?;
            Ok((row.get::<_, i64>(0)?, field, value))
        })?
        .peekable();

    let mut catalog = Catalog {
        folders: store::folders(connection)?.into(),
        absent: store::absent_folders(connection)?.into(),
        ..Catalog::default()
    };
    for row in track_rows {
        let (id, (mut track, stamp)) = row?;
        let mut pairs = Vec::new();
        while let Some(tag) =
            tag_rows.next_if(|tag| tag.as_ref().map_or(true, |(owner, ..)| *owner == id))
        {
            let (_, field, value) = tag?;
            pairs.push((field, value));
        }
        track.tags = pairs.into_iter().collect::<Tags>();
        track.plays = plays.remove(&id);
        catalog.insert(id, Entry::new(Arc::new(track), stamp));
    }
    Ok(catalog)
}

/// One track by its row id, whether or not its file is there: for a file that has come back,
/// and for an entry whose file has not.
pub(crate) fn load_one(
    connection: &Connection,
    interner: &mut Interner,
    zone: &TimeZone,
    id: i64,
) -> rusqlite::Result<Option<Entry>> {
    let mut statement = connection.prepare(ONE_TRACK)?;
    let found = statement.query_row([id], track);
    let (mut track, stamp) = match found {
        Ok(found) => found,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(error) => return Err(error),
    };

    let mut tag_statement = connection.prepare(ONE_TRACKS_TAGS)?;
    let pairs = tag_statement
        .query_map([id], |row| tag_pair(row, interner))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    track.tags = pairs.into_iter().collect::<Tags>();
    track.plays = plays::of(connection, id, zone)?;
    Ok(Some(Entry::new(Arc::new(track), stamp)))
}

/// A tag row's field and value, borrowed from SQLite and shared through `interner`.
fn tag_pair(row: &Row<'_>, interner: &mut Interner) -> rusqlite::Result<(FieldName, Keyed)> {
    let field = row.get_ref(1)?.as_str()?;
    let value = row.get_ref(2)?.as_str()?;
    Ok((
        FieldName::from(interner.intern(field)),
        interner.keyed(value),
    ))
}

fn track(row: &Row<'_>) -> rusqlite::Result<(Track, Option<FileStamp>)> {
    let path: Vec<u8> = row.get(1)?;
    let mut track = Track::new(Source::File(PathBuf::from(OsStr::from_bytes(&path))));
    track.properties = properties(row)?;
    let stamp = scan::stamp_of(row.get(8)?, row.get(9)?);
    Ok((track, stamp))
}

fn properties(row: &Row<'_>) -> rusqlite::Result<AudioProperties> {
    let mut properties = AudioProperties::default();
    properties.duration = row
        .get::<_, Option<i64>>(2)?
        .and_then(|nanos| u64::try_from(nanos).ok())
        .map(Duration::from_nanos);
    properties.sample_rate = row.get::<_, Option<u32>>(3)?.and_then(SampleRate::new);
    properties.channels = row.get::<_, Option<u16>>(4)?.and_then(Channels::new);
    properties.bit_depth = row.get::<_, Option<u8>>(5)?.and_then(NonZeroU8::new);
    properties.bitrate_kbps = row.get::<_, Option<u32>>(6)?.and_then(NonZeroU32::new);
    properties.codec = row
        .get::<_, Option<String>>(7)?
        .and_then(|name| Codec::from_extension(&name));
    Ok(properties)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str) -> Arc<Track> {
        Arc::new(Track::new(Source::File(PathBuf::from(path))))
    }

    fn stamp_of_size(size: u64) -> FileStamp {
        FileStamp {
            size,
            modified: std::time::UNIX_EPOCH,
        }
    }

    /// A catalog whose one library folder holds every path of these tests.
    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        catalog.add_folder(Path::new("/"));
        catalog
    }

    fn paths(snapshot: &Snapshot) -> Vec<&Path> {
        let tracks = snapshot.tracks().iter();
        tracks.filter_map(|track| track.source.file()).collect()
    }

    #[test]
    fn a_track_outside_every_folder_is_shown_only_while_it_is_held() {
        let mut catalog = Catalog::default();
        catalog.add_folder(Path::new("/music"));
        catalog.insert(1, Entry::new(track("/music/a.flac"), None));
        assert!(!catalog.any_outside());
        assert!(!catalog.needs_held());

        catalog.insert(2, Entry::new(track("/other/b.flac"), None));

        assert!(catalog.any_outside());
        assert!(catalog.needs_held());
        assert!(catalog.shows(1));
        assert!(!catalog.shows(2));
        assert_eq!(paths(&catalog.snapshot()), [Path::new("/music/a.flac")]);

        assert!(catalog.hold(HashSet::from([2])));
        assert!(!catalog.needs_held());
        assert!(catalog.shows(2));
        assert_eq!(paths(&catalog.snapshot()).len(), 2);
        assert!(!catalog.hold(HashSet::from([1, 2])), "1 is in its folder");
        assert!(catalog.hold(HashSet::new()));
        assert!(!catalog.shows(2));

        catalog.forget_held();
        assert!(catalog.needs_held());
    }

    #[test]
    fn removing_a_folder_leaves_the_others_and_their_tracks() {
        let mut catalog = Catalog::default();
        catalog.add_folder(Path::new("/a"));
        catalog.add_folder(Path::new("/b"));
        catalog.insert(1, Entry::new(track("/a/one.flac"), None));
        catalog.insert(2, Entry::new(track("/b/two.flac"), None));

        catalog.remove_folder(Path::new("/a"));

        let snapshot = catalog.snapshot();
        assert_eq!(snapshot.folders(), [PathBuf::from("/b")]);
        assert_eq!(paths(&snapshot), [Path::new("/b/two.flac")]);
    }

    fn snapshot_of(paths: &[&str]) -> Snapshot {
        let mut catalog = catalog();
        for (id, path) in paths.iter().enumerate() {
            let entry = Entry::new(track(path), None);
            catalog.insert(i64::try_from(id).expect("small"), entry);
        }
        catalog.snapshot()
    }

    #[test]
    fn a_snapshot_made_from_tracks_has_the_ids_given_to_it() {
        let tracks = vec![track("/m/b.flac"), track("/m/a.flac")];
        let path = Path::new("/m/a.flac");

        let without = Snapshot::from_tracks(tracks.clone());
        let with = Snapshot::from_tracks(tracks).with_ids(vec![7, 3]);

        assert_eq!(without.id(path), None);
        assert_eq!(with.id(path), Some(TrackId(3)));
    }

    #[test]
    fn a_snapshot_made_from_tracks_holds_them_in_order() {
        let snapshot = Snapshot::from_tracks(vec![track("/m/b.flac"), track("/m/a.flac")]);

        assert_eq!(snapshot.tracks().len(), 2);
        assert_eq!(
            snapshot.tracks()[0].source,
            Source::File(PathBuf::from("/m/b.flac"))
        );
        assert!(snapshot.get(Path::new("/m/a.flac")).is_some());
        assert_eq!(snapshot.stamp(Path::new("/m/a.flac")), None);
    }

    #[test]
    fn a_snapshot_made_from_stamped_tracks_keeps_each_stamp_as_given() {
        let snapshot = Snapshot::from_stamped_tracks(vec![
            (track("/m/b.flac"), Some(stamp_of_size(2))),
            (track("/m/a.flac"), None),
        ]);

        assert_eq!(
            snapshot.stamp(Path::new("/m/b.flac")),
            Some(stamp_of_size(2))
        );
        assert_eq!(snapshot.stamp(Path::new("/m/a.flac")), None);
    }

    #[test]
    fn a_track_is_found_by_its_path_whatever_order_it_was_added_in() {
        let snapshot = snapshot_of(&["/m/c.flac", "/m/a.flac", "/m/b.mp3", "/z.flac"]);

        for path in ["/m/c.flac", "/m/a.flac", "/m/b.mp3", "/z.flac"] {
            let found = snapshot.get(Path::new(path)).expect(path);
            assert_eq!(found.source, Source::File(PathBuf::from(path)));
        }
    }

    #[test]
    fn a_path_the_library_does_not_have_is_not_found() {
        let snapshot = snapshot_of(&["/m/a.flac", "/m/c.flac"]);

        assert!(snapshot.get(Path::new("/m/b.flac")).is_none());
        assert!(snapshot.get(Path::new("/m")).is_none());
        assert!(snapshot.get(Path::new("/m/a.flac/x")).is_none());
        assert!(Snapshot::default().get(Path::new("/m/a.flac")).is_none());
    }

    #[test]
    fn each_path_has_its_own_stamp_whatever_order_it_was_added_in() {
        let mut catalog = catalog();
        for (id, path, size) in [(1, "/m/c.flac", 3), (2, "/m/a.flac", 1), (3, "/m/b.mp3", 2)] {
            let mut read = Track::new(Source::File(PathBuf::from(path)));
            read.properties.codec = Some(Codec::Flac);
            let entry = Entry::new(Arc::new(read), Some(stamp_of_size(size)));
            catalog.insert(id, entry);
        }
        let snapshot = catalog.snapshot();

        for (path, size) in [("/m/a.flac", 1), ("/m/b.mp3", 2), ("/m/c.flac", 3)] {
            assert_eq!(snapshot.stamp(Path::new(path)), Some(stamp_of_size(size)));
        }
        assert_eq!(snapshot.stamp(Path::new("/m/d.flac")), None);
    }

    #[test]
    fn tracks_stay_in_the_order_they_were_added() {
        let snapshot = snapshot_of(&["/m/c.flac", "/m/a.flac"]);

        let order: Vec<_> = snapshot
            .tracks()
            .iter()
            .map(|track| track.source.to_string())
            .collect();
        assert_eq!(order, ["/m/c.flac", "/m/a.flac"]);
    }

    #[test]
    fn a_snapshot_made_for_a_test_has_the_folders_it_is_given() {
        let snapshot = Snapshot::from_tracks(Vec::new()).with_folders(vec!["/music".into()]);

        assert_eq!(snapshot.folders(), [PathBuf::from("/music")]);
    }
}
