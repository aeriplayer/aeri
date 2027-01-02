mod rescan;

use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use aeri_core::{Codec, Source};
use rusqlite::Connection;

use super::*;
use crate::schema;
use crate::session::{Resume, State, StoredItem};
use crate::testing::{fixture, on_read_under, silent};

/// Keeps the message of each warning logged while it is the thread's subscriber.
struct Warnings(Arc<Mutex<Vec<String>>>);

/// Takes the message out of an event.
struct Message(String);

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl tracing::Subscriber for Warnings {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() == tracing::Level::WARN {
            let mut message = Message(String::new());
            event.record(&mut message);
            self.0.lock().expect("no test panics here").push(message.0);
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

fn warnings_while(work: impl FnOnce()) -> Vec<String> {
    let warnings = Arc::default();
    tracing::subscriber::with_default(Warnings(Arc::clone(&warnings)), work);
    let mut warnings = warnings.lock().expect("no test panics here");
    std::mem::take(&mut *warnings)
}

const PATIENCE: Duration = Duration::from_secs(10);

/// A temporary directory, removed when it goes out of scope.
struct Tree(tempfile::TempDir);

impl Tree {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("the temporary directory is created"))
    }

    fn database(&self) -> PathBuf {
        self.0.path().join("library.db")
    }
}

fn raw(path: &Path) -> Connection {
    Connection::open(path).expect("the database opens")
}

fn user_version(connection: &Connection) -> u32 {
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("the version is readable")
}

fn pragma_text(connection: &Connection, name: &str) -> String {
    connection
        .pragma_query_value(None, name, |row| row.get::<_, rusqlite::types::Value>(0))
        .map(|value| match value {
            rusqlite::types::Value::Text(text) => text,
            rusqlite::types::Value::Integer(number) => number.to_string(),
            other => format!("{other:?}"),
        })
        .expect("the pragma is readable")
}

fn insert_track(connection: &Connection, id: i64, path: &[u8], missing: i64) {
    connection
        .execute(
            "INSERT INTO track (id, path, size, mtime_ns, missing) VALUES (?1, ?2, 1, 1, ?3)",
            rusqlite::params![id, path, missing],
        )
        .expect("the track is inserted");
}

fn insert_tag(connection: &Connection, id: i64, field: &str, ordinal: i64, value: &str) {
    connection
        .execute(
            "INSERT INTO tag (track_id, field, ordinal, value, source_key) VALUES (?1, ?2, ?3, ?4, ?2)",
            rusqlite::params![id, field, ordinal, value],
        )
        .expect("the tag is inserted");
}

/// Puts every row in the queue, so that each is in the library though it is under no folder.
fn queue_all(connection: &Connection) {
    connection
        .execute(
            "INSERT INTO queue (position, track_id) SELECT id, id FROM track",
            [],
        )
        .expect("the tracks are queued");
}

fn tracks(library: &Library) -> Vec<Arc<Track>> {
    library.snapshot().borrow().tracks().to_vec()
}

#[test]
fn a_new_database_is_created_at_the_current_version_with_an_empty_snapshot() {
    let tree = Tree::new();

    let library = Library::open(&tree.database(), silent()).expect("a new database opens");

    assert_eq!(tracks(&library), Vec::new());
    drop(library);
    let connection = raw(&tree.database());
    assert_eq!(user_version(&connection), 12);
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get(0))
                .and_then(Iterator::collect)
        })
        .expect("the tables are listed");
    assert_eq!(
        tables,
        [
            "play",
            "player_state",
            "playlist",
            "playlist_entry",
            "queue",
            "root",
            "tag",
            "track"
        ]
    );
}

#[test]
fn reopening_keeps_the_version_and_does_not_migrate_again() {
    let tree = Tree::new();
    drop(Library::open(&tree.database(), silent()).expect("a new database opens"));

    let library = Library::open(&tree.database(), silent()).expect("the database reopens");

    drop(library);
    assert_eq!(user_version(&raw(&tree.database())), 12);
}

