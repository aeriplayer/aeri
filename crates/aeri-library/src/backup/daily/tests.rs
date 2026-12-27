use std::collections::BTreeSet;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aeri_core::{PlaybackOrder, ReplayGainMode, Volume};
use rusqlite::Connection;

use super::Schedule;
use crate::schema::STEPS;
use crate::testing::{on_copy_of, silent, without_write_ahead_log};
use crate::watch::QUIET;
use crate::{Edit, Library, State};

/// 2030-03-17T17:46:40Z, the time the tests start at.
const NOW: u64 = 1_900_000_000;

const HOUR: Duration = Duration::from_hours(1);

/// A temporary directory holding `library.db`, with the time the library is told it is.
struct Tree {
    directory: tempfile::TempDir,
    now: Arc<Mutex<SystemTime>>,
    /// How many times the library has asked what time it is.
    looks: Arc<AtomicUsize>,
}

impl Tree {
    /// A database that holds nothing.
    fn empty() -> Self {
        let tree = Self::unmade();
        tree.make();
        tree
    }

    /// A directory with no database in it yet.
    fn unmade() -> Self {
        Self {
            directory: tempfile::tempdir().expect("the temporary directory is created"),
            now: Arc::new(Mutex::new(UNIX_EPOCH + Duration::from_secs(NOW))),
            looks: Arc::default(),
        }
    }

    fn make(&self) {
        drop(crate::schema::connect(&self.database()).expect("the database is made"));
    }

    /// A database that holds one playlist.
    fn new() -> Self {
        let tree = Self::empty();
        tree.raw()
            .execute(
                "INSERT INTO playlist (id, name, position) VALUES (1, 'mine', 0)",
                [],
            )
            .expect("the playlist is inserted");
        tree
    }

    fn database(&self) -> PathBuf {
        self.directory.path().join("library.db")
    }

    fn backups(&self) -> PathBuf {
        self.directory.path().join("library.db.backups")
    }

    fn raw(&self) -> Connection {
        Connection::open(self.database()).expect("the database opens")
    }

    /// Adds enough tracks that SQLite is still reading a copy when its progress handler first
    /// runs.
    fn add_tracks(&self) {
        self.raw()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                 INSERT INTO track (path, size, mtime_ns) SELECT CAST('/' || i AS BLOB), 1, 1 FROM n",
            )
            .expect("the tracks are inserted");
    }

    fn pass(&self, time: Duration) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) += time;
    }

    /// Opens the library, to look for a copy to make as it starts and `every` so often after.
    fn open_every(&self, every: Duration) -> Library {
        let now = Arc::clone(&self.now);
        let looks = Arc::clone(&self.looks);
        let schedule = Schedule {
            now: Arc::new(move || {
                looks.fetch_add(1, Ordering::SeqCst);
                *now.lock().unwrap_or_else(PoisonError::into_inner)
            }),
            every,
        };
        Library::open_with(&self.database(), QUIET, schedule, silent()).expect("it opens")
    }

    /// Opens the library and closes it: whatever copy was due has then been made.
    fn run(&self) {
        drop(self.open_every(HOUR));
    }

    fn put(&self, name: &str) {
        fs_err::create_dir_all(self.backups()).expect("the directory is made");
        fs_err::write(self.backups().join(name), "a copy").expect("the file is written");
    }

    /// The names in the backup directory; none when there is no directory.
    fn files(&self) -> BTreeSet<String> {
        let Ok(entries) = fs_err::read_dir(self.backups()) else {
            return BTreeSet::new();
        };
        entries
            .map(|entry| {
                let name = entry.expect("the entry reads").file_name();
                name.into_string().expect("the name is UTF-8")
            })
            .collect()
    }
}

/// The name of the copy made at [`NOW`].
fn made_now() -> String {
    format!("20300317T174640.000Z-v{}-daily.db", STEPS.len())
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        thread::yield_now();
    }
}

fn playlists(database: &std::path::Path) -> Vec<String> {
    Connection::open(database)
        .expect("the database opens")
        .prepare("SELECT name FROM playlist ORDER BY id")
        .expect("prepares")
        .query_map([], |row| row.get(0))
        .expect("queries")
        .collect::<rusqlite::Result<_>>()
        .expect("the rows are there")
}

