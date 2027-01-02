//! The scan, through the public handle, over a temporary tree of the fixtures.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aeri_core::FileStamp;
use proptest::prelude::*;
use rusqlite::Connection;
use tempfile::TempDir;
use tokio::sync::mpsc;

use super::*;
use crate::testing::{arrived_change, next_change, panic_on_read, silent};
use crate::{Edit, Library, LibraryError, StoredItem};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A library database and a music tree, both removed when it goes out of scope.
struct World {
    directory: TempDir,
    library: Library,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        fs_err::create_dir(directory.path().join("music")).expect("the music directory is made");
        let library =
            Library::open(&directory.path().join("library.db"), silent()).expect("it opens");
        Self { directory, library }
    }

    fn music(&self) -> PathBuf {
        self.directory.path().join("music")
    }

    /// Puts the file at `path` in the queue, which keeps it in the library under no folder.
    async fn queue(&self, path: &Path) {
        let path = fs_err::canonicalize(path).expect("the path resolves");
        let queue = Edit::SetQueue(vec![StoredItem::Track(path)]);
        self.library.edit(queue).expect("the library runs");
        self.library.settled().await.expect("the library runs");
    }

    fn database(&self) -> Connection {
        Connection::open(self.directory.path().join("library.db")).expect("the database opens")
    }

    /// Puts a file that is no audio in the music directory, so that it is not empty once a
    /// test takes the audio out: an empty one is taken for a disk that is not there.
    fn keep_music_there(&self) {
        fs_err::write(self.music().join("notes.txt"), "not audio").expect("written");
    }

    /// Copies a fixture to `to`, under the music directory.
    fn put(&self, fixture_name: &str, to: &str) -> PathBuf {
        let path = self.music().join(to);
        if let Some(parent) = path.parent() {
            fs_err::create_dir_all(parent).expect("the parent is made");
        }
        fs_err::copy(fixture(fixture_name), &path).expect("the fixture is copied");
        path
    }

    async fn scan(&self) -> ScanReport {
        self.library
            .scan(self.music())
            .await
            .expect("the scan succeeds")
    }

    fn titles(&self) -> Vec<String> {
        let snapshot = self.library.snapshot().borrow().clone();
        let mut titles: Vec<String> = snapshot
            .tracks()
            .iter()
            .map(|track| track.tags.title().unwrap_or("").to_owned())
            .collect();
        titles.sort();
        titles
    }

    /// What a library opened anew on the same database shows: the answer the catalog the
    /// writer updates batch by batch must always agree with.
    fn reloaded(&self) -> Vec<Arc<aeri_core::Track>> {
        let again =
            Library::open(&self.directory.path().join("library.db"), silent()).expect("reopens");
        let snapshot = again.snapshot().borrow().clone();
        snapshot.tracks().to_vec()
    }

    fn agrees_with_the_database(&self) {
        let shown = self.library.snapshot().borrow().tracks().to_vec();
        assert_eq!(shown, self.reloaded());
    }

    fn present(&self) -> usize {
        self.library.snapshot().borrow().tracks().len()
    }

    fn rows(&self) -> i64 {
        self.database()
            .query_row("SELECT COUNT(*) FROM track", [], |row| row.get(0))
            .expect("the rows are counted")
    }

    fn id_of(&self, path: &Path) -> i64 {
        let canonical = fs_err::canonicalize(path).expect("the path resolves");
        self.database()
            .query_row(
                "SELECT id FROM track WHERE path = ?1",
                [canonical.as_os_str().as_encoded_bytes()],
                |row| row.get(0),
            )
            .expect("the track has a row")
    }

    fn missing_flag(&self, id: i64) -> i64 {
        self.database()
            .query_row("SELECT missing FROM track WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .expect("the row exists")
    }
}

fn report(added: u64, changed: u64, unchanged: u64, missing: u64, unreadable: u64) -> ScanReport {
    ScanReport {
        added,
        changed,
        unchanged,
        missing,
        moved: 0,
        unreadable,
        stopped: false,
    }
}

fn data_version(connection: &Connection) -> i64 {
    connection
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .expect("the version is readable")
}

#[tokio::test]
async fn a_new_tree_is_added_in_full_and_only_what_the_walk_keeps() {
    let world = World::new();
    world.put("custom-field.flac", "a/one.flac");
    world.put("id3v24-multi-artist.mp3", "b/c/two.mp3");
    world.put("no-tags.flac", "three.FLAC");
    world.put("no-tags.flac", "notes.txt");
    world.put("no-tags.flac", ".hidden.flac");
    world.put("no-tags.flac", ".hidden-directory/four.flac");
    let target = world.put("no-tags.flac", "linked-target.flac");
    fs_err::remove_file(&target).expect("the target is removed again");
    fs_err::os::unix::fs::symlink(fixture("no-tags.flac"), world.music().join("link.flac"))
        .expect("the link is made");

    let scanned = world.scan().await;

    assert_eq!(scanned, report(3, 0, 0, 0, 0));
    world.agrees_with_the_database();
    assert_eq!(world.present(), 3);
    assert_eq!(world.rows(), 3);
    let roots: Vec<Vec<u8>> = world
        .database()
        .prepare("SELECT path FROM root")
        .expect("the query prepares")
        .query_map([], |row| row.get(0))
        .expect("the query runs")
        .map(|row| row.expect("a row"))
        .collect();
    let canonical = fs_err::canonicalize(world.music()).expect("the root resolves");
    assert_eq!(roots, [canonical.as_os_str().as_encoded_bytes().to_vec()]);
}

#[tokio::test]
async fn the_tags_and_properties_of_a_file_reach_the_snapshot() {
    let world = World::new();
    world.put("id3v24-multi-artist.mp3", "song.mp3");

    world.scan().await;

    let snapshot = world.library.snapshot().borrow().clone();
    let track = &snapshot.tracks()[0];
    assert!(track.tags.artist().is_some());
    assert!(track.properties.duration.is_some());
    assert_eq!(track.properties.codec, Some(Codec::Mp3));
}

#[tokio::test]
async fn a_second_scan_with_nothing_changed_writes_nothing_and_publishes_nothing() {
    let world = World::new();
    world.put("custom-field.flac", "one.flac");
    world.put("no-tags.mp3", "two.mp3");
    world.scan().await;
    let observer = world.database();
    let before = data_version(&observer);
    let published = world.library.snapshot().borrow().clone();

    let again = world.scan().await;

    assert_eq!(again, report(0, 0, 2, 0, 0));
    assert_eq!(data_version(&observer), before);
    assert!(Arc::ptr_eq(
        &published,
        &world.library.snapshot().borrow().clone()
    ));
}

#[tokio::test]
async fn an_unchanged_file_is_never_opened() {
    let world = World::new();
    let path = world.put("no-tags.flac", "one.flac");
    world.scan().await;
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
        .expect("the file is locked");

    let again = world.scan().await;

    assert_eq!(again, report(0, 0, 1, 0, 0));
}

#[tokio::test]
async fn a_rewritten_file_is_read_again_and_keeps_its_row() {
    let world = World::new();
    let path = world.put("no-tags.flac", "one.flac");
    world.scan().await;
    let id = world.id_of(&path);
    assert_eq!(world.titles(), [""]);

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file is replaced");
    let again = world.scan().await;

    assert_eq!(again, report(0, 1, 0, 0, 0));
    world.agrees_with_the_database();
    assert_eq!(world.id_of(&path), id);
    assert_eq!(world.rows(), 1);
    let snapshot = world.library.snapshot().borrow().clone();
    assert!(snapshot.tracks()[0].tags.iter().count() > 0);
}

#[tokio::test]
async fn a_file_touched_without_changing_its_size_is_read_again() {
    let world = World::new();
    let path = world.put("no-tags.flac", "one.flac");
    world.scan().await;
    let later = SystemTime::now() + Duration::from_secs(3600);
    let file = fs_err::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("the file opens");
    file.file().set_modified(later).expect("the time is set");
    drop(file);

    let again = world.scan().await;

    assert_eq!(again, report(0, 1, 0, 0, 0));
}