#[test]
fn a_database_from_a_newer_aeri_is_refused_and_left_alone() {
    let tree = Tree::new();
    raw(&tree.database())
        .pragma_update(None, "user_version", 99)
        .expect("the version is set");

    let error = Library::open(&tree.database(), silent()).expect_err("a newer schema is refused");

    assert!(
        matches!(
            &error,
            LibraryError::NewerSchema {
                found: 99,
                supported: 12,
                ..
            }
        ),
        "{error:?}"
    );
    let connection = raw(&tree.database());
    assert_eq!(user_version(&connection), 99);
    let tables: i64 = connection
        .query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))
        .expect("the catalog is readable");
    assert_eq!(tables, 0);
}

#[test]
fn a_path_that_cannot_be_opened_is_a_database_error_naming_it() {
    let tree = Tree::new();
    let path = tree.0.path().join("missing-directory").join("library.db");

    let error = Library::open(&path, silent()).expect_err("the directory does not exist");

    assert!(matches!(&error, LibraryError::Database { .. }), "{error:?}");
    assert!(error.to_string().contains("missing-directory"), "{error}");
}

#[test]
fn a_file_that_is_not_a_database_is_a_database_error() {
    let tree = Tree::new();
    fs_err::write(
        tree.database(),
        b"this is not a database, and is long enough to be read as one",
    )
    .expect("the file is written");

    let error = Library::open(&tree.database(), silent()).expect_err("the file is not a database");

    assert!(matches!(&error, LibraryError::Database { .. }), "{error:?}");
}

#[test]
fn the_connection_uses_the_documented_settings() {
    let tree = Tree::new();

    let connection = schema::connect(&tree.database()).expect("the database opens");

    assert_eq!(pragma_text(&connection, "journal_mode"), "wal");
    assert_eq!(pragma_text(&connection, "synchronous"), "1");
    assert_eq!(pragma_text(&connection, "temp_store"), "2");
    assert_eq!(pragma_text(&connection, "foreign_keys"), "1");
}

#[test]
fn the_journal_mode_is_stored_in_the_file() {
    let tree = Tree::new();
    drop(Library::open(&tree.database(), silent()).expect("a new database opens"));

    assert_eq!(pragma_text(&raw(&tree.database()), "journal_mode"), "wal");
}

#[test]
fn a_tag_for_a_track_that_does_not_exist_is_refused() {
    let tree = Tree::new();
    let connection = schema::connect(&tree.database()).expect("the database opens");

    let result = connection.execute(
        "INSERT INTO tag (track_id, field, ordinal, value, source_key) VALUES (1, 'TITLE', 0, 'x', 'TITLE')",
        [],
    );

    assert!(result.is_err());
}

#[test]
fn a_value_of_the_wrong_type_is_refused() {
    let tree = Tree::new();
    let connection = schema::connect(&tree.database()).expect("the database opens");

    let result = connection.execute(
        "INSERT INTO track (path, size, mtime_ns) VALUES (x'61', 'large', 1)",
        [],
    );

    assert!(result.is_err());
}

#[test]
fn deleting_a_track_deletes_its_tags() {
    let tree = Tree::new();
    let connection = schema::connect(&tree.database()).expect("the database opens");
    insert_track(&connection, 1, b"a.flac", 0);
    insert_tag(&connection, 1, "TITLE", 0, "x");

    connection
        .execute("DELETE FROM track WHERE id = 1", [])
        .expect("the track is deleted");

    let tags: i64 = connection
        .query_row("SELECT count(*) FROM tag", [], |row| row.get(0))
        .expect("the tags are counted");
    assert_eq!(tags, 0);
}