#[test]
fn a_copy_is_made_when_there_is_none() {
    let tree = Tree::new();

    tree.run();

    assert_eq!(tree.files(), names(&[&made_now()]));
    assert_eq!(playlists(&tree.backups().join(made_now())), ["mine"]);
}

#[test]
fn a_copy_is_made_when_the_newest_is_over_a_day_old_or_dated_in_the_future() {
    for seeded in [
        "20300316T174639.999Z-v1-daily.db",
        "20300317T174640.001Z-v1-daily.db",
        "99990101T000000.000Z-v1-daily.db",
    ] {
        let tree = Tree::new();
        tree.put(seeded);

        tree.run();

        assert_eq!(tree.files(), names(&[seeded, &made_now()]), "{seeded}");
    }
}

#[test]
fn no_copy_is_made_when_one_is_at_most_a_day_old() {
    for seeded in [
        "20300316T174640.000Z-v1-daily.db",
        "20300317T174640.000Z-v1-daily.db",
    ] {
        let tree = Tree::new();
        tree.put(seeded);

        tree.run();

        assert_eq!(tree.files(), names(&[seeded]), "{seeded}");
    }
}

#[test]
fn a_copy_dated_in_the_future_does_not_make_one_at_every_look() {
    let tree = Tree::new();
    let future = "99990101T000000.000Z-v1-daily.db";
    tree.put(future);
    tree.run();

    tree.pass(HOUR);
    tree.run();

    assert_eq!(tree.files(), names(&[future, &made_now()]));
}

#[test]
fn a_copy_made_before_a_migration_does_not_count_as_the_daily_one() {
    let tree = Tree::new();
    let other = "20300317T170000.000Z-v1-migration.db";
    tree.put(other);

    tree.run();

    assert_eq!(tree.files(), names(&[other, &made_now()]));
}

#[test]
fn a_session_that_stays_open_makes_the_next_copy_when_it_is_due() {
    let tree = Tree::new();
    let library = tree.open_every(Duration::from_millis(1));
    wait_until("the first copy", || tree.files().contains(&made_now()));

    tree.pass(25 * HOUR);

    let next = format!("20300318T184640.000Z-v{}-daily.db", STEPS.len());
    wait_until("the next copy", || tree.files().contains(&next));
    drop(library);
    assert_eq!(tree.files(), names(&[&made_now(), &next]));
}

#[test]
fn an_edit_sent_during_a_copy_is_stored_without_waiting_for_it() {
    let tree = Tree::new();
    tree.add_tracks();
    let (started, copying) = mpsc::channel();
    let (finish, finished) = mpsc::channel::<()>();
    let finished = Mutex::new(finished);
    on_copy_of(&tree.database(), move || {
        started.send(()).expect("the test is listening");
        let finished = finished.lock().unwrap_or_else(PoisonError::into_inner);
        finished.recv().expect("the test says when");
    });
    let library = tree.open_every(HOUR);
    copying
        .recv_timeout(Duration::from_secs(30))
        .expect("the copy starts");

    library
        .edit(Edit::CreatePlaylist {
            id: 2,
            name: "new".into(),
        })
        .expect("the edit is sent");
    library
        .edit(Edit::SetState(State {
            active: Some(2),
            cursor: None,
            resume: None,
            order: PlaybackOrder::Default,
            volume: Volume::UNITY,
            replay_gain: ReplayGainMode::default(),
        }))
        .expect("the edit is sent");
    // Answered only once the edits are written, while the copy is still held up.
    let session = library.session().expect("the writer answers");

    assert_eq!(session.playlists.len(), 2);
    finish.send(()).expect("the copy is waiting");
    drop(library);
    let copy = tree.backups().join(made_now());
    assert_eq!(playlists(&copy), ["mine"]);
    let whole: String = Connection::open(&copy)
        .expect("the copy opens")
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .expect("it is checked");
    assert_eq!(whole, "ok");
}

