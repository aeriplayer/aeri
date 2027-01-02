use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aeri_core::{ChangeSet, FieldName, FileChange, FileStamp, Source, Tags, Track};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use rusqlite::Connection;

use crate::testing::{World, arrived_change};
use crate::{Edit, schema};

/// A time in 2026, `seconds` after a fixed one.
fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_780_000_000 + seconds)
}

/// Records a play, and waits until it is stored and published.
fn play(world: &World, path: &Path, began: SystemTime) {
    world
        .library
        .edit(Edit::AddPlay {
            path: path.to_owned(),
            began,
        })
        .expect("the library is open");
    world.library.session().expect("the writer answers");
}

fn plays(world: &World, path: &Path) -> u64 {
    let snapshot = Arc::clone(&world.library.snapshot().borrow());
    snapshot
        .get(path)
        .expect("the track is present")
        .play_count()
}

async fn scan(world: &World) {
    world.library.scan(world.music()).await.expect("it scans");
}

#[tokio::test]
async fn a_play_is_published_with_its_track_counted() {
    let world = World::new();
    let path = world.put("custom-field.flac", "a.flac");
    scan(&world).await;
    assert_eq!(plays(&world, &path), 0);

    play(&world, &path, at(100));
    assert_eq!(plays(&world, &path), 1);
    play(&world, &path, at(50));
    assert_eq!(plays(&world, &path), 2);
}

/// When the track at `path` was last played, and the zone it is to be read in.
fn last(world: &World, path: &Path) -> Option<ZonedDateTime> {
    let snapshot = Arc::clone(&world.library.snapshot().borrow());
    let track = snapshot.get(path).expect("the track is present");
    track.plays.as_ref().map(|plays| plays.last.clone())
}

/// The moment `at(seconds)`, to be read on the system's clock.
fn local(seconds: u64) -> ZonedDateTime {
    Timestamp::try_from(at(seconds))
        .expect("a time")
        .to_zoned_datetime(TimeZone::system())
}

#[tokio::test]
async fn the_last_play_is_the_latest_one_on_the_systems_clock_and_survives_a_restart() {
    let world = World::new();
    let path = world.put("custom-field.flac", "a.flac");
    scan(&world).await;
    assert_eq!(last(&world, &path), None);

    play(&world, &path, at(100));
    play(&world, &path, at(50));

    let found = last(&world, &path).expect("it was played");
    assert_eq!(found, local(100));
    assert_eq!(found.time_zone(), &TimeZone::system());

    let world = world.reopened();

    assert_eq!(last(&world, &path), Some(local(100)));
}

#[test]
fn the_last_play_reads_on_the_clock_of_its_zone_across_a_change_of_clocks() {
    let pacific = TimeZone::posix("PST8PDT,M3.2.0,M11.1.0").expect("a zone");
    let mut connection = Connection::open_in_memory().expect("opens");
    schema::MIGRATIONS
        .to_latest(&mut connection)
        .expect("the migrations apply");
    connection
        .execute_batch("INSERT INTO track (id, path, size, mtime_ns) VALUES (1, x'2f61', 1, 1);")
        .expect("inserted");
    let read = |connection: &Connection| {
        let found = super::of(connection, 1, &pacific).expect("read")?;
        Some(found.last.strftime("%Y-%m-%d %H:%M:%S").to_string())
    };
    assert_eq!(read(&connection), None);

    // November 1, 2026: 01:50 daylight time, then a quarter of an hour later, 01:05 standard.
    for (seconds, shown) in [
        (1_793_523_000, "2026-11-01 01:50:00"),
        (1_793_523_900, "2026-11-01 01:05:00"),
    ] {
        super::record(&connection, 1, UNIX_EPOCH + Duration::from_secs(seconds)).expect("stored");
        assert_eq!(read(&connection).as_deref(), Some(shown));
    }
}

#[tokio::test]
async fn a_play_says_that_the_library_changed() {
    let directory = tempfile::tempdir().expect("a directory");
    let (events, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let library =
        crate::Library::open(&directory.path().join("library.db"), events).expect("opens");
    let music = directory
        .path()
        .canonicalize()
        .expect("it exists")
        .join("music");
    fs_err::create_dir(&music).expect("made");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/custom-field.flac");
    fs_err::copy(fixture, music.join("a.flac")).expect("copied");
    library.scan(music.clone()).await.expect("scans");
    library.session().expect("the writer answers");
    assert!(arrived_change(&mut inbox).is_some(), "the scan");

    library
        .edit(Edit::AddPlay {
            path: music.join("a.flac"),
            began: at(1),
        })
        .expect("the library is open");
    library.session().expect("the writer answers");

    assert!(arrived_change(&mut inbox).is_some());
}

#[tokio::test]
async fn each_play_is_stored_with_the_time_it_began() {
    let world = World::new();
    let path = world.put("custom-field.flac", "a.flac");
    play(&world, &path, at(100));
    play(&world, &path, at(50));

    let stored: Vec<i64> = world
        .raw()
        .prepare("SELECT began_ns FROM play ORDER BY rowid")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get(0))
                .and_then(Iterator::collect)
        })
        .expect("the plays are read");

    assert_eq!(
        stored,
        [1_780_000_100_000_000_000, 1_780_000_050_000_000_000]
    );
}