#[test]
fn the_snapshot_holds_present_tracks_with_their_properties_and_tags() {
    let tree = Tree::new();
    drop(Library::open(&tree.database(), silent()).expect("a new database opens"));
    let connection = raw(&tree.database());
    insert_track(&connection, 1, b"b/two.flac", 0);
    insert_track(&connection, 2, b"a/one.mp3", 0);
    connection
        .execute(
            "UPDATE track SET duration_ns = 1500000000, sample_rate = 44100, channels = 2, \
             bit_depth = 16, bitrate = 320, codec = 'mp3' WHERE id = 2",
            [],
        )
        .expect("the properties are set");
    insert_tag(&connection, 2, "ARTIST", 1, "second");
    insert_tag(&connection, 2, "ARTIST", 0, "first");
    insert_tag(&connection, 2, "TITLE", 0, "Song");
    insert_tag(&connection, 1, "TITLE", 0, "Other");
    queue_all(&connection);
    drop(connection);

    let library = Library::open(&tree.database(), silent()).expect("the database reopens");

    let tracks = tracks(&library);
    let sources: Vec<_> = tracks.iter().map(|track| track.source.clone()).collect();
    assert_eq!(
        sources,
        [
            Source::File("b/two.flac".into()),
            Source::File("a/one.mp3".into())
        ]
    );
    assert_eq!(tracks[0].properties, aeri_core::AudioProperties::default());
    assert_eq!(tracks[0].tags.title(), Some("Other"));
    let song = &tracks[1];
    assert_eq!(song.properties.duration, Some(Duration::from_millis(1500)));
    assert_eq!(
        song.properties.sample_rate.map(aeri_core::SampleRate::get),
        Some(44_100)
    );
    assert_eq!(
        song.properties.channels.map(aeri_core::Channels::get),
        Some(2)
    );
    assert_eq!(
        song.properties.bit_depth.map(std::num::NonZeroU8::get),
        Some(16)
    );
    assert_eq!(
        song.properties.bitrate_kbps.map(std::num::NonZeroU32::get),
        Some(320)
    );
    assert_eq!(song.properties.codec, Some(Codec::Mp3));
    let artists: Vec<&str> = song
        .tags
        .get("artist")
        .iter()
        .map(|value| &**value)
        .collect();
    assert_eq!(artists, ["first", "second"]);
    assert_eq!(song.tags.title(), Some("Song"));
}

#[test]
fn a_missing_track_is_not_in_the_snapshot() {
    let tree = Tree::new();
    drop(Library::open(&tree.database(), silent()).expect("a new database opens"));
    let connection = raw(&tree.database());
    insert_track(&connection, 1, b"here.flac", 0);
    insert_track(&connection, 2, b"gone.flac", 1);
    insert_tag(&connection, 1, "TITLE", 0, "here");
    insert_tag(&connection, 2, "TITLE", 0, "gone");
    queue_all(&connection);
    drop(connection);

    let library = Library::open(&tree.database(), silent()).expect("the database reopens");

    let tracks = tracks(&library);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].tags.title(), Some("here"));
}

#[test]
fn a_path_that_is_not_utf8_survives_the_round_trip() {
    let tree = Tree::new();
    drop(Library::open(&tree.database(), silent()).expect("a new database opens"));
    let bytes: &[u8] = b"\xff\xfe.flac";
    insert_track(&raw(&tree.database()), 1, bytes, 0);

    queue_all(&raw(&tree.database()));

    let library = Library::open(&tree.database(), silent()).expect("the database reopens");

    let Source::File(path) = &tracks(&library)[0].source else {
        panic!("a file source");
    };
    assert_eq!(path.as_os_str().as_bytes(), bytes);
}

#[test]
fn a_property_that_makes_no_sense_is_unknown() {
    let tree = Tree::new();
    drop(Library::open(&tree.database(), silent()).expect("a new database opens"));
    let connection = raw(&tree.database());
    insert_track(&connection, 1, b"a.flac", 0);
    connection
        .execute(
            "UPDATE track SET sample_rate = 0, channels = 0, bit_depth = 0, bitrate = 0, codec = 'ogg'",
            [],
        )
        .expect("the properties are set");
    queue_all(&connection);
    drop(connection);

    let library = Library::open(&tree.database(), silent()).expect("the database reopens");

    assert_eq!(
        tracks(&library)[0].properties,
        aeri_core::AudioProperties::default()
    );
}

#[test]
fn a_job_sent_after_the_writer_has_exited_is_an_error_not_a_panic() {
    let tree = Tree::new();
    let library = Library::open(&tree.database(), silent()).expect("a new database opens");
    let jobs = library.inner.jobs.clone();

    drop(library);

    assert!(jobs.send(Job::Shutdown).is_err());
}

#[test]
fn dropping_the_last_handle_joins_the_writer_even_while_a_sender_is_held() {
    let tree = Tree::new();
    let library = Library::open(&tree.database(), silent()).expect("a new database opens");
    let _held = library.inner.jobs.clone();
    let (done, finished) = channel();
    let dropper = thread::Builder::new()
        .name("test-dropper".into())
        .spawn(move || {
            drop(library);
            done.send(()).expect("the test is listening");
        })
        .expect("the thread starts");

    finished
        .recv_timeout(PATIENCE)
        .expect("the drop returns once the writer has exited");

    dropper.join().expect("the dropper finishes");
}