#[test]
fn without_a_write_ahead_log_an_edit_sent_during_a_long_copy_is_stored() {
    let tree = Tree::unmade();
    without_write_ahead_log(&tree.database());
    tree.make();
    tree.add_tracks();
    let (started, copying) = mpsc::channel();
    on_copy_of(&tree.database(), move || {
        started.send(()).expect("the test is listening");
        // Longer than the five seconds SQLite waits for a lock unless told otherwise.
        thread::sleep(Duration::from_secs(6));
    });
    let library = tree.open_every(HOUR);
    copying
        .recv_timeout(Duration::from_secs(30))
        .expect("the copy starts");

    library
        .edit(Edit::CreatePlaylist {
            id: 1,
            name: "new".into(),
        })
        .expect("the edit is sent");
    drop(library);

    let session = tree.open_every(HOUR).session().expect("it answers");
    assert_eq!(session.playlists.len(), 1);
}

#[test]
fn an_empty_library_makes_no_copy_and_keeps_those_it_has() {
    let tree = Tree::empty();
    let old: Vec<String> = (1..=8)
        .map(|day| format!("2000010{day}T000000.000Z-v1-daily.db"))
        .collect();
    for name in &old {
        tree.put(name);
    }

    tree.run();

    assert_eq!(tree.files(), old.into_iter().collect());
}

#[test]
fn a_library_with_only_tracks_is_copied() {
    let tree = Tree::empty();
    tree.raw()
        .execute(
            "INSERT INTO track (path, size, mtime_ns) VALUES (x'61', 1, 1)",
            [],
        )
        .expect("the track is inserted");

    tree.run();

    assert_eq!(tree.files(), names(&[&made_now()]));
}

#[test]
fn when_a_copy_fails_the_library_works_the_older_ones_stay_and_a_later_try_succeeds() {
    let tree = Tree::new();
    let old = "20000101T000000.000Z-v1-daily.db";
    tree.put(old);
    let permissions = |mode| {
        fs_err::set_permissions(tree.backups(), Permissions::from_mode(mode))
            .expect("the permissions are set");
    };
    permissions(0o500);

    let library = tree.open_every(Duration::from_millis(1));
    wait_until("a second try", || tree.looks.load(Ordering::SeqCst) > 1);

    assert_eq!(tree.files(), names(&[old]));
    library
        .edit(Edit::CreatePlaylist {
            id: 2,
            name: "new".into(),
        })
        .expect("the library takes edits");
    assert_eq!(library.session().expect("it answers").playlists.len(), 2);

    permissions(0o700);
    wait_until("the copy", || tree.files().contains(&made_now()));
    drop(library);
    assert_eq!(tree.files(), names(&[old, &made_now()]));
}

#[test]
fn an_eighth_daily_copy_removes_the_oldest_and_leaves_the_others() {
    let tree = Tree::new();
    let daily: Vec<String> = (1..=7)
        .map(|day| format!("2000010{day}T000000.000Z-v1-daily.db"))
        .collect();
    let others = [
        "19990101T000000.000Z-v1-migration.db",
        "19990101T000000.000Z-v1-restore.db",
        "notes.txt",
    ];
    for name in daily.iter().map(String::as_str).chain(others) {
        tree.put(name);
    }

    tree.run();

    let mut kept: BTreeSet<String> = daily[1..].iter().cloned().collect();
    kept.extend(names(&others));
    kept.insert(made_now());
    assert_eq!(tree.files(), kept);
}

#[test]
fn closing_the_library_during_a_copy_waits_for_it_and_leaves_no_partial_file() {
    let tree = Tree::new();
    tree.add_tracks();
    let (started, copying) = mpsc::channel();
    on_copy_of(&tree.database(), move || {
        started.send(()).expect("the test is listening");
        // Long enough that a close which did not wait would return first.
        thread::sleep(Duration::from_millis(200));
    });
    let library = tree.open_every(HOUR);
    copying
        .recv_timeout(Duration::from_secs(30))
        .expect("the copy starts");

    drop(library);

    assert_eq!(tree.files(), names(&[&made_now()]));
}
