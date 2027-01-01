use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;

use super::{Step, restore_through};
use crate::backup::{self, CopyReason};
use crate::error::RestoreError;
use crate::schema::{self, MIGRATIONS, STEPS};
use crate::testing::silent;
use crate::{Contents, Library, copies, restore};

struct Tree(tempfile::TempDir);

impl Tree {
    /// A database holding the playlist `mine`.
    fn new() -> Self {
        let tree = Self(tempfile::tempdir().expect("the temporary directory is created"));
        tree.execute("INSERT INTO playlist (id, name, position) VALUES (1, 'mine', 0)");
        tree
    }

    fn database(&self) -> PathBuf {
        self.0.path().join("library.db")
    }

    fn execute(&self, sql: &str) {
        schema::connect(&self.database())
            .expect("the database opens")
            .execute_batch(sql)
            .expect("it runs");
    }

    /// Copies the database, and gives the copy's path.
    fn copy(&self) -> PathBuf {
        let connection = schema::connect(&self.database()).expect("the database opens");
        backup::copy(
            &connection,
            &self.database(),
            CopyReason::Daily,
            SystemTime::now(),
        )
        .expect("it is copied")
    }
}

fn playlists(database: &Path) -> Vec<String> {
    let connection = Connection::open(database).expect("the database opens");
    let mut statement = connection
        .prepare("SELECT name FROM playlist ORDER BY id")
        .expect("prepares");
    statement
        .query_map([], |row| row.get(0))
        .expect("queries")
        .collect::<rusqlite::Result<_>>()
        .expect("the rows are there")
}

#[test]
fn a_restore_brings_back_what_the_copy_holds_and_can_be_undone() {
    let tree = Tree::new();
    let copy = tree.copy();
    tree.execute("DELETE FROM playlist");

    let restored = restore(&tree.database(), &copy).expect("it restores");

    assert_eq!(playlists(&tree.database()), ["mine"]);
    let kept = restored.kept.expect("the replaced database is kept");
    restore(&tree.database(), &kept).expect("it restores");
    assert_eq!(playlists(&tree.database()), [""; 0]);
}

/// Leaves the database as a crash would, with `sql` in its write-ahead log and not in itself.
fn leave_in_the_log(database: &Path, sql: &str) {
    let connection = schema::connect(database).expect("the database opens");
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint = 0;")
        .expect("the log is emptied");
    connection.execute_batch(sql).expect("it runs");
    let beside = |suffix: &str| backup::suffixed(database, suffix);
    let main = fs_err::read(database).expect("the database reads");
    let log = fs_err::read(beside("-wal")).expect("the log reads");
    drop(connection);
    fs_err::write(database, main).expect("the database is written");
    fs_err::write(beside("-wal"), log).expect("the log is written");
}

/// Overwrites the last page of the database with noise.
fn damage(database: &Path) {
    let mut bytes = fs_err::read(database).expect("the database reads");
    let page = bytes.len() - 4096;
    bytes[page..].fill(0xa5);
    fs_err::write(database, bytes).expect("the database is written");
}

fn newer(database: &Path) {
    Connection::open(database)
        .expect("the database opens")
        .pragma_update(
            None,
            "user_version",
            i64::try_from(STEPS.len() + 1).expect("small"),
        )
        .expect("the version is set");
}

#[test]
fn what_is_only_in_the_old_log_is_kept_and_is_not_in_the_restored_database() {
    let tree = Tree::new();
    let copy = tree.copy();
    leave_in_the_log(
        &tree.database(),
        "INSERT INTO playlist (id, name, position) VALUES (2, 'later', 1)",
    );

    let restored = restore(&tree.database(), &copy).expect("it restores");

    assert_eq!(playlists(&tree.database()), ["mine"]);
    let kept = restored.kept.expect("the replaced database is kept");
    assert_eq!(playlists(&kept), ["mine", "later"]);
}

#[test]
fn a_missing_database_is_restored_and_there_is_nothing_to_keep() {
    let tree = Tree::new();
    let copy = tree.copy();
    fs_err::remove_file(tree.database()).expect("removed");
    fs_err::write(backup::suffixed(&tree.database(), "-wal"), "stale").expect("written");

    let restored = restore(&tree.database(), &copy).expect("it restores");

    assert_eq!(restored.kept, None);
    assert_eq!(playlists(&tree.database()), ["mine"]);
}