#[tokio::test]
async fn a_vanished_file_is_marked_missing_and_kept_and_found_again_when_it_returns() {
    let world = World::new();
    // Of other audio, or the vanished track would move to it.
    let kept = world.put("no-tags.mp3", "kept.mp3");
    let path = world.put("custom-field.flac", "gone.flac");
    world.scan().await;
    let id = world.id_of(&path);
    let backup = fs_err::read(&path).expect("the bytes are read");
    let modified = fs_err::metadata(&path)
        .and_then(|m| m.modified())
        .expect("it has a time");

    fs_err::remove_file(&path).expect("the file is removed");
    let after_removal = world.scan().await;

    assert_eq!(after_removal, report(0, 0, 1, 1, 0));
    world.agrees_with_the_database();
    assert_eq!(world.present(), 1);
    assert_eq!(world.rows(), 2);
    assert_eq!(world.missing_flag(id), 1);

    fs_err::write(&path, &backup).expect("the file is back");
    fs_err::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("the file opens")
        .file()
        .set_modified(modified)
        .expect("the time is set");
    let after_return = world.scan().await;

    assert_eq!(after_return, report(1, 0, 1, 0, 0));
    world.agrees_with_the_database();
    assert_eq!(world.present(), 2);
    assert_eq!(world.id_of(&path), id);
    assert_eq!(world.missing_flag(id), 0);
    assert!(kept.exists());
}

#[tokio::test]
async fn a_track_reconnected_to_a_name_without_an_audio_extension_stays_until_its_file_goes() {
    let world = World::new();
    let old = world.put("custom-field.flac", "a.flac");
    world.scan().await;
    let id = world.id_of(&old);
    let new = world.music().join("a.bak");
    fs_err::rename(&old, &new).expect("renamed");
    world
        .library
        .reconnect(old, new.clone())
        .await
        .expect("reconnects");

    assert_eq!(world.scan().await, report(0, 0, 1, 0, 0));
    assert_eq!(world.missing_flag(id), 0);

    world.keep_music_there();
    fs_err::remove_file(&new).expect("the file is removed");

    assert_eq!(world.scan().await, report(0, 0, 0, 1, 0));
    assert_eq!(world.missing_flag(id), 1);
}

#[tokio::test]
async fn tracks_at_names_that_start_with_a_dot_stay_and_bring_no_neighbor_with_them() {
    let world = World::new();
    let file = world.put("custom-field.flac", ".a.flac");
    let inside = world.put("no-tags.mp3", ".closed/deeper/b.mp3");
    world.put("no-tags.flac", ".closed/deeper/neighbor.flac");
    world.put("no-tags.flac", ".closed/neighbor.flac");
    world
        .library
        .tracks(vec![file.clone(), inside.clone()])
        .await
        .expect("reads");
    let ids = [world.id_of(&file), world.id_of(&inside)];

    assert_eq!(world.scan().await, report(0, 0, 2, 0, 0));
    assert_eq!(ids.map(|id| world.missing_flag(id)), [0, 0]);
    assert_eq!(world.rows(), 2);
}

#[tokio::test]
async fn a_file_that_cannot_be_read_is_counted_and_keeps_the_row_it_had() {
    let world = World::new();
    let path = world.put("custom-field.flac", "one.flac");
    world.scan().await;
    let id = world.id_of(&path);
    fs_err::write(&path, b"this is not audio").expect("the file is overwritten");
    fs_err::write(world.music().join("new.mp3"), b"nor is this").expect("a bad file is made");

    let again = world.scan().await;

    assert_eq!(again, report(0, 0, 0, 0, 2));
    assert_eq!(world.rows(), 1);
    assert_eq!(world.missing_flag(id), 0);
    assert_eq!(world.present(), 1);
}

#[tokio::test]
async fn a_scan_that_cannot_read_part_of_the_tree_marks_nothing_missing() {
    let world = World::new();
    world.put("no-tags.flac", "open/one.flac");
    let hidden = world.put("custom-field.flac", "closed/two.flac");
    world.scan().await;
    let directory = hidden.parent().expect("it has a parent").to_owned();
    fs_err::set_permissions(&directory, std::fs::Permissions::from_mode(0o000))
        .expect("the directory is locked");

    let again = world.scan().await;
    fs_err::set_permissions(&directory, std::fs::Permissions::from_mode(0o755))
        .expect("the directory is unlocked");

    assert_eq!(again.missing, 0);
    assert_eq!(world.present(), 2);
}

#[tokio::test]
async fn a_directory_that_does_not_exist_is_an_error_naming_it() {
    let world = World::new();
    let nowhere = world.music().join("nowhere");

    let error = world
        .library
        .scan(nowhere.clone())
        .await
        .expect_err("there is nothing to scan");

    assert!(matches!(error, LibraryError::Root { ref path, .. } if *path == nowhere));
}

#[tokio::test]
async fn two_roots_share_one_library() {
    let world = World::new();
    world.put("no-tags.flac", "one/a.flac");
    world.put("custom-field.flac", "two/b.flac");

    let first = world
        .library
        .scan(world.music().join("one"))
        .await
        .expect("the first scan succeeds");
    let second = world
        .library
        .scan(world.music().join("two"))
        .await
        .expect("the second scan succeeds");
    let again = world
        .library
        .scan(world.music().join("one"))
        .await
        .expect("the third scan succeeds");

    assert_eq!(first, report(1, 0, 0, 0, 0));
    assert_eq!(second, report(1, 0, 0, 0, 0));
    assert_eq!(again, report(0, 0, 1, 0, 0));
    assert_eq!(world.present(), 2);
}

#[tokio::test]
async fn a_new_folder_takes_the_place_of_those_inside_it_in_the_snapshot_and_of_no_other() {
    let world = World::new();
    world.put("no-tags.flac", "one/a.flac");
    world.put("custom-field.flac", "two/inner/b.flac");
    let music = fs_err::canonicalize(world.music()).expect("it exists");

    for folder in ["one", "two/inner", "two"] {
        world
            .library
            .scan(music.join(folder))
            .await
            .expect("the folder is scanned");
    }

    let snapshot = world.library.snapshot().borrow().clone();
    assert_eq!(snapshot.folders(), [music.join("one"), music.join("two")]);
}

#[tokio::test]
async fn a_new_folder_is_in_the_snapshot_before_a_file_of_it_is_read() {
    let world = World::new();
    world.put("no-tags.flac", "a.flac");
    let music = fs_err::canonicalize(world.music()).expect("it exists");
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    crate::testing::on_read_under(&music, move || {
        // Ends the wait when the sender is gone too, so a failed test does not hang.
        let _ = released.lock().expect("no test panics under it").recv();
    });
    let mut snapshot = world.library.snapshot();

    let scan = world.library.scan(music.clone());
    let listed = async {
        snapshot
            .wait_for(|snapshot| snapshot.folders() == [music.clone()])
            .await
            .expect("the library runs");
        drop(release);
    };
    let (report, ()) = tokio::join!(scan, listed);

    assert_eq!(report.expect("scans").added, 1);
}

#[tokio::test]
async fn a_root_whose_name_is_a_prefix_of_another_does_not_claim_its_files() {
    let world = World::new();
    world.put("no-tags.flac", "album/a.flac");
    world.put("custom-field.flac", "album-live/b.flac");
    let album = world.music().join("album");
    let live = world.music().join("album-live");
    world.library.scan(album.clone()).await.expect("scans");
    world.library.scan(live).await.expect("scans");

    let again = world.library.scan(album).await.expect("scans");

    assert_eq!(again, report(0, 0, 1, 0, 0));
    assert_eq!(world.present(), 2);
}

