use std::future::{self, Future};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use aeri_core::Source;
use tokio::sync::oneshot;

use crate::testing::{Held, World, fixture, panic_on_read};

fn missing_flag(world: &World, path: &std::path::Path) -> Option<i64> {
    world
        .raw()
        .query_row(
            "SELECT missing FROM track WHERE path = ?1",
            [std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())],
            |row| row.get(0),
        )
        .ok()
}

/// Polls `future` once, for what it does when polled: nothing is woken.
fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn rows(world: &World) -> i64 {
    world
        .raw()
        .query_row("SELECT COUNT(*) FROM track", [], |row| row.get(0))
        .expect("the rows are counted")
}

#[tokio::test]
async fn a_file_the_library_has_not_read_is_read_and_stored() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].source, Source::File(path.clone()));
    assert!(tracks[0].tags.title().is_some());
    assert_eq!(missing_flag(&world, &path), Some(0));
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn an_add_given_up_while_it_reads_stores_nothing() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");
    let held = Held::at_first_read(&world.music());
    let (cancel, cancelled) = oneshot::channel::<()>();
    let mut add = pin!(world.library.tracks_unless(vec![path], async {
        cancelled.await.expect("the test gives it up");
    }));
    assert!(poll_once(add.as_mut()).is_pending());
    held.first();
    cancel.send(()).expect("the add waits");
    // Polled once more, so that the add has been told before it goes on.
    assert!(poll_once(add.as_mut()).is_pending());
    drop(held);

    let added = add.await.expect("the library runs");

    assert!(added.is_none(), "{added:?}");
    assert_eq!(rows(&world), 0);
}

#[tokio::test]
async fn an_add_not_given_up_answers_with_its_tracks() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");

    let added = world
        .library
        .tracks_unless(vec![path], future::pending())
        .await
        .expect("the library runs");

    assert_eq!(added.map(|tracks| tracks.len()), Some(1));
}

#[tokio::test]
async fn a_track_is_the_snapshots_own_when_the_file_is_present() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");

    let tracks = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(Arc::ptr_eq(&tracks[0], &world.snapshot()[0]));
}

#[tokio::test]
async fn a_file_that_has_not_changed_is_not_opened_again() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");

    let again = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(again[0].tags.title().is_some());
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
}

#[tokio::test]
async fn a_file_that_changed_is_read_again() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");
    let first = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    assert!(first[0].tags.title().is_none());

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file is replaced");
    let second = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(second[0].tags.iter().next().is_some());
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn a_file_that_cannot_be_read_gets_a_row_without_tags() {
    let world = World::new();
    let path = world.music().join("broken.flac");
    fs_err::write(&path, b"this is not audio").expect("the file is written");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks[0].source, Source::File(path.clone()));
    assert!(tracks[0].tags.iter().next().is_none());
    assert_eq!(missing_flag(&world, &path), Some(0));
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn a_file_that_is_not_there_gets_a_row_marked_missing() {
    let world = World::new();
    let path = world.music().join("gone.flac");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks[0].source, Source::File(path.clone()));
    assert_eq!(missing_flag(&world, &path), Some(1));
    assert_eq!(world.snapshot().len(), 0);
}