#[test]
fn a_damaged_database_is_restored_over_and_its_files_are_kept() {
    let tree = Tree::new();
    let copy = tree.copy();
    damage(&tree.database());
    fs_err::write(backup::suffixed(&tree.database(), "-journal"), "half").expect("written");
    let damaged = fs_err::read(tree.database()).expect("reads");

    let restored = restore(&tree.database(), &copy).expect("it restores");

    assert_eq!(playlists(&tree.database()), ["mine"]);
    let kept = restored.kept.expect("the damaged database is kept");
    assert_eq!(fs_err::read(&kept).expect("reads"), damaged);
    let journal = backup::suffixed(&kept, "-journal");
    assert_eq!(fs_err::read(journal).expect("reads"), b"half");
    assert!(!backup::suffixed(&tree.database(), "-journal").exists());
    let listed = copies(&tree.database()).expect("listed");
    assert_eq!(listed[0].path, kept);
    assert_eq!(listed[0].reason, CopyReason::Restore);
}

#[test]
fn a_file_that_is_not_a_database_at_all_is_restored_over_and_kept() {
    let tree = Tree::new();
    let copy = tree.copy();
    fs_err::write(tree.database(), "not a database").expect("written");

    let restored = restore(&tree.database(), &copy).expect("it restores");

    assert_eq!(playlists(&tree.database()), ["mine"]);
    let kept = restored.kept.expect("kept");
    assert_eq!(fs_err::read(kept).expect("reads"), b"not a database");
}

#[test]
fn a_newer_database_is_restored_over_and_kept() {
    let tree = Tree::new();
    let copy = tree.copy();
    newer(&tree.database());

    let restored = restore(&tree.database(), &copy).expect("it restores");

    assert_eq!(playlists(&tree.database()), ["mine"]);
    let kept = restored.kept.expect("kept");
    assert_eq!(playlists(&kept), ["mine"]);
    drop(Library::open(&tree.database(), silent()).expect("the restored one opens"));
}

/// Restores `copy`, expecting a refusal that leaves the database as it was and keeps nothing.
fn refused(tree: &Tree, copy: &Path) -> RestoreError {
    let before = fs_err::read(tree.database()).expect("reads");
    // Not the whole list: ages move on.
    let names = || {
        let listed = copies(&tree.database()).expect("listed");
        listed.into_iter().map(|copy| copy.name).collect::<Vec<_>>()
    };
    let kept_before = names();

    let error = restore(&tree.database(), copy).expect_err("it is refused");

    assert_eq!(fs_err::read(tree.database()).expect("reads"), before);
    assert_eq!(names(), kept_before);
    assert!(!backup::suffixed(&tree.database(), ".restoring").exists());
    error
}

#[test]
fn a_copy_that_is_not_there_is_refused() {
    let tree = Tree::new();

    let error = refused(&tree, Path::new("nowhere.db"));

    // A name that is no copy's is taken as a path.
    assert!(
        matches!(&error, RestoreError::Unreadable { path, .. } if path == Path::new("nowhere.db")),
        "{error:?}"
    );
}

#[test]
fn a_damaged_copy_is_refused() {
    let tree = Tree::new();
    let copy = tree.copy();
    damage(&copy);

    let error = refused(&tree, &copy);

    assert!(
        matches!(error, RestoreError::Unreadable { .. }),
        "{error:?}"
    );
}

#[test]
fn a_copy_that_breaks_a_check_constraint_is_refused() {
    let tree = Tree::new();
    let copy = tree.copy();
    Connection::open(&copy)
        .expect("opens")
        .execute_batch(
            "PRAGMA ignore_check_constraints = ON;
             INSERT INTO player_state (id, position_ns, playback_order, volume, replay_gain)
                 VALUES (2, 0, 'default', 0, 'album');",
        )
        .expect("the row is inserted");

    let error = refused(&tree, &copy);

    let cause = std::error::Error::source(&error).expect("a cause");
    assert!(cause.to_string().contains("CHECK constraint"), "{cause}");
}