#[tokio::test]
async fn edits_sent_during_a_rescan_are_stored_when_the_library_closes_before_it_ends() {
    let tree = Tree::new();
    let music = fs_err::canonicalize(tree.0.path())
        .expect("the directory resolves")
        .join("music");
    fs_err::create_dir(&music).expect("the music directory is made");
    let library = Library::open_quiet(&tree.database(), Duration::from_millis(100), silent())
        .expect("a new database opens");
    library
        .scan(music.clone())
        .await
        .expect("the empty root is scanned");
    let song = music.join("song.flac");
    let (reading, started) = channel();
    let (release, released) = channel::<()>();
    let released = Mutex::new(released);
    on_read_under(&music, move || {
        reading.send(()).expect("the test listens");
        // Held until the test drops its end.
        assert!(
            released
                .lock()
                .expect("nothing panics with it")
                .recv()
                .is_err()
        );
    });
    fs_err::copy(fixture("no-tags.flac"), &song).expect("the fixture is copied");
    started
        .recv_timeout(PATIENCE)
        .expect("the watcher starts a rescan");

    for edit in [
        Edit::CreatePlaylist {
            id: 1,
            name: "draft".into(),
        },
        Edit::CreatePlaylist {
            id: 2,
            name: "other".into(),
        },
        Edit::RenamePlaylist {
            playlist: 1,
            name: "final".into(),
        },
    ] {
        library.edit(edit).expect("the edit is queued");
    }
    // What the drop below sends, sent before the read goes on, so that the scan cannot end first.
    library
        .inner
        .jobs
        .send(Job::Shutdown)
        .expect("the writer is running");
    drop(release);
    drop(library);

    let session = Library::open(&tree.database(), silent())
        .and_then(|library| library.session())
        .expect("the database reopens");
    let names: Vec<&str> = session
        .playlists
        .iter()
        .map(|playlist| playlist.name.as_str())
        .collect();
    assert_eq!(names, ["final", "other"]);
}