#[tokio::test]
async fn a_missing_file_behind_a_symlinked_directory_is_the_one_a_scan_later_finds() {
    let world = World::new();
    let link = world.music().with_file_name("link");
    std::os::unix::fs::symlink(world.music(), &link).expect("linked");

    let tracks = world
        .library
        .tracks(vec![link.join("later").join("a.flac")])
        .await
        .expect("resolves");
    fs_err::create_dir(world.music().join("later")).expect("the folder appears");
    let path = world.put("custom-field.flac", "later/a.flac");
    world.library.scan(world.music()).await.expect("scans");

    assert_eq!(tracks[0].source, Source::File(path));
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn a_file_that_appears_where_a_missing_row_was_is_read_by_the_next_call() {
    let world = World::new();
    let path = world.music().join("later.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file appears");
    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(tracks[0].tags.iter().next().is_some());
    assert_eq!(missing_flag(&world, &path), Some(0));
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn a_scan_fills_in_the_row_of_a_file_that_was_missing_when_it_was_asked_for() {
    let world = World::new();
    let path = world.music().join("later.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file appears");
    let report = world.library.scan(world.music()).await.expect("scans");

    assert_eq!(report.added, 1);
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn a_track_the_scan_marked_missing_keeps_its_tags() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(world.snapshot().len(), 0);

    let tracks = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(tracks[0].tags.title().is_some());
}

#[tokio::test]
async fn the_same_path_twice_is_one_row_and_one_track() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");

    let tracks = world
        .library
        .tracks(vec![path.clone(), path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks.len(), 2);
    assert!(Arc::ptr_eq(&tracks[0], &tracks[1]));
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn tracks_come_back_in_the_order_the_paths_were_given() {
    let world = World::new();
    let first = world.put("no-tags.flac", "z.flac");
    let second = world.put("no-tags.mp3", "a.mp3");
    let third = world.music().join("gone.flac");
    let paths: Vec<PathBuf> = vec![first, second, third];

    let tracks = world.library.tracks(paths.clone()).await.expect("resolves");

    let sources: Vec<_> = tracks.iter().map(|track| track.source.clone()).collect();
    let wanted: Vec<_> = paths.into_iter().map(Source::File).collect();
    assert_eq!(sources, wanted);
}

#[tokio::test]
async fn no_paths_is_no_tracks() {
    let world = World::new();

    assert_eq!(
        world
            .library
            .tracks(Vec::new())
            .await
            .expect("resolves")
            .len(),
        0
    );
}

#[tokio::test]
async fn a_panic_while_reading_a_file_leaves_its_row_without_tags_and_the_others_are_read() {
    let world = World::new();
    let paths = ["a.mp3", "b.mp3", "c.mp3"].map(|name| world.put("id3v23-utf16.mp3", name));
    panic_on_read(&paths[1], 0);

    let tracks = world
        .library
        .tracks(paths.to_vec())
        .await
        .expect("resolves");

    let sources: Vec<_> = tracks.iter().map(|track| track.source.clone()).collect();
    assert_eq!(sources, paths.clone().map(Source::File));
    let tagged: Vec<_> = tracks
        .iter()
        .map(|track| track.tags.title().is_some())
        .collect();
    assert_eq!(tagged, [true, false, true]);
    assert_eq!(missing_flag(&world, &paths[1]), Some(0));

    let again = world
        .library
        .tracks(vec![paths[1].clone()])
        .await
        .expect("the library still answers");

    assert!(again[0].tags.title().is_some());
}

/// Puts the file back as it was: same bytes, same modification time.
fn restore(from: &std::path::Path, to: &std::path::Path, modified: std::time::SystemTime) {
    fs_err::copy(from, to).expect("the file is back");
    fs_err::File::options()
        .write(true)
        .open(to)
        .expect("the file opens")
        .set_modified(modified)
        .expect("the time is set");
}

#[tokio::test]
async fn a_file_that_comes_back_unchanged_is_shown_again_without_being_opened() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    let modified = fs_err::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("a modification time");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(world.snapshot().len(), 0);

    restore(&fixture("id3v23-utf16.mp3"), &path, modified);
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(world.snapshot().len(), 1);
    assert_eq!(missing_flag(&world, &path), Some(0));
}

#[tokio::test]
async fn a_file_that_changed_into_something_unreadable_keeps_the_tags_it_had() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    fs_err::write(&path, b"no longer audio").expect("the file is overwritten");
    let tracks = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(world.snapshot().len(), 1);
}

/// A tagged file a scan has read, and then marked missing.
async fn scanned_then_missing(world: &World) -> PathBuf {
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(missing_flag(world, &path), Some(1));
    path
}

#[tokio::test]
async fn a_missing_track_whose_file_returns_unreadable_keeps_its_tags_and_stays_missing() {
    let world = World::new();
    let path = scanned_then_missing(&world).await;
    fs_err::write(&path, b"no longer audio").expect("another file takes its place");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(missing_flag(&world, &path), Some(1));
    let report = world.library.scan(world.music()).await.expect("scans");
    assert_eq!((report.added, report.unreadable), (0, 1));
    assert_eq!(missing_flag(&world, &path), Some(1));
}

#[tokio::test]
async fn a_missing_track_whose_returned_file_panics_the_parser_keeps_its_tags_and_stays_missing() {
    let world = World::new();
    let path = scanned_then_missing(&world).await;
    fs_err::copy(fixture("no-tags.mp3"), &path).expect("another file takes its place");
    panic_on_read(&path, 0);

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(missing_flag(&world, &path), Some(1));
}

#[tokio::test]
async fn an_unreadable_file_where_a_missing_row_was_leaves_it_missing_as_a_scan_does() {
    let world = World::new();
    let path = world.music().join("later.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    fs_err::write(&path, b"this is not audio").expect("the file appears");

    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(missing_flag(&world, &path), Some(1));
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(missing_flag(&world, &path), Some(1));
}

#[tokio::test]
async fn a_file_that_could_not_be_read_is_read_when_it_is_added_again() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let first = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    assert!(first[0].tags.title().is_none());
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    let again = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(again[0].tags.title().is_some());
    assert!(world.library.snapshot().borrow().stamp(&path).is_some());
    assert_eq!(rows(&world), 1);
}

/// What the library does while it reads the files of an add.
mod during {
    use std::path::{Path, PathBuf};
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::channel;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, UNIX_EPOCH};

    use aeri_core::{Source, Track};
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::{missing_flag, poll_once, rows};
    use crate::scan::CHUNK;
    use crate::testing::{
        Held, PATIENCE, World, arrived_change, move_file, on_open_under, on_read_under, session,
        title, trash_file, write_new_title,
    };
    use crate::{Edit, Library, LibraryError, LibraryEvent};

    type Added = JoinHandle<Result<Vec<Arc<Track>>, LibraryError>>;

    /// An add, sent to the library.
    async fn add(world: &World, paths: Vec<PathBuf>) -> Added {
        let library = world.library.clone();
        let running = tokio::spawn(async move { library.tracks(paths).await });
        // The runtime has one thread: without this, the add is not sent while the test waits.
        tokio::task::yield_now().await;
        running
    }

    async fn added(running: Added) -> Vec<Arc<Track>> {
        timeout(PATIENCE, running)
            .await
            .expect("the add ends")
            .expect("joined")
            .expect("it resolves")
    }

    fn song(world: &World, name: &str) -> PathBuf {
        world.put("id3v24-multi-artist.mp3", name)
    }

    /// Gives the file at `path` another title, and another time.
    fn retag_outside(path: &Path) {
        retitle_outside(path, "Duet");
    }

    /// As [`retag_outside`], with the title `to`, as long as the one the fixture has.
    fn retitle_outside(path: &Path, to: &str) {
        let mut bytes = fs_err::read(path).expect("it reads");
        let at = bytes
            .windows(4)
            .position(|window| window == b"Trio")
            .expect("the fixture has its title");
        bytes[at..at + 4].copy_from_slice(to.as_bytes());
        fs_err::write(path, bytes).expect("it is written");
        set_time(path, 1_000_000);
    }

    fn set_time(path: &Path, seconds: u64) {
        fs_err::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("it opens")
            .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .expect("the time is set");
    }

    fn sources(world: &World) -> Vec<Source> {
        world
            .snapshot()
            .iter()
            .map(|track| track.source.clone())
            .collect()
    }

    /// Whether the file at `path` is stored with a row that the next look finds current.
    fn stored_with_its_stamp(world: &World, path: &Path) -> bool {
        let metadata = fs_err::metadata(path).expect("it is there");
        let stamp = aeri_core::FileStamp::of(&metadata).expect("timed");
        world.library.snapshot().borrow().stamp(path) == Some(stamp)
    }

    #[tokio::test]
    async fn an_add_is_answered_while_a_scan_is_held_and_the_scans_pool_is_busy() {
        let world = World::new();
        let (first, second) = (song(&world, "a.mp3"), song(&world, "b.mp3"));
        let held = Held::under(&world.music());
        let library = world.library.clone();
        let music = world.music();
        let scan = tokio::spawn(async move { library.scan(music).await });
        tokio::task::yield_now().await;
        held.first();
        // Every other thread of the pool the scan reads on, held until the sender is dropped.
        let (release, released) = channel::<()>();
        let released = Arc::new(Mutex::new(released));
        for _ in 0..rayon::current_num_threads() {
            let released = Arc::clone(&released);
            rayon::spawn(move || {
                released.lock().expect("not poisoned").recv().ok();
            });
        }
        let outside = world.directory.path().join("outside.mp3");
        fs_err::copy(&first, &outside).expect("copied");

        let tracks = added(add(&world, vec![first, second, outside]).await).await;

        assert!(!scan.is_finished());
        assert!(tracks.iter().all(|track| track.tags.title().is_some()));
        drop((release, held));
        timeout(PATIENCE, scan)
            .await
            .expect("the scan ends")
            .expect("joined")
            .expect("it scans");
        assert_eq!(rows(&world), 3);
    }

    #[tokio::test]
    async fn an_edit_is_stored_while_an_add_is_reading() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let held = Held::at_first_read(&world.music());
        let running = add(&world, vec![path]).await;
        held.first();

        world
            .library
            .edit(Edit::CreatePlaylist {
                id: 1,
                name: "during".into(),
            })
            .expect("queued");
        let stored = session(&world);

        assert!(!running.is_finished());
        assert_eq!(stored.playlists.len(), 1);
        drop(held);
        added(running).await;
    }

    #[tokio::test]
    async fn an_add_does_not_wait_for_another_that_is_reading() {
        let world = World::new();
        let (first, second) = (song(&world, "a.mp3"), song(&world, "b.mp3"));
        let held = Held::at_first_read(&world.music());
        let slow = add(&world, vec![first]).await;
        held.first();

        let tracks = added(add(&world, vec![second]).await).await;

        assert!(!slow.is_finished());
        assert!(tracks[0].tags.title().is_some());
        drop(held);
        added(slow).await;
    }

    #[tokio::test]
    async fn a_file_scanned_and_added_at_once_is_one_track_with_its_newest_tags() {
        let world = World::new();
        song(&world, "a.mp3");
        song(&world, "b.mp3");
        let held = Held::under(&world.music());
        let library = world.library.clone();
        let music = world.music();
        let scan = tokio::spawn(async move { library.scan(music).await });
        tokio::task::yield_now().await;
        // The scan has read this file and not stored it.
        let first = held.first();
        retag_outside(&first);

        let tracks = added(add(&world, vec![first.clone()]).await).await;
        drop(held);
        timeout(PATIENCE, scan)
            .await
            .expect("the scan ends")
            .expect("joined")
            .expect("it scans");

        assert_eq!(tracks[0].tags.title(), Some("Duet"));
        assert_eq!(title(&world, &first).as_deref(), Some("Duet"));
        assert_eq!(rows(&world), 2);
    }

    #[tokio::test]
    async fn a_tag_write_during_an_add_keeps_its_new_tags_where_the_file_had_no_row() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let held = Held::at_first_read(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        write_new_title(&world, &path).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].tags.title(), Some("New"));
        assert_eq!(title(&world, &path).as_deref(), Some("New"));
        assert!(stored_with_its_stamp(&world, &path));
    }

    #[tokio::test]
    async fn a_tag_write_during_an_add_keeps_its_new_tags_where_the_file_had_a_row() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        added(add(&world, vec![path.clone()]).await).await;
        set_time(&path, 1);
        let held = Held::at_first_read(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        write_new_title(&world, &path).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].tags.title(), Some("New"));
        assert_eq!(title(&world, &path).as_deref(), Some("New"));
    }

    #[tokio::test]
    async fn a_file_moved_after_an_add_read_it_is_stored_where_it_went() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        let held = Held::at_first_read(&world.music());
        let again = Arc::new(AtomicUsize::new(0));
        on_read_under(&moved, {
            let again = Arc::clone(&again);
            move || {
                again.fetch_add(1, Ordering::SeqCst);
            }
        });
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        move_file(&world, &path, &moved).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(moved.clone()));
        assert_eq!(sources(&world), [Source::File(moved.clone())]);
        assert!(stored_with_its_stamp(&world, &moved));
        assert_eq!(rows(&world), 1);
        assert_eq!(again.load(Ordering::SeqCst), 0, "what was read is kept");
    }

    #[tokio::test]
    async fn a_file_with_a_row_moved_after_an_add_read_it_is_the_track_where_it_went() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        added(add(&world, vec![path.clone()]).await).await;
        set_time(&path, 1);
        let held = Held::at_first_read(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        move_file(&world, &path, &moved).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(moved.clone()));
        assert_eq!(sources(&world), [Source::File(moved)]);
        assert_eq!(rows(&world), 1);
    }

    #[tokio::test]
    async fn a_file_written_and_moved_during_an_add_is_shown_where_it_went_with_its_new_tags() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        let held = Held::at_first_read(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        write_new_title(&world, &path).await;
        move_file(&world, &path, &moved).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(moved.clone()));
        assert_eq!(title(&world, &moved).as_deref(), Some("New"));
        assert_eq!(rows(&world), 1);
    }

    #[tokio::test]
    async fn a_file_moved_before_an_add_could_read_it_is_read_where_it_went() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        let held = Held::at_first_open(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        move_file(&world, &path, &moved).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(moved.clone()));
        assert!(tracks[0].tags.title().is_some());
        assert_eq!(missing_flag(&world, &moved), Some(0));
        assert_eq!(rows(&world), 1);
    }

    #[tokio::test]
    async fn a_name_taken_as_an_add_opens_it_is_stored_with_the_new_files_size_time_and_tags() {
        let world = World::new();
        let (path, other) = (song(&world, "a.mp3"), song(&world, "b.mp3"));
        retag_outside(&other);
        let opens = AtomicUsize::new(0);
        on_open_under(&path, {
            let (path, other) = (path.clone(), other.clone());
            move |_| {
                if opens.fetch_add(1, Ordering::SeqCst) == 0 {
                    fs_err::rename(&other, &path).expect("it takes the name");
                }
            }
        });

        let tracks = added(add(&world, vec![path.clone()]).await).await;

        assert_eq!(tracks[0].tags.title(), Some("Duet"));
        assert!(stored_with_its_stamp(&world, &path));
    }

    #[tokio::test]
    async fn a_track_reconnected_during_an_add_is_the_one_added_by_its_old_path() {
        let world = World::new();
        let old = song(&world, "old.mp3");
        added(add(&world, vec![old.clone()]).await).await;
        let new = world.music().join("new.mp3");
        fs_err::rename(&old, &new).expect("renamed");
        let outside = world.directory.path().join("outside");
        fs_err::create_dir(&outside).expect("made");
        let other = fs_err::canonicalize(&outside).expect("there").join("b.mp3");
        fs_err::copy(&new, &other).expect("copied");
        let held = Held::at_first_read(other.parent().expect("a folder"));
        let running = add(&world, vec![old.clone(), other]).await;
        held.first();

        timeout(PATIENCE, world.library.reconnect(old, new.clone()))
            .await
            .expect("it is reconnected while the add is held")
            .expect("it reconnects");
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(new));
        assert_eq!(rows(&world), 2);
    }

    #[tokio::test]
    async fn a_tag_write_is_kept_by_an_add_that_another_started_after() {
        let world = World::new();
        let (path, other) = (song(&world, "a.mp3"), song(&world, "b.mp3"));
        let held = Held::at_first_read(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        held.first();

        added(add(&world, vec![other]).await).await;
        write_new_title(&world, &path).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].tags.title(), Some("New"));
    }

    #[tokio::test]
    async fn a_tag_write_while_a_moved_file_is_read_again_keeps_its_new_tags() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        let opening = Held::at_first_open(&world.music());
        // The open of the old path fails, so the first read is the one where the file went.
        let reading = Held::at_first_read(&world.music());
        let running = add(&world, vec![path.clone()]).await;
        opening.first();
        move_file(&world, &path, &moved).await;
        drop(opening);
        reading.first();

        write_new_title(&world, &moved).await;
        drop(reading);
        let tracks = added(running).await;

        assert_eq!(tracks[0].tags.title(), Some("New"));
        assert_eq!(title(&world, &moved).as_deref(), Some("New"));
    }

    /// Paths with no files, each of which an add gives a row: a large add without the disk.
    fn absent(world: &World, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|number| world.music().join(format!("absent-{number}.mp3")))
            .collect()
    }

    /// `first` and enough paths with no files to fill its part, then `later` in the next one.
    fn in_two_parts(world: &World, first: Vec<PathBuf>, later: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut paths = first;
        paths.extend(absent(world, CHUNK - paths.len()));
        paths.extend(later);
        paths
    }

    #[tokio::test]
    async fn an_edit_sent_while_a_large_add_is_stored_is_stored_before_the_add_ends() {
        let world = World::new();
        let held = Held::after_first_part(&world.music());
        let running = add(&world, absent(&world, CHUNK + 1)).await;
        held.first();

        world
            .library
            .edit(Edit::CreatePlaylist {
                id: 1,
                name: "during".into(),
            })
            .expect("queued");
        let stored = session(&world);

        assert!(!running.is_finished());
        assert_eq!(stored.playlists.len(), 1);
        assert_eq!(rows(&world), i64::try_from(CHUNK).expect("small"));
        drop(held);
        assert_eq!(added(running).await.len(), CHUNK + 1);
    }

    #[tokio::test]
    async fn a_tag_write_between_two_parts_is_not_replaced_by_what_was_read_before_it() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let held = Held::after_first_part(&world.music());
        let running = add(&world, in_two_parts(&world, Vec::new(), vec![path.clone()])).await;
        held.first();

        write_new_title(&world, &path).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[CHUNK].tags.title(), Some("New"));
        assert_eq!(title(&world, &path).as_deref(), Some("New"));
    }

    #[tokio::test]
    async fn a_file_moved_once_its_part_is_stored_is_answered_where_it_went() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        let held = Held::after_first_part(&world.music());
        let paths = in_two_parts(
            &world,
            vec![path.clone()],
            vec![world.music().join("later.mp3")],
        );
        let running = add(&world, paths).await;
        held.first();

        move_file(&world, &path, &moved).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(moved.clone()));
        assert_eq!(sources(&world), [Source::File(moved.clone())]);
        assert_eq!(missing_flag(&world, &path), None);
    }

    #[tokio::test]
    async fn a_track_reconnected_onto_a_stored_part_is_the_one_answered() {
        let world = World::new();
        let old = song(&world, "old.mp3");
        added(add(&world, vec![old.clone()]).await).await;
        let new = world.music().join("new.mp3");
        fs_err::rename(&old, &new).expect("renamed");
        retag_outside(&new);
        let held = Held::after_first_part(&world.music());
        let running = add(
            &world,
            in_two_parts(&world, vec![new.clone()], vec![new.clone()]),
        )
        .await;
        held.first();

        // The row the add has just made joins the old track, and goes.
        timeout(PATIENCE, world.library.reconnect(old, new.clone()))
            .await
            .expect("it is reconnected while the add is held")
            .expect("it reconnects");
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(new.clone()));
        assert_eq!(tracks[0].tags.title(), Some("Duet"));
        assert!(Arc::ptr_eq(&tracks[0], &tracks[CHUNK]));
        assert_eq!(sources(&world), [Source::File(new)]);
    }

    #[tokio::test]
    async fn a_moved_file_is_matched_once_every_part_is_stored() {
        let world = World::new();
        let old = song(&world, "old/a.mp3");
        added(add(&world, vec![old.clone()]).await).await;
        fs_err::create_dir(world.music().join("new")).expect("made");
        // Two files it may be: only the one of its name, in the second part, is the track's.
        let copy = world.music().join("new/copy.mp3");
        let moved = world.music().join("new/a.mp3");
        fs_err::copy(&old, &copy).expect("copied");
        fs_err::rename(&old, &moved).expect("renamed");
        fs_err::write(world.music().join("old/other"), b"").expect("the folder is not empty");
        let id = track_id(&world, &old);

        let tracks = added(
            add(
                &world,
                in_two_parts(&world, vec![copy], vec![moved.clone()]),
            )
            .await,
        )
        .await;

        assert_eq!(tracks[CHUNK].source, Source::File(moved.clone()));
        assert_eq!(track_id(&world, &moved), id);
    }

    #[tokio::test]
    async fn a_file_trashed_once_its_part_is_stored_gives_its_track_to_a_copy_in_a_later_one() {
        let world = World::trashing();
        let (path, copy) = (song(&world, "a.mp3"), song(&world, "b.mp3"));
        let held = Held::after_first_part(&world.music());
        let running = add(
            &world,
            in_two_parts(&world, vec![path.clone()], vec![copy.clone()]),
        )
        .await;
        held.first();
        let id = track_id(&world, &path);

        trash_file(&world, &path).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(copy.clone()));
        assert_eq!(track_id(&world, &copy), id);
    }

    #[tokio::test]
    async fn a_library_closed_between_two_parts_keeps_what_is_stored() {
        let world = World::new();
        let held = Held::after_first_part(&world.music());
        let running = add(&world, absent(&world, CHUNK + 1)).await;
        held.first();
        let World { directory, library } = world;

        // The caller gives up, which drops its handle: ours is the last.
        running.abort();
        assert!(running.await.is_err_and(|ended| ended.is_cancelled()));
        let closing = std::thread::Builder::new()
            .name("test-closing".into())
            .spawn(move || drop(library))
            .expect("the thread starts");
        drop(held);
        closing.join().expect("the library closes");

        let stored: i64 = rusqlite::Connection::open(directory.path().join("library.db"))
            .expect("opens")
            .query_row("SELECT COUNT(*) FROM track", [], |row| row.get(0))
            .expect("counted");
        assert!(stored >= i64::try_from(CHUNK).expect("small"));
    }

    #[tokio::test]
    async fn a_name_another_file_takes_once_its_part_is_stored_is_answered_with_its_own_track() {
        let world = World::new();
        let (first, second) = (song(&world, "a.mp3"), song(&world, "b.mp3"));
        retag_outside(&second);
        let moved = world.music().join("c.mp3");
        let held = Held::after_first_part(&world.music());
        let later = vec![world.music().join("later.mp3")];
        let running = add(&world, in_two_parts(&world, vec![second.clone()], later)).await;
        held.first();

        move_file(&world, &second, &moved).await;
        move_file(&world, &first, &second).await;
        drop(held);
        let tracks = added(running).await;

        assert_eq!(tracks[0].source, Source::File(moved));
        assert_eq!(tracks[0].tags.title(), Some("Duet"));
    }

    #[tokio::test]
    async fn a_track_reconnected_onto_a_stored_part_stays_where_it_was_put() {
        let world = World::new();
        let chosen = song(&world, "old/chosen.mp3");
        let other = song(&world, "old/other.mp3");
        retag_outside(&other);
        added(add(&world, vec![chosen.clone(), other.clone()]).await).await;
        // Its tags are those of neither track: only a new file can be taken for the other one.
        let new = world.music().join("new.mp3");
        fs_err::rename(&chosen, &new).expect("renamed");
        retitle_outside(&new, "Solo");
        fs_err::remove_file(&other).expect("removed");
        fs_err::write(world.music().join("old/kept"), b"").expect("the folder is not empty");
        let id = track_id(&world, &chosen);
        let held = Held::after_first_part(&world.music());
        let later = vec![world.music().join("later.mp3")];
        let running = add(&world, in_two_parts(&world, vec![new.clone()], later)).await;
        held.first();

        timeout(PATIENCE, world.library.reconnect(chosen, new.clone()))
            .await
            .expect("it is reconnected while the add is held")
            .expect("it reconnects");
        drop(held);
        added(running).await;

        assert_eq!(track_id(&world, &new), id);
    }

    /// Adds `paths`, gives the add up while `held` holds it, and lets it go on.
    async fn given_up_while_held(
        world: &World,
        paths: Vec<PathBuf>,
        held: Held,
    ) -> Option<Vec<Arc<Track>>> {
        let (cancel, cancelled) = oneshot::channel::<()>();
        let mut adding = pin!(world.library.tracks_unless(paths, async {
            cancelled.await.expect("the test gives it up");
        }));
        assert!(poll_once(adding.as_mut()).is_pending());
        held.first();
        cancel.send(()).expect("the add waits");
        // Polled once more, so that the add has been told before it goes on.
        assert!(poll_once(adding.as_mut()).is_pending());
        drop(held);
        timeout(PATIENCE, adding)
            .await
            .expect("the add ends")
            .expect("the library runs")
    }

    #[tokio::test]
    async fn an_add_given_up_once_a_part_is_stored_stores_the_rest_and_answers_with_tracks() {
        let world = World::new();
        let held = Held::after_first_part(&world.music());

        let tracks = given_up_while_held(&world, absent(&world, CHUNK + 1), held).await;

        assert_eq!(tracks.map(|tracks| tracks.len()), Some(CHUNK + 1));
        assert_eq!(rows(&world), i64::try_from(CHUNK + 1).expect("small"));
    }

    #[tokio::test]
    async fn a_moved_file_of_a_later_part_is_still_read_when_the_add_is_given_up_too_late() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        let moved = world.music().join("moved.mp3");
        // The file is not there when it is opened, so its part asks for it to be read again.
        let opening = Held::at_first_open(&world.music());
        let stored = Held::after_first_part(&world.music());
        let (cancel, cancelled) = oneshot::channel::<()>();
        let paths = in_two_parts(&world, Vec::new(), vec![path.clone()]);
        let mut adding = pin!(world.library.tracks_unless(paths, async {
            cancelled.await.expect("the test gives it up");
        }));
        assert!(poll_once(adding.as_mut()).is_pending());
        opening.first();
        move_file(&world, &path, &moved).await;
        drop(opening);
        stored.first();
        cancel.send(()).expect("the add waits");
        assert!(poll_once(adding.as_mut()).is_pending());
        drop(stored);

        let tracks = timeout(PATIENCE, adding)
            .await
            .expect("the add ends")
            .expect("the library runs")
            .expect("a part was stored, so it was not given up");

        assert_eq!(tracks[CHUNK].source, Source::File(moved));
        assert!(tracks[CHUNK].tags.title().is_some());
    }

    /// Has the database refuse the statements that `when` names, as a failing disk would.
    fn refuse(world: &World, when: &str) {
        world
            .raw()
            .execute_batch(&format!(
                "CREATE TRIGGER refused BEFORE {when} BEGIN SELECT RAISE(ABORT, 'refused'); END"
            ))
            .expect("the trigger is made");
    }

    #[tokio::test]
    async fn a_part_that_cannot_be_stored_ends_the_add_and_shows_the_parts_before_it() {
        let world = World::new();
        let path = song(&world, "a.mp3");
        // Refuses the first row of the second part.
        refuse(
            &world,
            &format!("INSERT ON track WHEN (SELECT COUNT(*) FROM track) = {CHUNK}"),
        );
        let paths = in_two_parts(
            &world,
            vec![path.clone()],
            vec![world.music().join("later.mp3")],
        );

        let result = timeout(PATIENCE, add(&world, paths).await)
            .await
            .expect("the add ends")
            .expect("joined");

        assert!(
            matches!(result, Err(LibraryError::Database { .. })),
            "{result:?}"
        );
        assert_eq!(sources(&world), [Source::File(path)]);
    }

    #[tokio::test]
    async fn an_add_that_fails_having_stored_nothing_announces_no_change() {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        let (events, mut heard) = tokio::sync::mpsc::unbounded_channel::<LibraryEvent>();
        let library =
            Library::open(&directory.path().join("library.db"), events).expect("it opens");
        fs_err::create_dir(directory.path().join("music")).expect("made");
        let world = World { directory, library };
        let (old, copy) = (song(&world, "old.mp3"), song(&world, "copy.mp3"));
        added(add(&world, vec![old.clone(), copy.clone()]).await).await;
        fs_err::remove_file(&old).expect("removed");
        refuse(&world, "UPDATE OF path ON track");
        while heard.try_recv().is_ok() {}

        // The copy is stored already: all that is left to do is to reconnect onto it.
        let result = timeout(PATIENCE, add(&world, vec![copy]).await)
            .await
            .expect("the add ends")
            .expect("joined");

        assert!(
            matches!(result, Err(LibraryError::Database { .. })),
            "{result:?}"
        );
        assert_eq!(arrived_change(&mut heard), None);
    }

    #[tokio::test]
    async fn an_add_that_cannot_reconnect_shows_what_it_stored() {
        let world = World::new();
        let old = song(&world, "old.mp3");
        added(add(&world, vec![old.clone()]).await).await;
        let new = world.music().join("new.mp3");
        fs_err::rename(&old, &new).expect("renamed");
        refuse(&world, "UPDATE OF path ON track");

        let result = timeout(PATIENCE, add(&world, vec![new.clone()]).await)
            .await
            .expect("the add ends")
            .expect("joined");

        assert!(
            matches!(result, Err(LibraryError::Database { .. })),
            "{result:?}"
        );
        assert!(sources(&world).contains(&Source::File(new)));
    }

    fn track_id(world: &World, path: &Path) -> i64 {
        world
            .raw()
            .query_row(
                "SELECT id FROM track WHERE path = ?1",
                [std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())],
                |row| row.get(0),
            )
            .expect("the track is there")
    }
}