#[tokio::test]
async fn the_values_of_a_repeated_field_keep_their_file_order_in_the_snapshot() {
    let world = World::new();
    let flac = world.put("flac-repeated-artist.flac", "repeated.flac");
    let mp3 = world.put("id3v24-multi-artist.mp3", "multi.mp3");

    world.scan().await;

    let snapshot = world.library.snapshot().borrow().clone();
    for path in [flac, mp3] {
        let wanted = crate::read_track(&path).expect("the file reads").track.tags;
        let stored = snapshot
            .tracks()
            .iter()
            .find(|track| {
                track.source
                    == aeri_core::Source::File(fs_err::canonicalize(&path).expect("resolves"))
            })
            .expect("the track is in the snapshot");
        let artists = |tags: &aeri_core::Tags| tags.get("ARTIST").to_vec();
        assert!(artists(&wanted).len() > 1, "{}", path.display());
        assert_eq!(
            artists(&stored.tags),
            artists(&wanted),
            "{}",
            path.display()
        );
    }
}

#[test]
fn a_file_that_cannot_be_looked_at_is_counted_unreadable_and_nothing_else() {
    let mut batch = Batch::default();

    examine(
        Path::new("/nowhere/at/all.mp3"),
        &KnownFiles::new(),
        &mut Interner::default(),
        &mut batch,
    );

    assert_eq!(batch.unreadable, 1);
    assert_eq!(batch.unchanged, 0);
    assert!(batch.files.is_empty());
}

#[tokio::test]
async fn equal_strings_are_one_allocation_whether_scanned_or_loaded() {
    let world = World::new();
    world.put("id3v24-multi-artist.mp3", "one.mp3");
    world.put("id3v24-multi-artist.mp3", "two.mp3");
    world.scan().await;

    let shared = |tracks: &[Arc<aeri_core::Track>]| {
        let artists: Vec<&Arc<str>> = tracks
            .iter()
            .map(|track| track.tags.get("ARTIST").first().expect("it has an artist"))
            .collect();
        assert_eq!(artists.len(), 2);
        Arc::ptr_eq(artists[0], artists[1])
    };

    let scanned = world.library.snapshot().borrow().tracks().to_vec();
    assert!(shared(&scanned), "after a scan");
    assert!(shared(&world.reloaded()), "after a load");
}

#[tokio::test]
async fn a_root_whose_own_name_starts_with_a_dot_is_scanned() {
    let world = World::new();
    let hidden_root = world.directory.path().join(".music");
    fs_err::create_dir_all(&hidden_root).expect("the root is made");
    fs_err::copy(fixture("no-tags.flac"), hidden_root.join("one.flac")).expect("copied");

    let scanned = world
        .library
        .scan(hidden_root)
        .await
        .expect("the scan succeeds");

    assert_eq!(scanned, report(1, 0, 0, 0, 0));
}

mod control {
    use super::*;
    use crate::library::{Job, Origin, Queue, Request};
    use crate::session::Edit;

    fn queue() -> (mpsc::UnboundedSender<Job>, Queue) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (sender, Queue::new(receiver))
    }

    fn scan_job() -> (Job, oneshot::Receiver<Result<ScanReport, LibraryError>>) {
        scan_job_of("/nowhere")
    }

    fn scan_job_of(root: &str) -> (Job, oneshot::Receiver<Result<ScanReport, LibraryError>>) {
        let (reply, receiver) = oneshot::channel();
        let job = Job::Scan {
            root: PathBuf::from(root),
            reply,
            origin: Origin::Rescan,
        };
        (job, receiver)
    }

    #[test]
    fn removing_a_folder_answers_the_waiting_scans_within_it_as_stopped() {
        let (sender, mut queue) = queue();
        let (reply, _receiver) = oneshot::channel();
        let (inside, mut inside_reply) = scan_job_of("/gone/music/album");
        let (outside, mut outside_reply) = scan_job_of("/gone/other");
        sender.send(inside).expect("queued");
        sender.send(outside).expect("queued");
        assert!(matches!(queue.look(&reply), Control::Continue));

        queue.stop_scans_within(Path::new("/gone/music"));

        let report = inside_reply
            .try_recv()
            .expect("answered")
            .expect("a report");
        assert_eq!(
            report,
            ScanReport {
                stopped: true,
                ..ScanReport::default()
            }
        );
        assert!(outside_reply.try_recv().is_err());
        drop(sender);
        assert!(matches!(
            queue.next(),
            Some(Job::Scan { root, .. }) if root == Path::new("/gone/other")
        ));
        assert!(queue.next().is_none());
    }

    #[test]
    fn nothing_queued_lets_the_scan_go_on() {
        let (_sender, mut queue) = queue();
        let (reply, _receiver) = oneshot::channel();

        assert!(matches!(queue.look(&reply), Control::Continue));
    }

    #[test]
    fn a_shutdown_ends_the_scan_and_the_writer() {
        let (sender, mut queue) = queue();
        let (reply, _receiver) = oneshot::channel();
        sender.send(Job::Shutdown).expect("queued");

        assert!(matches!(queue.look(&reply), Control::Stop));
    }

    #[test]
    fn a_scan_nobody_awaits_any_more_is_dropped_but_the_writer_goes_on() {
        let (_sender, mut queue) = queue();
        let (reply, receiver) = oneshot::channel();
        drop(receiver);

        assert!(matches!(queue.look(&reply), Control::Abandon));
    }

    #[test]
    fn other_jobs_wait_their_turn_in_order() {
        let (sender, mut queue) = queue();
        let (reply, _receiver) = oneshot::channel();
        let (first, _first_reply) = scan_job();
        let (second, _second_reply) = scan_job();
        sender.send(first).expect("queued");
        sender.send(second).expect("queued");

        assert!(matches!(queue.look(&reply), Control::Continue));
        drop(sender);
        assert!(matches!(queue.next(), Some(Job::Scan { .. })));
        assert!(matches!(queue.next(), Some(Job::Scan { .. })));
        assert!(queue.next().is_none());
    }

    #[test]
    fn a_shutdown_behind_other_jobs_still_stops_the_scan() {
        let (sender, mut queue) = queue();
        let (reply, _receiver) = oneshot::channel();
        let (first, _first_reply) = scan_job();
        sender.send(first).expect("queued");
        sender.send(Job::Shutdown).expect("queued");

        assert!(matches!(queue.look(&reply), Control::Stop));
    }

    #[test]
    fn a_shutdown_hands_back_the_edits_before_it_and_drops_work_nobody_awaits() {
        let (sender, mut queue) = queue();
        let (reply, _receiver) = oneshot::channel();
        let (scan, _scan_reply) = scan_job();
        let edit = |entry| Request::Edits(vec![Edit::SetQueue(vec![StoredItem::Entry(entry)])]);
        for job in [edit(1).into(), scan, edit(2).into(), Job::Shutdown] {
            sender.send(job).expect("queued");
        }

        for wanted in [1, 2] {
            let served = queue.look(&reply);
            assert!(
                matches!(
                    &served,
                    Control::Serve(Request::Edits(edits))
                        if *edits == [Edit::SetQueue(vec![StoredItem::Entry(wanted)])]
                ),
                "{served:?}"
            );
        }
        assert!(matches!(queue.look(&reply), Control::Stop));

        drop(sender);
        assert!(matches!(queue.next(), Some(Job::Shutdown)));
        assert!(queue.next().is_none());
    }

    #[test]
    fn a_closed_queue_has_no_next_job() {
        let (sender, mut queue) = queue();
        drop(sender);

        assert!(queue.next().is_none());
    }
}

/// A world whose library reports its events to the test.
fn world_with_events() -> (World, mpsc::UnboundedReceiver<crate::LibraryEvent>) {
    let directory = tempfile::tempdir().expect("the temporary directory is created");
    fs_err::create_dir(directory.path().join("music")).expect("the music directory is made");
    let (events, receiver) = mpsc::unbounded_channel();
    let library = Library::open(&directory.path().join("library.db"), events).expect("it opens");
    (World { directory, library }, receiver)
}