#[test]
fn a_newer_copy_is_refused() {
    let tree = Tree::new();
    let copy = tree.copy();
    newer(&copy);

    let error = refused(&tree, &copy);

    assert!(
        matches!(
            error,
            RestoreError::Newer {
                found: 12,
                supported: 11,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_database_that_is_not_aeris_is_refused() {
    let tree = Tree::new();
    for (version, sql) in [
        (0, "CREATE TABLE other (a)"),
        (1, "CREATE TABLE track (id)"),
        (0, ""),
    ] {
        let theirs = tree.0.path().join("theirs.db");
        let _ = fs_err::remove_file(&theirs);
        let connection = Connection::open(&theirs).expect("opens");
        connection.execute_batch(sql).expect("runs");
        connection
            .pragma_update(None, "user_version", version)
            .expect("set");
        drop(connection);

        let error = refused(&tree, &theirs);

        assert!(matches!(error, RestoreError::Foreign { .. }), "{error:?}");
    }
}

#[test]
fn a_copy_with_an_older_schema_is_restored_and_then_opens() {
    let tree = Tree::new();
    let old = tree.0.path().join("old.db");
    let mut connection = Connection::open(&old).expect("opens");
    MIGRATIONS
        .to_version(&mut connection, 1)
        .expect("the first migration applies");
    connection
        .execute(
            "INSERT INTO playlist (id, name, position) VALUES (1, 'old', 0)",
            [],
        )
        .expect("inserted");
    drop(connection);

    restore(&tree.database(), &old).expect("it restores");
    drop(Library::open(&tree.database(), silent()).expect("it opens"));

    assert_eq!(playlists(&tree.database()), ["old"]);
}

#[test]
fn a_copy_is_restored_by_its_name() {
    let tree = Tree::new();
    let copy = tree.copy();
    tree.execute("DELETE FROM playlist");
    let name = Path::new(copy.file_name().expect("a name"));

    let restored = restore(&tree.database(), name).expect("it restores");

    assert_eq!(restored.copy, copy);
    assert_eq!(playlists(&tree.database()), ["mine"]);
}

#[test]
fn a_database_that_is_a_link_stays_one() {
    let tree = Tree::new();
    let copy = tree.copy();
    let elsewhere = tree.0.path().join("elsewhere.db");
    fs_err::rename(tree.database(), &elsewhere).expect("moved");
    fs_err::os::unix::fs::symlink(&elsewhere, tree.database()).expect("linked");
    tree.execute("DELETE FROM playlist");

    restore(&tree.database(), &copy).expect("it restores");

    assert!(tree.database().is_symlink());
    assert_eq!(playlists(&elsewhere), ["mine"]);
}

#[test]
fn a_link_to_a_database_that_is_gone_stays_a_link() {
    let tree = Tree::new();
    let copy = tree.copy();
    fs_err::remove_file(tree.database()).expect("removed");
    fs_err::os::unix::fs::symlink("elsewhere.db", tree.database()).expect("linked");

    restore(&tree.database(), &copy).expect("it restores");

    assert!(tree.database().is_symlink());
    assert_eq!(playlists(&tree.0.path().join("elsewhere.db")), ["mine"]);
}

#[test]
fn restoring_the_oldest_of_three_copies_leaves_it_listed() {
    let tree = Tree::new();
    let made: Vec<PathBuf> = (0..3)
        .map(|_| {
            let connection = schema::connect(&tree.database()).expect("opens");
            std::thread::sleep(Duration::from_millis(2));
            backup::copy(
                &connection,
                &tree.database(),
                CopyReason::Migration,
                SystemTime::now(),
            )
            .expect("copied")
        })
        .collect();

    let restored = restore(&tree.database(), &made[0]).expect("it restores");

    let listed: Vec<PathBuf> = copies(&tree.database())
        .expect("listed")
        .into_iter()
        .map(|copy| copy.path)
        .collect();
    assert_eq!(
        listed,
        [
            restored.kept.expect("kept"),
            made[2].clone(),
            made[0].clone()
        ]
    );
}

#[test]
fn a_restore_stopped_after_any_step_leaves_the_old_database_or_the_restored_one() {
    for (stop, wanted) in [
        (Step::Staged, &["mine", "later"][..]),
        (Step::Kept, &["mine", "later"]),
        (Step::Folded, &["mine", "later"]),
        (Step::LogsRemoved, &["mine", "later"]),
        (Step::Installed, &["mine"]),
    ] {
        let tree = Tree::new();
        let copy = tree.copy();
        leave_in_the_log(
            &tree.database(),
            "INSERT INTO playlist (id, name, position) VALUES (2, 'later', 1)",
        );
        let mut reached_it = false;

        let error = restore_through(&tree.database(), &copy, |step| {
            if step == stop {
                reached_it = true;
                return Err(io::Error::other("stopped here"));
            }
            Ok(())
        })
        .expect_err("it was stopped");

        assert!(reached_it, "{stop:?}");
        let said_installed = matches!(error, RestoreError::Unflushed { .. });
        assert_eq!(said_installed, stop == Step::Installed, "{error:?}");
        assert_eq!(playlists(&tree.database()), wanted, "{stop:?}");
        drop(Library::open(&tree.database(), silent()).expect("it opens"));
    }
}

#[test]
fn a_database_that_cannot_be_kept_is_not_replaced() {
    let tree = Tree::new();
    let copy = tree.copy();
    let outside = tree.0.path().join("outside.db");
    fs_err::rename(copy, &outside).expect("moved");
    fs_err::remove_dir_all(backup::directory_for(&tree.database())).expect("removed");
    fs_err::write(backup::directory_for(&tree.database()), "in the way").expect("written");
    let before = fs_err::read(tree.database()).expect("reads");

    let error = restore(&tree.database(), &outside).expect_err("there is nowhere to keep it");

    assert!(matches!(error, RestoreError::Keep { .. }), "{error:?}");
    assert_eq!(fs_err::read(tree.database()).expect("reads"), before);
}

#[test]
fn a_copy_that_cannot_be_put_in_place_leaves_no_half_made_one() {
    let tree = Tree::new();
    let copy = tree.copy();
    fs_err::remove_file(tree.database()).expect("removed");
    fs_err::create_dir_all(tree.database().join("in the way")).expect("made");

    let error = restore(&tree.database(), &copy).expect_err("a directory is in the way");

    assert!(
        matches!(
            error,
            RestoreError::Keep { .. } | RestoreError::Replace { .. }
        ),
        "{error:?}"
    );
    assert!(!backup::suffixed(&tree.database(), ".restoring").exists());
}

#[test]
fn a_database_whose_log_cannot_be_folded_into_it_is_not_replaced() {
    let tree = Tree::new();
    let copy = tree.copy();
    tree.execute("DELETE FROM playlist");
    // Another program reading it, which aeri's lock does not keep out.
    let reader = schema::connect(&tree.database()).expect("opens");
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM playlist;")
        .expect("it reads");

    let error = restore(&tree.database(), &copy).expect_err("the database is being read");

    assert!(matches!(error, RestoreError::Replace { .. }), "{error:?}");
    drop(reader);
    assert_eq!(playlists(&tree.database()), [""; 0]);
}

#[test]
fn a_log_that_cannot_be_removed_stops_the_restore() {
    let tree = Tree::new();
    let copy = tree.copy();
    fs_err::remove_file(tree.database()).expect("removed");
    let log = backup::suffixed(&tree.database(), "-wal");
    let _ = fs_err::remove_file(&log);
    fs_err::create_dir_all(log.join("in the way")).expect("made");

    let error = restore(&tree.database(), &copy).expect_err("the log stays");

    assert!(matches!(error, RestoreError::Replace { .. }), "{error:?}");
    assert!(!tree.database().exists());
}

#[test]
fn the_copies_are_listed_newest_first_with_what_they_hold() {
    let tree = Tree::new();
    assert_eq!(copies(&tree.database()).expect("listed"), []);
    tree.copy();
    let directory = backup::directory_for(&tree.database());
    for name in [
        "20000101T000000.000Z-v5-migration.db",
        "20000231T990000.000Z-v5-daily.db",
        "notes.txt",
    ] {
        fs_err::write(directory.join(name), "not a database").expect("written");
    }

    let listed = copies(&tree.database()).expect("listed");

    let [newest, impossible, oldest] = listed.as_slice() else {
        panic!("three copies, not {listed:?}");
    };
    assert_eq!(newest.reason, CopyReason::Daily);
    assert!(newest.age.expect("an age") < Duration::from_secs(60));
    assert_eq!(
        newest.contents,
        Some(Contents {
            tracks: 0,
            playlists: 1
        })
    );
    assert_eq!(impossible.age, None);
    assert_eq!(oldest.reason, CopyReason::Migration);
    assert!(oldest.age.expect("an age") > Duration::from_hours(365 * 24));
    assert_eq!(oldest.contents, None);
}

#[test]
fn a_directory_of_copies_that_cannot_be_read_is_an_error() {
    let tree = Tree::new();
    fs_err::write(backup::directory_for(&tree.database()), "in the way").expect("written");

    let error = copies(&tree.database()).expect_err("it is a file");

    assert!(matches!(error, RestoreError::List { .. }), "{error:?}");
}