#[tokio::test]
async fn plays_survive_a_restart() {
    let world = World::new();
    let path = world.put("custom-field.flac", "a.flac");
    scan(&world).await;
    play(&world, &path, at(1));

    let world = world.reopened();

    assert_eq!(plays(&world, &path), 1);
}

#[tokio::test]
async fn plays_survive_a_rescan_of_a_changed_file() {
    let world = World::new();
    let path = world.put("custom-field.flac", "a.flac");
    scan(&world).await;
    play(&world, &path, at(1));

    world.put("flac-picard-totals.flac", "a.flac");
    scan(&world).await;

    assert_eq!(plays(&world, &path), 1);
}

#[tokio::test]
async fn plays_survive_a_tag_write() {
    let world = World::new();
    let path = world.put("flac-picard-totals.flac", "a.flac");
    scan(&world).await;
    play(&world, &path, at(1));
    let before = Arc::clone(&world.library.snapshot().borrow());
    let tags = before.get(&path).expect("it is there").tags.clone();
    let after: Tags = tags
        .iter()
        .flat_map(|(name, values)| values.iter().map(|value| (name.clone(), Arc::clone(value))))
        .chain([(FieldName::from("MOOD"), Arc::from("calm"))])
        .collect();
    let stamp = FileStamp::of(&fs_err::metadata(&path).expect("it is there")).expect("a time");
    let change = FileChange::tags(path.clone(), stamp, tags, after).expect("the tags differ");

    let report = world
        .library
        .apply(Arc::new(ChangeSet::new([change]).expect("one change")))
        .await
        .expect("it is written");

    assert_eq!(report.applied.len(), 1, "{report:?}");
    assert_eq!(plays(&world, &path), 1);
}

#[tokio::test]
async fn plays_survive_a_file_that_goes_missing_and_returns() {
    let world = World::new();
    let path = world.put("custom-field.flac", "a.flac");
    scan(&world).await;
    play(&world, &path, at(1));
    for returns_as in ["custom-field.flac", "flac-picard-totals.flac"] {
        world.keep_music_there();
        fs_err::remove_file(&path).expect("it is removed");
        scan(&world).await;
        world.put(returns_as, "a.flac");
        scan(&world).await;

        assert_eq!(plays(&world, &path), 1, "{returns_as}");
    }
}

#[tokio::test]
async fn a_track_that_joins_another_gives_it_its_plays() {
    let world = World::new();
    let old = world.put("custom-field.flac", "old.flac");
    scan(&world).await;
    play(&world, &old, at(10));
    let new = world.put("flac-picard-totals.flac", "new.flac");
    scan(&world).await;
    play(&world, &new, at(5));
    play(&world, &new, at(7));
    fs_err::remove_file(&old).expect("it is removed");

    world
        .library
        .reconnect(old.clone(), new.clone())
        .await
        .expect("it reconnects");

    assert_eq!(plays(&world, &new), 3);
    assert_eq!(last(&world, &new), Some(local(10)), "the later of the two");
    // A play that names the path from before the move is the moved track's.
    play(&world, &old, at(20));
    assert_eq!(plays(&world, &new), 4);
}

#[tokio::test]
async fn a_play_of_a_file_the_library_has_not_seen_is_kept_for_it() {
    let world = World::new();
    let path = world.music().join("a.flac");

    play(&world, &path, at(1));
    world.put("custom-field.flac", "a.flac");
    scan(&world).await;

    assert_eq!(plays(&world, &path), 1);
}

#[test]
fn a_database_from_before_plays_opens_with_its_tracks_never_played() {
    let directory = tempfile::tempdir().expect("a directory");
    let database = directory.path().join("library.db");
    let mut connection = Connection::open(&database).expect("opens");
    schema::MIGRATIONS
        .to_version(&mut connection, 8)
        .expect("the first eight apply");
    connection
        .execute_batch(
            "INSERT INTO track (id, path, size, mtime_ns) VALUES (1, x'2f61', 1, 1); \
             INSERT INTO root (path) VALUES (x'2f61');",
        )
        .expect("inserted");
    drop(connection);

    let library = crate::Library::open(&database, crate::testing::silent()).expect("it opens");

    let snapshot = Arc::clone(&library.snapshot().borrow());
    let tracks: Vec<&Track> = snapshot.tracks().iter().map(AsRef::as_ref).collect();
    assert_eq!(tracks, [&Track::new(Source::File("/a".into()))]);
}