#[tokio::test]
async fn a_scan_that_publishes_sends_one_event() {
    let (world, mut events) = world_with_events();
    world.put("no-tags.flac", "a.flac");
    world.put("no-tags.mp3", "b.mp3");

    world.scan().await;

    assert_eq!(
        next_change(&mut events).await,
        Some(crate::LibraryEvent::Changed)
    );
    world
        .library
        .session()
        .expect("the writer has finished the job");
    assert!(
        arrived_change(&mut events).is_none(),
        "one event for the whole scan"
    );
}

#[tokio::test]
async fn a_scan_that_changes_nothing_sends_nothing() {
    let (world, mut events) = world_with_events();
    world.put("no-tags.flac", "a.flac");
    world.scan().await;
    assert_eq!(
        next_change(&mut events).await,
        Some(crate::LibraryEvent::Changed)
    );

    world.scan().await;

    world
        .library
        .session()
        .expect("the writer has finished the job");
    assert!(arrived_change(&mut events).is_none());
}

#[tokio::test]
async fn reading_a_file_the_library_has_not_seen_sends_an_event() {
    let (world, mut events) = world_with_events();
    let path = world.put("no-tags.flac", "a.flac");

    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(
        next_change(&mut events).await,
        Some(crate::LibraryEvent::Changed)
    );
    world
        .library
        .tracks(vec![path])
        .await
        .expect("resolves again");
    world
        .library
        .session()
        .expect("the writer has finished the job");
    assert!(
        arrived_change(&mut events).is_none(),
        "a file it knows changes nothing"
    );
}

#[tokio::test]
async fn a_file_that_goes_missing_sends_an_event() {
    let (world, mut events) = world_with_events();
    let path = world.put("no-tags.flac", "a.flac");
    world.scan().await;
    assert_eq!(
        next_change(&mut events).await,
        Some(crate::LibraryEvent::Changed)
    );
    world.keep_music_there();
    fs_err::remove_file(path).expect("removed");

    world.scan().await;

    assert_eq!(
        next_change(&mut events).await,
        Some(crate::LibraryEvent::Changed)
    );
}

#[tokio::test]
async fn a_dropped_receiver_does_not_stop_the_library() {
    let (world, events) = world_with_events();
    drop(events);
    world.put("no-tags.flac", "a.flac");

    let report = world.scan().await;

    assert_eq!(report.added, 1);
}

mod stopping {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aeri_core::Stopper;

    use super::*;
    use crate::LibraryEvent;
    use crate::testing::on_read_under;

    /// Fewer than one batch, so one thread reads them in turn.
    const FILES: usize = 5;

    fn world_of_files() -> (World, mpsc::UnboundedReceiver<LibraryEvent>) {
        let (world, events) = world_with_events();
        for name in 0..FILES {
            world.put("no-tags.flac", &format!("{name}.flac"));
        }
        (world, events)
    }

    fn resolved(world: &World) -> PathBuf {
        fs_err::canonicalize(world.music()).expect("the folder resolves")
    }