#[test]
fn closing_during_an_add_reads_no_further_file_and_stores_none() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let world = crate::testing::World::new();
    let cores = std::thread::available_parallelism().expect("known").get();
    let paths: Vec<PathBuf> = (0..cores * 4)
        .map(|number| world.put("id3v24-multi-artist.mp3", &format!("{number}.mp3")))
        .collect();
    let reads = Arc::new(AtomicUsize::new(0));
    let (reading, started) = channel();
    let (release, released) = channel::<()>();
    let released = Mutex::new(released);
    on_read_under(&world.music(), {
        let reads = Arc::clone(&reads);
        move || {
            reads.fetch_add(1, Ordering::SeqCst);
            reading.send(()).ok();
            // Until the test drops its end.
            let _gone = released.lock().expect("not poisoned").recv();
        }
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let jobs = world.library.inner.jobs.clone();
    let library = world.library.clone();
    let running = runtime.spawn(async move { library.tracks(paths).await });
    runtime.block_on(tokio::task::yield_now());
    started.recv_timeout(PATIENCE).expect("the add reads");
    // What the drop below sends, sent first so that the writer has stopped the add before a
    // read goes on.
    jobs.send(Job::Shutdown).expect("the writer is running");
    while !jobs.is_closed() {
        std::thread::yield_now();
    }

    drop(release);
    let answered = runtime.block_on(running).expect("joined");

    assert!(
        matches!(answered, Err(LibraryError::Stopped)),
        "{answered:?}"
    );
    assert!(
        reads.load(Ordering::SeqCst) <= cores,
        "{reads:?} files read"
    );
    assert_eq!(
        world
            .raw()
            .query_row("SELECT count(*) FROM track", [], |row| row.get::<_, i64>(0))
            .expect("counted"),
        0
    );
}

/// Adds a file that aeri trashes once the add has read it, and that is put back before the add
/// stores it when `put_back`. Returns the added track's source, its path, and the tracks present.
fn add_and_trash(put_back: bool) -> (Source, PathBuf, usize) {
    let world = crate::testing::World::rooted();
    let path = world.put("id3v24-multi-artist.mp3", "a.mp3");
    let held = crate::testing::Held::at_first_read(&world.music());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let library = world.library.clone();
    let added = path.clone();
    let running = runtime.spawn(async move { library.tracks(vec![added]).await });
    runtime.block_on(tokio::task::yield_now());
    held.first();

    // What the apply thread does once the system has taken a file.
    fs_err::remove_file(&path).expect("it is gone");
    let (done, stored) = oneshot::channel();
    world
        .library
        .inner
        .jobs
        .send(
            Request::Trashed {
                paths: vec![path.clone()],
                done,
            }
            .into(),
        )
        .expect("the writer is running");
    stored
        .blocking_recv()
        .expect("the writer answers")
        .expect("it is stored");
    if put_back {
        world.put("id3v24-multi-artist.mp3", "a.mp3");
    }
    drop(held);
    let tracks = runtime
        .block_on(running)
        .expect("joined")
        .expect("it resolves");

    (tracks[0].source.clone(), path, world.snapshot().len())
}

#[test]
fn a_file_trashed_after_an_add_read_it_gets_a_track_marked_missing() {
    let (source, path, present) = add_and_trash(false);

    assert_eq!(source, Source::File(path));
    assert_eq!(present, 0);
}

#[test]
fn a_file_put_back_from_the_trash_before_an_add_stores_it_is_there() {
    let (source, path, present) = add_and_trash(true);

    assert_eq!(source, Source::File(path));
    assert_eq!(present, 1);
}

#[test]
fn closing_waits_for_the_read_an_add_has_under_way() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let world = crate::testing::World::new();
    let path = world.put("id3v24-multi-artist.mp3", "a.mp3");
    let read = Arc::new(AtomicBool::new(false));
    let (reading, started) = channel();
    let (release, released) = channel::<()>();
    let released = Mutex::new(released);
    on_read_under(&world.music(), {
        let read = Arc::clone(&read);
        move || {
            reading.send(()).ok();
            // Until the test drops its end.
            let _gone = released.lock().expect("not poisoned").recv();
            // Long enough that a close that did not wait would be done first.
            thread::sleep(Duration::from_millis(200));
            read.store(true, Ordering::SeqCst);
        }
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let library = world.library.clone();
    runtime.spawn(async move { library.tracks(vec![path]).await });
    runtime.block_on(tokio::task::yield_now());
    started.recv_timeout(PATIENCE).expect("the add reads");

    drop(release);
    // Drops the add's handle, so that the world's is the last.
    drop(runtime);
    drop(world.library);

    assert!(read.load(Ordering::SeqCst));
}

#[test]
fn a_clone_keeps_the_writer_running_until_the_last_handle_goes() {
    let tree = Tree::new();
    let library = Library::open(&tree.database(), silent()).expect("a new database opens");
    let clone = library.clone();
    let jobs = library.inner.jobs.clone();

    drop(library);

    assert!(!jobs.is_closed());
    drop(clone);
    assert!(jobs.is_closed());
}

#[test]
fn the_snapshot_channel_closes_with_the_writer() {
    let tree = Tree::new();
    let library = Library::open(&tree.database(), silent()).expect("a new database opens");
    let snapshot = library.snapshot();

    drop(library);

    assert!(snapshot.has_changed().is_err());
}

#[test]
fn the_writer_keeps_running_until_it_is_told_to_stop() {
    let tree = Tree::new();
    let library = Library::open(&tree.database(), silent()).expect("a new database opens");
    let jobs = library.inner.jobs.clone();

    let deadline = std::time::Instant::now() + Duration::from_millis(200);
    while std::time::Instant::now() < deadline {
        assert!(!jobs.is_closed(), "the writer exited before Shutdown");
        thread::yield_now();
    }

    drop(library);
    assert!(jobs.is_closed());
}

#[test]
fn a_database_that_can_use_the_journal_logs_nothing() {
    let tree = Tree::new();

    let warnings = warnings_while(|| {
        schema::connect(&tree.database()).expect("the database opens");
    });

    assert_eq!(warnings.len(), 0);
}

#[test]
fn a_database_that_cannot_use_the_journal_logs_one_warning() {
    let connection = Connection::open_in_memory().expect("an in-memory database opens");

    let warnings = warnings_while(|| {
        schema::configure(&connection).expect("the settings apply");
    });

    assert_eq!(warnings.len(), 1);
}

#[tokio::test]
async fn a_snapshot_has_the_folders_the_library_was_given_and_keeps_them() {
    let tree = Tree::new();
    let music = tree.0.path().join("music");
    fs_err::create_dir(&music).expect("the folder");
    let canonical = fs_err::canonicalize(&music).expect("it exists");
    let library = Library::open(&tree.database(), silent()).expect("opens");
    let snapshot = library.snapshot();
    assert_eq!(snapshot.borrow().folders(), [] as [PathBuf; 0]);

    // Nothing is in it: the folder shows all the same.
    library.scan(music.clone()).await.expect("scans");
    assert_eq!(
        snapshot.borrow().folders(),
        std::slice::from_ref(&canonical)
    );
    library.scan(music).await.expect("scans again");
    assert_eq!(
        snapshot.borrow().folders(),
        std::slice::from_ref(&canonical)
    );
    drop(library);

    let library = Library::open(&tree.database(), silent()).expect("opens");
    assert_eq!(library.snapshot().borrow().folders(), [canonical]);
}

/// A store with one track, at `/music/a.flac`, and a play of it to store.
fn store_and_play(tree: &Tree) -> (Store, watch::Receiver<Arc<Snapshot>>, Edit) {
    let connection = schema::connect(&tree.database()).expect("the database opens");
    connection
        .execute(
            "INSERT INTO track (id, path, size, mtime_ns) VALUES (1, ?1, 1, 1)",
            [b"/music/a.flac"],
        )
        .expect("the track is inserted");
    // A library folder that holds the track.
    connection
        .execute("INSERT INTO root (path) VALUES (x'2f')", [])
        .expect("the folder is inserted");
    let (store, snapshots) = Store::open(connection).expect("the store opens");
    let play = Edit::AddPlay {
        path: "/music/a.flac".into(),
        began: std::time::UNIX_EPOCH,
    };
    (store, snapshots, play)
}

fn rename_table(store: &Store, from: &str, to: &str) {
    store
        .connection
        .execute(&format!("ALTER TABLE {from} RENAME TO {to}"), [])
        .expect("the table is renamed");
}

#[test]
fn a_play_that_is_stored_but_not_shown_is_logged_as_stored_and_shows_at_the_next_change() {
    let tree = Tree::new();
    let (mut store, snapshots, play) = store_and_play(&tree);
    // A rebuild of the catalog reads this table, and storing a play does not.
    store.distrust();
    rename_table(&store, "tag", "hidden");

    let warnings = warnings_while(|| store_edits(&mut store, std::slice::from_ref(&play)));

    assert_eq!(
        warnings,
        ["a play is stored but not shown yet; its count shows at the next change"]
    );
    rename_table(&store, "hidden", "tag");
    store.publish().expect("publishes");
    let track = Arc::clone(&snapshots.borrow().tracks()[0]);
    let plays = track.plays.as_ref().expect("it was played");
    assert_eq!(plays.count.get(), 1);
}

#[test]
fn a_play_that_is_not_stored_is_logged_as_not_written() {
    let tree = Tree::new();
    let (mut store, _snapshots, play) = store_and_play(&tree);
    rename_table(&store, "track", "hidden");

    let warnings = warnings_while(|| store_edits(&mut store, std::slice::from_ref(&play)));

    assert_eq!(
        warnings,
        ["a change to the stored player state was not written"]
    );
}

/// A library with the folders `a` and `b` in it, each with one track.
async fn world_of_two_folders() -> (crate::testing::World, PathBuf, PathBuf) {
    let world = crate::testing::World::new();
    let (a, b) = (world.music().join("a"), world.music().join("b"));
    world.put("no-tags.flac", "a/one.flac");
    world.put("no-tags.flac", "b/two.flac");
    for folder in [&a, &b] {
        world.library.scan(folder.clone()).await.expect("scans");
    }
    (world, a, b)
}

#[tokio::test]
async fn removing_a_folder_takes_its_tracks_out_and_leaves_the_others() {
    let (world, a, b) = world_of_two_folders().await;

    world.library.remove_folder(a).await.expect("removes it");

    for world in [&world.snapshot(), &world.reopened().snapshot()] {
        let paths: Vec<_> = world
            .iter()
            .filter_map(|track| track.source.file())
            .collect();
        assert_eq!(paths, [b.join("two.flac")]);
    }
}

#[tokio::test]
async fn removing_what_is_not_a_library_folder_changes_nothing() {
    let (world, a, b) = world_of_two_folders().await;

    let refused = world.library.remove_folder(world.music()).await;

    assert!(
        matches!(&refused, Err(LibraryError::NotAFolder { path }) if *path == world.music()),
        "{refused:?}"
    );
    assert_eq!(world.library.snapshot().borrow().folders(), [a, b]);
    assert_eq!(world.snapshot().len(), 2);
}

#[tokio::test]
async fn a_rescan_of_a_folder_the_library_does_not_have_adds_nothing() {
    let world = crate::testing::World::new();
    world.put("no-tags.flac", "a.flac");
    let (reply, answer) = oneshot::channel();
    let rescan = Job::Scan {
        root: world.music(),
        reply,
        origin: Origin::Rescan,
    };

    world.library.inner.jobs.send(rescan).expect("running");
    let report = answer.await.expect("answered").expect("it succeeds");

    assert_eq!(report, ScanReport::default());
    assert_eq!(
        world.library.snapshot().borrow().folders(),
        [] as [PathBuf; 0]
    );
}

#[tokio::test]
async fn a_scan_that_had_read_everything_when_its_folder_was_removed_answers_as_stopped() {
    let world = crate::testing::World::new();
    world.put("no-tags.flac", "a.flac");
    world.put("no-tags.flac", "b.flac");
    // Held with the last file open: the scanner does not look again whether to stop.
    let held = crate::testing::Held::under(&world.music());
    let (library, music) = (world.library.clone(), world.music());
    let scan = tokio::spawn(async move { library.scan(music).await });
    // The runtime has one thread: without this, the scan is not sent while the test waits.
    tokio::task::yield_now().await;
    held.first();

    world
        .library
        .remove_folder(world.music())
        .await
        .expect("removes it");
    drop(held);

    let report = scan.await.expect("joined").expect("it answers");
    assert!(report.stopped, "{report:?}");
}

#[test]
fn a_play_of_a_track_outside_the_library_publishes_nothing() {
    let tree = Tree::new();
    let connection = schema::connect(&tree.database()).expect("the database opens");
    insert_track(&connection, 1, b"/music/a.flac", 0);
    let (mut store, _snapshots) = Store::open(connection).expect("the store opens");
    let before = store.published();
    let play = Edit::AddPlay {
        path: "/music/a.flac".into(),
        began: std::time::UNIX_EPOCH,
    };

    store_edits(&mut store, &[play]);

    assert_eq!(store.published(), before);
}

#[test]
fn only_an_edit_of_the_playlists_the_queue_or_what_plays_changes_what_is_held() {
    let renamed = Edit::RenamePlaylist {
        playlist: 1,
        name: "name".into(),
    };
    assert!(!renamed.changes_what_is_held());
    assert!(Edit::DeletePlaylist { playlist: 1 }.changes_what_is_held());
}

#[tokio::test]
async fn a_track_that_one_action_lets_go_of_and_takes_up_never_leaves_the_library() {
    let world = crate::testing::World::new();
    let path = world.music().join("a.flac");
    let queued = Edit::SetQueue(vec![StoredItem::Track(path.clone())]);
    world.library.edit(queued).expect("the library runs");
    world.library.settled().await.expect("the library runs");
    world.put("no-tags.flac", "a.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    let mut snapshot = world.library.snapshot();
    assert_eq!(snapshot.borrow_and_update().tracks().len(), 1);

    // As when it starts to play: it leaves the queue and is what is playing.
    let playing = Edit::SetState(State {
        active: None,
        cursor: None,
        resume: Some(Resume {
            item: StoredItem::Track(path),
            position: Duration::ZERO,
        }),
        order: aeri_core::PlaybackOrder::Default,
        volume: aeri_core::Volume::UNITY,
        replay_gain: aeri_core::ReplayGainMode::Off,
    });
    world
        .library
        .edits(vec![Edit::SetQueue(Vec::new()), playing])
        .expect("the library runs");
    world.library.settled().await.expect("the library runs");

    assert!(!snapshot.has_changed().expect("the library runs"));
    assert_eq!(world.snapshot().len(), 1);
}