    async fn stopper_of_the_scan(events: &mut mpsc::UnboundedReceiver<LibraryEvent>) -> Stopper {
        match events.recv().await {
            Some(LibraryEvent::JobRunning(job)) => job.stopper.expect("a caller started it"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_scan_asked_to_stop_reads_no_further_file_and_keeps_those_it_read() {
        let (world, mut events) = world_of_files();
        let given: Arc<OnceLock<Stopper>> = Arc::default();
        let reads = Arc::new(AtomicUsize::new(0));
        on_read_under(&resolved(&world), {
            let (given, reads) = (Arc::clone(&given), Arc::clone(&reads));
            move || {
                if reads.fetch_add(1, Ordering::SeqCst) == 1 {
                    given.wait().stop();
                }
            }
        });
        let library = world.library.clone();
        let music = world.music();
        let running = tokio::spawn(async move { library.scan(music).await });
        given
            .set(stopper_of_the_scan(&mut events).await)
            .expect("set once");

        let stopped = running.await.expect("joined").expect("it answers");

        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(
            stopped,
            ScanReport {
                stopped: true,
                ..report(2, 0, 0, 0, 0)
            }
        );
        assert_eq!(world.present(), 2);
        world.agrees_with_the_database();
    }

    #[tokio::test]
    async fn a_scan_whose_future_is_dropped_reads_no_further_file() {
        let (world, mut events) = world_of_files();
        let given: Arc<OnceLock<Stopper>> = Arc::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let (reading, at_first_read) = sync_channel(FILES);
        on_read_under(&resolved(&world), {
            let (given, reads) = (Arc::clone(&given), Arc::clone(&reads));
            move || {
                reads.fetch_add(1, Ordering::SeqCst);
                reading.send(()).expect("the test listens");
                // Held until the writer has noticed that nobody waits for the answer.
                while !given.wait().stop_requested() {
                    thread::yield_now();
                }
            }
        });
        let library = world.library.clone();
        let music = world.music();
        let running = tokio::spawn(async move { library.scan(music).await });
        given
            .set(stopper_of_the_scan(&mut events).await)
            .expect("set once");
        tokio::task::spawn_blocking(move || at_first_read.recv())
            .await
            .expect("joined")
            .expect("a file is read");

        running.abort();
        assert!(running.await.expect_err("it was dropped").is_cancelled());

        // Answered once the writer is done with the scan, and its scanner thread joined.
        world.library.session().expect("the writer goes on");
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_listing_asked_to_stop_takes_no_further_entry() {
        let directory = tempfile::tempdir().expect("the temporary directory is created");
        for name in ["a", "b", "c"] {
            let folder = directory.path().join(name);
            fs_err::create_dir(&folder).expect("made");
            fs_err::copy(fixture("no-tags.flac"), folder.join("one.flac")).expect("copied");
        }
        let stopper = Stopper::default();
        let mut taken = 0;
        let entries = jwalk::WalkDir::new(directory.path())
            .into_iter()
            .inspect(|_| {
                taken += 1;
                stopper.stop();
            });

        assert!(list(entries, directory.path(), &KnownFiles::new(), &stopper).is_none());
        assert_eq!(taken, 1);
    }
}

/// What `stat` of the file says now, to compare with what the snapshot says.
fn on_disk(path: &Path) -> FileStamp {
    FileStamp::of(&fs_err::metadata(path).expect("metadata")).expect("a modification time")
}

fn modify_at(path: &Path, modified: SystemTime) {
    fs_err::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("the file opens")
        .file()
        .set_modified(modified)
        .expect("the time is set");
}

impl World {
    /// The snapshot's stamp for `path`, spelled as the library knows it.
    fn stamp(&self, path: &Path) -> Option<FileStamp> {
        let canonical = fs_err::canonicalize(path).expect("the path resolves");
        self.library.snapshot().borrow().stamp(&canonical)
    }
}

#[tokio::test]
async fn the_snapshot_has_the_stamp_of_a_scanned_file_before_and_after_reopening() {
    let mut world = World::new();
    let path = world.put("custom-field.flac", "one.flac");
    modify_at(
        &path,
        UNIX_EPOCH + Duration::new(1_600_000_000, 123_456_789),
    );
    let stamp = on_disk(&path);

    world.scan().await;

    assert_eq!(world.stamp(&path), Some(stamp));

    world.library =
        Library::open(&world.directory.path().join("library.db"), silent()).expect("reopens");

    assert_eq!(world.stamp(&path), Some(stamp));
}

#[tokio::test]
async fn the_stamp_stays_that_of_the_tags_until_the_file_is_read_again() {
    let world = World::new();
    let path = world.put("no-tags.flac", "one.flac");
    world.scan().await;
    let read_at = on_disk(&path);

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file is rewritten");
    let rewritten = on_disk(&path);
    assert_ne!(rewritten, read_at);

    assert_eq!(world.stamp(&path), Some(read_at));
    world.scan().await;
    assert_eq!(world.stamp(&path), Some(rewritten));
}

#[tokio::test]
async fn a_file_read_without_a_scan_has_its_stamp() {
    let world = World::new();
    let path = world.put("custom-field.flac", "one.flac");
    let canonical = fs_err::canonicalize(&path).expect("the path resolves");

    world
        .library
        .tracks(vec![canonical])
        .await
        .expect("resolves");
    world.queue(&path).await;

    assert_eq!(world.stamp(&path), Some(on_disk(&path)));
}

#[tokio::test]
async fn a_file_that_comes_back_has_its_stamp() {
    let world = World::new();
    let path = world.put("custom-field.flac", "one.flac");
    let stamp = on_disk(&path);
    let bytes = fs_err::read(&path).expect("the bytes are read");
    world.scan().await;
    world.keep_music_there();
    fs_err::remove_file(&path).expect("the file is removed");
    world.scan().await;

    fs_err::write(&path, bytes).expect("the file is back");
    modify_at(&path, stamp.modified);
    world.scan().await;

    assert_eq!(world.stamp(&path), Some(stamp));
}

#[tokio::test]
async fn a_path_the_library_does_not_have_has_no_stamp() {
    let world = World::new();
    let path = world.put("no-tags.flac", "one.flac");

    assert_eq!(world.stamp(&path), None);
}

#[tokio::test]
async fn a_row_with_a_damaged_time_loads_and_has_no_stamp() {
    let mut world = World::new();
    let path = world.put("custom-field.flac", "one.flac");
    world.scan().await;
    world
        .database()
        .execute("UPDATE track SET mtime_ns = -1", [])
        .expect("the row is damaged");

    world.library =
        Library::open(&world.directory.path().join("library.db"), silent()).expect("it opens");

    assert_eq!(world.present(), 1);
    assert_eq!(world.stamp(&path), None);
}

#[tokio::test]
async fn a_file_whose_tags_were_never_read_has_no_stamp() {
    let mut world = World::new();
    let path = world.put("custom-field.flac", "one.flac");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let canonical = fs_err::canonicalize(&path).expect("the path resolves");
    world
        .library
        .tracks(vec![canonical])
        .await
        .expect("resolves");
    world.queue(&path).await;
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    assert_eq!(world.present(), 1);
    assert_eq!(world.stamp(&path), None);

    world.library =
        Library::open(&world.directory.path().join("library.db"), silent()).expect("reopens");

    assert_eq!(world.stamp(&path), None);
}

fn set_mode(path: &Path, mode: u32) {
    fs_err::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// Adds a file while it cannot be opened, so it gets a row that was never read.
async fn add_unreadable(world: &World) -> PathBuf {
    let path = world.put("id3v23-utf16.mp3", "one.mp3");
    let path = fs_err::canonicalize(path).expect("the path resolves");
    set_mode(&path, 0o000);
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    path
}

#[tokio::test]
async fn a_file_that_could_not_be_read_is_read_by_the_next_scan() {
    let world = World::new();
    let path = add_unreadable(&world).await;
    set_mode(&path, 0o644);

    assert_eq!(world.scan().await, report(0, 1, 0, 0, 0));
    assert_ne!(world.titles(), [""]);
    assert_eq!(world.stamp(&path), Some(on_disk(&path)));
    world.agrees_with_the_database();
    assert_eq!(world.scan().await, report(0, 0, 1, 0, 0));
}

#[tokio::test]
async fn a_file_that_still_cannot_be_read_is_counted_and_nothing_is_written() {
    let world = World::new();
    let path = add_unreadable(&world).await;
    world.scan().await;
    let database = world.database();
    let before = data_version(&database);

    assert_eq!(world.scan().await, report(0, 0, 0, 0, 1));
    assert_eq!(data_version(&database), before);
    assert_eq!(world.present(), 1);
    set_mode(&path, 0o644);
}

#[tokio::test]
async fn a_never_read_file_that_comes_back_still_unreadable_is_shown_again() {
    let world = World::new();
    let path = add_unreadable(&world).await;
    world.scan().await;
    let away = world.directory.path().join("away.mp3");
    world.keep_music_there();
    fs_err::rename(&path, &away).expect("the file is moved away");
    world.scan().await;
    assert_eq!(world.present(), 0);
    fs_err::rename(&away, &path).expect("the file is moved back");

    assert_eq!(world.scan().await, report(1, 0, 0, 0, 1));
    assert_eq!(world.present(), 1);
    world.agrees_with_the_database();
    set_mode(&path, 0o644);
}

#[tokio::test]
async fn a_never_read_file_that_comes_back_readable_is_read() {
    let world = World::new();
    let path = add_unreadable(&world).await;
    world.scan().await;
    let away = world.directory.path().join("away.mp3");
    world.keep_music_there();
    fs_err::rename(&path, &away).expect("the file is moved away");
    world.scan().await;
    set_mode(&away, 0o644);
    fs_err::rename(&away, &path).expect("the file is moved back");

    assert_eq!(world.scan().await, report(1, 0, 0, 0, 0));
    assert_ne!(world.titles(), [""]);
    assert_eq!(world.stamp(&path), Some(on_disk(&path)));
}

#[test]
fn a_stamp_the_columns_cannot_hold_has_no_columns() {
    let too_long = FileStamp {
        size: u64::MAX,
        modified: UNIX_EPOCH,
    };
    let before_the_epoch = FileStamp {
        size: 1,
        modified: UNIX_EPOCH - Duration::from_nanos(1),
    };
    let too_late = FileStamp {
        size: 1,
        modified: UNIX_EPOCH + Duration::from_nanos(u64::MAX),
    };

    assert_eq!(stamp_columns(too_long), None);
    assert_eq!(stamp_columns(before_the_epoch), None);
    assert_eq!(stamp_columns(too_late), None);
}

#[test]
fn a_negative_column_is_no_stamp() {
    assert_eq!(stamp_of(-1, 0), None);
    assert_eq!(stamp_of(0, -1), None);
}

proptest! {
    #[test]
    fn the_columns_give_back_the_stamp(size in 0..=i64::MAX, mtime_ns in 0..=i64::MAX) {
        let stamp = FileStamp {
            size: size.unsigned_abs(),
            modified: UNIX_EPOCH + Duration::from_nanos(mtime_ns.unsigned_abs()),
        };

        let columns = stamp_columns(stamp);

        prop_assert_eq!(columns, Some((size, mtime_ns)));
        prop_assert_eq!(stamp_of(size, mtime_ns), Some(stamp));
    }
}

#[tokio::test]
async fn a_panic_while_reading_a_file_counts_it_unreadable_and_the_scan_goes_on() {
    let world = World::new();
    world.put("no-tags.flac", "a.flac");
    let second = world.put("no-tags.flac", "b.flac");
    world.put("no-tags.flac", "c.flac");
    panic_on_read(&fs_err::canonicalize(second).expect("the path resolves"), 0);

    assert_eq!(world.scan().await, report(2, 0, 0, 0, 1));
    assert_eq!(world.present(), 2);
    world.agrees_with_the_database();

    assert_eq!(world.scan().await, report(1, 0, 2, 0, 0));
}

/// What the jobs of a scan were, from the events up to the first that ends one.
async fn job_until_it_ends(
    events: &mut mpsc::UnboundedReceiver<crate::LibraryEvent>,
) -> Vec<(u64, Option<u64>)> {
    let mut seen = Vec::new();
    loop {
        match events.recv().await.expect("the library is running") {
            crate::LibraryEvent::JobRunning(job) => seen.push((job.done, job.total)),
            crate::LibraryEvent::JobEnded(_) => return seen,
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_scan_counts_every_file_it_looks_at_once() {
    let (world, mut events) = world_with_events();
    for number in 0..=CHUNK {
        fs_err::write(world.music().join(format!("{number}.flac")), b"not audio")
            .expect("the file is written");
    }

    world.scan().await;
    let seen = job_until_it_ends(&mut events).await;

    let files = u64::try_from(CHUNK + 1).expect("it fits");
    let done: Vec<u64> = seen.iter().map(|(done, _)| *done).collect();
    assert_eq!(seen[..2], [(0, None), (0, Some(files))]);
    assert_eq!(done.len(), 4, "one step for each batch: {done:?}");
    assert_eq!(done.last(), Some(&files));
    assert!(done.is_sorted());
}

/// What the writer does between two batches of a scan, held part-way.
mod during {
    use aeri_core::{ChangeSet, FileChange};

    use super::*;
    use crate::Edit;
    use crate::testing::{Held, PATIENCE, World, move_file, session, title, write_new_title};

    /// A scan of the music folder, sent to the writer.
    async fn start(world: &World) -> tokio::task::JoinHandle<Result<ScanReport, LibraryError>> {
        let library = world.library.clone();
        let music = world.music();
        let running = tokio::spawn(async move { library.scan(music).await });
        // The runtime has one thread: without this, the scan is not sent while the test waits.
        tokio::task::yield_now().await;
        running
    }

    async fn finished(
        running: tokio::task::JoinHandle<Result<ScanReport, LibraryError>>,
    ) -> ScanReport {
        tokio::time::timeout(PATIENCE, running)
            .await
            .expect("the scan ends")
            .expect("joined")
            .expect("it scans")
    }

    fn files(world: &World, names: &[&str]) {
        for name in names {
            world.put("id3v24-multi-artist.mp3", name);
        }
    }

    /// Gives every file a new time, so that the next scan reads it again.
    fn touch(world: &World, names: &[&str]) {
        for name in names {
            let file = fs_err::OpenOptions::new()
                .write(true)
                .open(world.music().join(name))
                .expect("it opens");
            file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000))
                .expect("the time is set");
        }
    }

    #[tokio::test]
    async fn an_edit_is_stored_before_the_scan_ends() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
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
        assert_eq!(finished(running).await.added, 2);
    }

    #[tokio::test]
    async fn a_tag_write_of_a_file_the_scan_read_and_has_yet_to_store_keeps_its_new_tags() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3", "c.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();

        write_new_title(&world, &first).await;
        assert!(!running.is_finished());
        drop(held);
        let report = finished(running).await;

        assert_eq!(title(&world, &first).as_deref(), Some("New"));
        assert_eq!((report.added, report.unchanged), (3, 0));
    }

    #[tokio::test]
    async fn a_tag_write_of_a_track_the_scan_read_before_it_keeps_its_new_tags() {
        let world = World::new();
        let names = ["a.mp3", "b.mp3", "c.mp3"];
        files(&world, &names);
        world.library.scan(world.music()).await.expect("it scans");
        touch(&world, &names);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();

        write_new_title(&world, &first).await;
        assert_eq!(title(&world, &first).as_deref(), Some("New"));
        drop(held);
        let report = finished(running).await;

        assert_eq!(title(&world, &first).as_deref(), Some("New"));
        assert_eq!((report.changed, report.unchanged), (2, 1));
    }

    #[tokio::test]
    async fn a_track_reconnected_during_a_scan_is_not_marked_missing_by_it() {
        let world = World::new();
        files(&world, &["old.mp3"]);
        world.library.scan(world.music()).await.expect("it scans");
        let (old, new) = (world.music().join("old.mp3"), world.music().join("new.mp3"));
        fs_err::rename(&old, &new).expect("renamed");
        world.put("no-tags.flac", "a.flac");
        world.put("no-tags.flac", "b.flac");
        let held = Held::under(&world.music());
        let running = start(&world).await;
        held.first();

        tokio::time::timeout(PATIENCE, world.library.reconnect(old, new.clone()))
            .await
            .expect("it is reconnected while the scan is held")
            .expect("it reconnects");
        drop(held);
        let report = finished(running).await;

        assert_eq!(
            report,
            ScanReport {
                added: 2,
                unchanged: 1,
                ..ScanReport::default()
            }
        );
        assert_eq!(world.snapshot().len(), 3);
    }

    #[tokio::test]
    async fn a_result_for_a_row_that_went_meanwhile_is_dropped() {
        let world = World::new();
        files(&world, &["old.mp3", "new.mp3"]);
        world.library.scan(world.music()).await.expect("it scans");
        let (old, new) = (world.music().join("old.mp3"), world.music().join("new.mp3"));
        touch(&world, &["new.mp3"]);
        fs_err::remove_file(&old).expect("removed");
        world.put("no-tags.flac", "a.flac");
        let held = Held::under(&world.music());
        let running = start(&world).await;
        held.first();

        tokio::time::timeout(PATIENCE, world.library.reconnect(old, new.clone()))
            .await
            .expect("it is reconnected while the scan is held")
            .expect("it reconnects");
        drop(held);
        let report = finished(running).await;

        assert_eq!(
            report,
            ScanReport {
                added: 1,
                unchanged: 1,
                ..ScanReport::default()
            }
        );
        assert_eq!(world.snapshot().len(), 2);
    }

    #[tokio::test]
    async fn a_file_moved_before_the_scan_stored_it_is_stored_where_it_went() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        let moved = world.music().join("moved.mp3");
        let stamp = FileStamp::of(&fs_err::metadata(&first).expect("it is there")).expect("timed");
        let change = FileChange::moved(first.clone(), stamp, moved.clone()).expect("another path");
        let changes = Arc::new(ChangeSet::new([change]).expect("one change"));

        let applied = tokio::time::timeout(PATIENCE, world.library.apply(changes))
            .await
            .expect("the move reports while the scan is held")
            .expect("the library runs");
        assert_eq!(applied.applied.len(), 1, "{applied:?}");
        drop(held);
        let report = finished(running).await;

        assert_eq!((report.added, report.missing), (2, 0));
        let other = world.music().join(if first.ends_with("a.mp3") {
            "b.mp3"
        } else {
            "a.mp3"
        });
        let mut stored: Vec<aeri_core::Source> = world
            .snapshot()
            .iter()
            .map(|track| track.source.clone())
            .collect();
        stored.sort_by_key(|source| format!("{source:?}"));
        let mut expected = [other, moved].map(aeri_core::Source::File);
        expected.sort_by_key(|source| format!("{source:?}"));
        assert_eq!(stored, expected);
    }

    #[tokio::test]
    async fn a_file_written_and_then_moved_is_shown_where_it_went_with_its_new_tags() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        let moved = world.music().join("moved.mp3");

        write_new_title(&world, &first).await;
        move_file(&world, &first, &moved).await;
        drop(held);
        finished(running).await;

        assert_eq!(title(&world, &moved).as_deref(), Some("New"));
        assert_eq!(world.snapshot().len(), 2);
    }

    #[tokio::test]
    async fn a_file_written_between_two_moves_keeps_its_new_tags() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        let (between, moved) = (
            world.music().join("between.mp3"),
            world.music().join("moved.mp3"),
        );

        move_file(&world, &first, &between).await;
        write_new_title(&world, &between).await;
        move_file(&world, &between, &moved).await;
        drop(held);
        finished(running).await;

        assert_eq!(title(&world, &moved).as_deref(), Some("New"));
        assert_eq!(world.snapshot().len(), 2);
    }

    #[tokio::test]
    async fn a_file_whose_name_another_took_is_stored_where_it_went() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        let moved = world.music().join("moved.mp3");

        move_file(&world, &first, &moved).await;
        // Another file, of another time, takes the name the scan read.
        let name = first
            .file_name()
            .and_then(|name| name.to_str())
            .expect("named");
        files(&world, &[name]);
        touch(&world, &[name]);
        drop(held);
        finished(running).await;

        let stored: Vec<aeri_core::Source> = world
            .snapshot()
            .iter()
            .map(|track| track.source.clone())
            .collect();
        assert_eq!(stored.len(), 2);
        assert!(stored.contains(&aeri_core::Source::File(moved)));
        assert!(!stored.contains(&aeri_core::Source::File(first)));
    }

    #[tokio::test]
    async fn a_file_read_both_before_and_after_a_move_is_stored_once() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::opening(&world.music());
        let running = start(&world).await;
        let first = held.first();
        // The second file goes elsewhere and the first takes its name, which the scan then reads.
        let second = world.music().join(if first.ends_with("a.mp3") {
            "b.mp3"
        } else {
            "a.mp3"
        });
        let changes = [
            (&second, world.music().join("c.mp3")),
            (&first, second.clone()),
        ]
        .map(|(from, to)| {
            let stamp =
                FileStamp::of(&fs_err::metadata(from).expect("it is there")).expect("timed");
            FileChange::moved(from.clone(), stamp, to).expect("another path")
        });
        let changes = Arc::new(ChangeSet::new(changes).expect("one change per file"));

        let applied = tokio::time::timeout(PATIENCE, world.library.apply(changes))
            .await
            .expect("the moves report while the scan is held")
            .expect("the library runs");
        assert_eq!(applied.applied.len(), 2, "{applied:?}");
        drop(held);
        let report = finished(running).await;

        assert_eq!((report.added, report.unchanged), (1, 1));
        let stored: Vec<aeri_core::Source> = world
            .snapshot()
            .iter()
            .map(|track| track.source.clone())
            .collect();
        assert_eq!(stored, [aeri_core::Source::File(second)]);
    }

    /// Gives the file at `path` another title, of the same length, so its size stays.
    fn other_title(path: &Path) {
        let mut bytes = fs_err::read(path).expect("it reads");
        let at = bytes
            .windows(4)
            .position(|window| window == b"Trio")
            .expect("the fixture has its title");
        bytes[at..at + 4].copy_from_slice(b"Duet");
        fs_err::write(path, bytes).expect("it is written");
    }

    /// Sets when the file at `path` was last modified.
    fn set_time(path: &Path, seconds: u64) {
        let file = fs_err::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("it opens");
        file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .expect("the time is set");
    }

    /// Each stored file with its title, by path.
    fn titles(world: &World) -> Vec<(PathBuf, String)> {
        let mut titles: Vec<(PathBuf, String)> = world
            .snapshot()
            .iter()
            .map(|track| {
                let aeri_core::Source::File(path) = &track.source else {
                    panic!("a file: {track:?}");
                };
                let title = track.tags.title().expect("titled").to_owned();
                (path.clone(), title)
            })
            .collect();
        titles.sort();
        titles
    }

    /// Two files with titles of their own, last modified at `times`, and a scan held at the
    /// second it reads.
    async fn two_held(
        world: &World,
        held_at: fn(&Path) -> Held,
        times: [u64; 2],
    ) -> (
        Held,
        tokio::task::JoinHandle<Result<ScanReport, LibraryError>>,
        [(PathBuf, &'static str); 2],
    ) {
        files(world, &["a.mp3", "b.mp3"]);
        let (a, b) = (world.music().join("a.mp3"), world.music().join("b.mp3"));
        other_title(&b);
        set_time(&a, times[0]);
        set_time(&b, times[1]);
        let held = held_at(&world.music());
        let running = start(world).await;
        let read = held.first();
        let mut both = [(a, "Trio"), (b, "Duet")];
        if read != both[0].0 {
            both.reverse();
        }
        (held, running, both)
    }

    /// Moves each file to its new path, as one change.
    async fn move_files(world: &World, moves: [(&Path, &Path); 2]) {
        let changes = moves.map(|(from, to)| {
            let stamp =
                FileStamp::of(&fs_err::metadata(from).expect("it is there")).expect("timed");
            FileChange::moved(from.to_owned(), stamp, to.to_owned()).expect("another path")
        });
        let changes = Arc::new(ChangeSet::new(changes).expect("one change per file"));
        let applied = tokio::time::timeout(PATIENCE, world.library.apply(changes))
            .await
            .expect("the moves report while the scan is held")
            .expect("the library runs");
        assert_eq!(applied.applied.len(), 2, "{applied:?}");
    }

    #[tokio::test]
    async fn a_name_taken_as_the_scan_opens_it_does_not_give_one_file_the_others_tags() {
        let world = World::new();
        let (held, running, [(first, title), (second, _)]) =
            two_held(&world, Held::opening, [1, 2]).await;
        let third = world.music().join("c.mp3");

        move_files(&world, [(&second, &third), (&first, &second)]).await;
        drop(held);
        finished(running).await;

        // The moved second file is left to the next scan; nothing else may be stored for it.
        assert_eq!(titles(&world), [(second, title.to_owned())]);
    }

    #[tokio::test]
    async fn a_file_of_the_same_size_and_time_taking_a_name_does_not_take_its_tags() {
        let world = World::new();
        let (held, running, [(first, title), (second, other)]) =
            two_held(&world, Held::under, [1, 1]).await;
        let third = world.music().join("c.mp3");

        move_files(&world, [(&first, &third), (&second, &first)]).await;
        drop(held);
        finished(running).await;

        let stored = [(first, other.to_owned()), (third, title.to_owned())];
        assert_eq!(titles(&world), stored);
    }

    /// A write or a move the writer has yet to hear of looks to it like any other change.
    #[tokio::test]
    async fn a_file_changed_after_it_was_read_while_another_moved_is_still_stored() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        let second = world.music().join(if first.ends_with("a.mp3") {
            "b.mp3"
        } else {
            "a.mp3"
        });

        move_file(&world, &second, &world.music().join("moved.mp3")).await;
        set_time(&first, 1);
        drop(held);
        finished(running).await;

        assert!(titles(&world).iter().any(|(path, _)| *path == first));
        // Its time differs from the one stored, so the next scan reads it again.
        let report = world.library.scan(world.music()).await.expect("it scans");
        assert_eq!(report.changed, 1);
    }

    #[tokio::test]
    async fn a_dropped_result_for_a_file_already_counted_is_not_counted_again() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3", "c.mp3"]);
        world.library.scan(world.music()).await.expect("it scans");
        // As a database from before aeri knew audio by its identity: the next scan reads each
        // file for it, and counts it as unchanged.
        world
            .raw()
            .execute("UPDATE track SET audio = NULL", [])
            .expect("cleared");
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();

        write_new_title(&world, &first).await;
        drop(held);
        let report = finished(running).await;

        assert_eq!((report.changed, report.unchanged), (0, 3));
        assert_eq!(title(&world, &first).as_deref(), Some("New"));
    }

    #[tokio::test]
    async fn a_folder_respelled_before_the_scan_stored_its_files_stores_them_under_the_new_name() {
        let world = World::new();
        files(&world, &["album/a.mp3", "album/b.mp3"]);
        let (old, new) = (world.music().join("album"), world.music().join("Album"));
        let tracks = ["a.mp3", "b.mp3"].map(|name| old.join(name));
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        let stamp = FileStamp::of(&fs_err::metadata(&old).expect("it is there")).expect("timed");
        let change =
            FileChange::folder_name(old.clone(), stamp, new.clone(), tracks).expect("another case");
        let changes = Arc::new(ChangeSet::new([change]).expect("one change"));

        let applied = tokio::time::timeout(PATIENCE, world.library.apply(changes))
            .await
            .expect("the rename reports while the scan is held")
            .expect("the library runs");
        assert_eq!(applied.applied.len(), 1, "{applied:?}");
        drop(held);
        finished(running).await;

        // The file not yet read is there too where the disk still answers to its old name.
        let stored: Vec<PathBuf> = world
            .snapshot()
            .iter()
            .filter_map(|track| match &track.source {
                aeri_core::Source::File(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        let first = new.join(first.file_name().expect("a file"));
        assert!(stored.contains(&first), "{stored:?}");
        assert!(
            stored.iter().all(|path| path.starts_with(&new)),
            "{stored:?}"
        );
    }

    #[tokio::test]
    async fn an_entry_added_for_a_file_the_scan_has_yet_to_store_gets_its_tags() {
        let world = World::new();
        files(&world, &["a.mp3", "b.mp3"]);
        let held = Held::under(&world.music());
        let running = start(&world).await;
        let first = held.first();
        for edit in [
            Edit::CreatePlaylist {
                id: 1,
                name: "during".into(),
            },
            Edit::Insert {
                playlist: 1,
                before: None,
                entries: vec![(1, first.clone())],
            },
        ] {
            world.library.edit(edit).expect("queued");
        }
        session(&world);

        drop(held);
        let report = finished(running).await;

        assert_eq!((report.added, report.unchanged), (2, 0));
        let stored = session(&world);
        let track = &stored.playlists[0].entries[0].track;
        assert!(track.tags.title().is_some(), "{track:?}");
        assert_eq!(world.snapshot().len(), 2);
    }
}

/// Folders whose disk is not there: what the snapshot says of them, and what a scan refuses.
mod absent {
    use super::*;
    use crate::testing::World;

    /// A library folder `name` in the music directory, holding one track.
    async fn folder(world: &World, name: &str) -> PathBuf {
        let folder = world.music().join(name);
        fs_err::create_dir(&folder).expect("the folder is made");
        put(&folder);
        world.library.scan(folder.clone()).await.expect("scans");
        folder
    }

    fn put(folder: &Path) {
        let fixture = crate::testing::fixture("no-tags.flac");
        fs_err::copy(fixture, folder.join("a.flac")).expect("the fixture is copied");
    }

    fn is_absent(world: &World, folder: &Path) -> bool {
        world.library.snapshot().borrow().is_absent(folder)
    }

    async fn refused(world: &World, root: &Path, named: &Path) {
        let refusal = world.library.scan(root.to_owned()).await;

        assert!(
            matches!(&refusal, Err(LibraryError::NotThere { path }) if path == named),
            "{refusal:?}"
        );
    }

    #[tokio::test]
    async fn each_folder_is_absent_until_a_scan_finds_it() {
        let world = World::new();
        let (one, two) = (folder(&world, "one").await, folder(&world, "two").await);
        assert!(!is_absent(&world, &one));

        fs_err::remove_dir_all(&one).expect("gone");
        refused(&world, &one, &one).await;
        fs_err::remove_file(two.join("a.flac")).expect("emptied");
        refused(&world, &two, &two).await;

        assert!(is_absent(&world, &one) && is_absent(&world, &two));
        put(&two);
        world.library.scan(two.clone()).await.expect("scans");
        assert!(is_absent(&world, &one) && !is_absent(&world, &two));
    }

    #[tokio::test]
    async fn an_absent_folder_is_still_absent_when_the_library_is_opened_again() {
        let world = World::new();
        let one = folder(&world, "one").await;
        fs_err::remove_dir_all(&one).expect("gone");
        refused(&world, &one, &one).await;
        let World { directory, library } = world;
        drop(library);

        let library = Library::open(&directory.path().join("library.db"), silent()).expect("opens");

        assert!(library.snapshot().borrow().is_absent(&one));
    }

    /// Puts an empty folder where `folder` was, as a disk that is unmounted can leave.
    fn unmount(folder: &Path) {
        fs_err::rename(folder, away(folder)).expect("the disk goes");
        fs_err::create_dir(folder).expect("the mount point stays");
    }

    fn mount(folder: &Path) {
        fs_err::remove_dir(folder).expect("the mount point is empty");
        fs_err::rename(away(folder), folder).expect("the disk is back");
    }

    /// Outside the music directory, so no scan of it finds what is there.
    fn away(folder: &Path) -> PathBuf {
        let music = folder.parent().expect("has a parent");
        music.with_file_name("away")
    }

    /// Unmounts `folder` after the next scan of `scanned` has checked it, before it is listed.
    fn unmount_during_scan(scanned: &Path, folder: &Path) {
        let (folder, once) = (folder.to_owned(), std::sync::Once::new());
        crate::testing::on_listing_under(scanned, move || once.call_once(|| unmount(&folder)));
    }

    fn folders(world: &World) -> Vec<PathBuf> {
        world.library.snapshot().borrow().folders().to_vec()
    }

    #[tokio::test]
    async fn a_parent_of_an_absent_folder_is_refused_and_replaces_nothing() {
        let world = World::new();
        let one = folder(&world, "one").await;
        unmount(&one);
        // A copy of the track, which the disk being away must not give it to.
        put(&world.music());

        refused(&world, &world.music(), &one).await;

        assert_eq!(folders(&world), std::slice::from_ref(&one));
        assert!(is_absent(&world, &one));
        assert_eq!(world.snapshot().len(), 1);
        mount(&one);
        let report = world.library.scan(world.music()).await.expect("scans");
        assert_eq!((report.added, report.missing, report.moved), (1, 0, 0));
        assert_eq!(folders(&world), [world.music()]);
    }

    #[tokio::test]
    async fn a_parent_of_a_removed_absent_folder_is_scanned() {
        let world = World::new();
        let one = folder(&world, "one").await;
        fs_err::remove_dir_all(&one).expect("gone");
        put(&world.music());
        refused(&world, &world.music(), &one).await;
        world
            .library
            .remove_folder(one.clone())
            .await
            .expect("removed");

        world.library.scan(world.music()).await.expect("scans");

        assert_eq!(folders(&world), [world.music()]);
    }

    #[tokio::test]
    async fn a_folder_that_goes_during_its_scan_is_refused_and_nothing_is_missing() {
        let world = World::new();
        let one = folder(&world, "one").await;
        unmount_during_scan(&one, &one);

        refused(&world, &one, &one).await;

        assert!(is_absent(&world, &one));
        assert_eq!(world.snapshot().len(), 1);
    }

    #[tokio::test]
    async fn a_new_folder_that_goes_during_its_first_scan_is_not_added() {
        let world = World::new();
        let fresh = world.music().join("fresh");
        fs_err::create_dir(&fresh).expect("the folder is made");
        put(&fresh);
        let (unplugged, once) = (fresh.clone(), std::sync::Once::new());
        crate::testing::on_listing_under(&fresh, move || {
            once.call_once(|| fs_err::rename(&unplugged, away(&unplugged)).expect("the disk goes"));
        });

        refused(&world, &fresh, &fresh).await;

        assert!(folders(&world).is_empty() && !is_absent(&world, &fresh));
    }

    #[tokio::test]
    async fn a_parent_scan_during_which_a_folder_goes_replaces_nothing() {
        let world = World::new();
        let (one, two) = (folder(&world, "one").await, folder(&world, "two").await);
        put(&world.music());
        unmount_during_scan(&world.music(), &one);

        refused(&world, &world.music(), &one).await;

        assert_eq!(folders(&world), [one.clone(), two.clone()]);
        assert!(is_absent(&world, &one) && !is_absent(&world, &two));
        // The two tracks of the folders: the file between them is in neither.
        assert_eq!(world.snapshot().len(), 2);
        mount(&one);
        let report = world.library.scan(world.music()).await.expect("scans");
        assert_eq!((report.missing, report.moved), (0, 0));
        assert_eq!(folders(&world), [world.music()]);
    }

    #[tokio::test]
    async fn a_gone_folder_with_no_tracks_is_refused_as_not_there() {
        let world = World::new();
        let empty = world.music().join("empty");
        fs_err::create_dir(&empty).expect("made");
        world.library.scan(empty.clone()).await.expect("scans");
        fs_err::remove_dir(&empty).expect("gone");

        refused(&world, &empty, &empty).await;
    }

    #[tokio::test]
    async fn a_gone_directory_with_known_tracks_is_refused_though_in_no_folder() {
        let world = World::new();
        let one = folder(&world, "one").await;
        world
            .library
            .remove_folder(one.clone())
            .await
            .expect("removed");
        fs_err::remove_dir_all(&one).expect("gone");

        refused(&world, &one, &one).await;
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_looked_into_is_there() {
        let world = World::new();
        let one = folder(&world, "one").await;
        fs_err::set_permissions(&one, std::fs::Permissions::from_mode(0o000)).expect("chmod");

        let report = world.library.scan(one.clone()).await;

        fs_err::set_permissions(&one, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(report.expect("scans").missing, 0);
        assert!(!is_absent(&world, &one));
    }
}
