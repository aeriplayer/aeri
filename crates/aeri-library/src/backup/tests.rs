use std::error::Error as _;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use rusqlite::Connection;

use super::{CopyReason, parent_of, reason_of};

use crate::schema::{MIGRATIONS, STEPS};
use crate::testing::silent;
use crate::{Library, LibraryError};

/// A temporary directory holding `library.db`, removed when it goes out of scope.
struct Tree(tempfile::TempDir);

impl Tree {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("the temporary directory is created"))
    }

    fn database(&self) -> PathBuf {
        self.0.path().join("library.db")
    }

    fn backups(&self) -> PathBuf {
        self.0.path().join("library.db.backups")
    }

    fn open(&self) -> Library {
        Library::open(&self.database(), silent()).expect("it opens")
    }

    /// The names in the backup directory, sorted; none when there is no directory. The daily
    /// copy an open library makes of the current schema is left out: `daily` tests it.
    fn files(&self) -> Vec<String> {
        let daily = format!("-v{}-daily.db", current());
        let Ok(entries) = fs_err::read_dir(self.backups()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| {
                let name = entry.expect("the entry reads").file_name();
                name.into_string().expect("the name is UTF-8")
            })
            .filter(|name| !name.ends_with(&daily))
            .collect();
        names.sort();
        names
    }
}

/// A database one migration behind, with a playlist that is only in the write-ahead log for as
/// long as the returned connection is open.
fn old_database(path: &Path) -> Connection {
    let mut connection = Connection::open(path).expect("the database opens");
    connection
        .pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))
        .expect("the journal mode is set");
    MIGRATIONS
        .to_version(&mut connection, STEPS.len() - 1)
        .expect("the older migrations apply");
    connection
        .execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE);
             PRAGMA wal_autocheckpoint = 0;
             INSERT INTO playlist (id, name, position) VALUES (1, 'mine', 0);",
        )
        .expect("the playlist is inserted");
    connection
}

/// The schema version this aeri migrates to.
fn current() -> u32 {
    u32::try_from(STEPS.len()).expect("a handful of migrations")
}

fn user_version(path: &Path) -> u32 {
    Connection::open(path)
        .expect("the database opens")
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("the version is readable")
}

fn playlists(path: &Path) -> Vec<String> {
    let connection = Connection::open(path).expect("the database opens");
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
fn an_older_database_is_copied_before_it_is_migrated() {
    let tree = Tree::new();
    let _writer = old_database(&tree.database());

    drop(tree.open());

    assert_eq!(user_version(&tree.database()), current());
    let files = tree.files();
    let [name] = files.as_slice() else {
        panic!("one copy, not {files:?}");
    };
    assert!(
        name.ends_with(&format!("Z-v{}-migration.db", current() - 1)),
        "{name}"
    );
    let copy = tree.backups().join(name);
    assert_eq!(user_version(&copy), current() - 1);
    assert_eq!(playlists(&copy), ["mine"]);
}

#[test]
fn a_new_database_and_a_current_one_are_not_copied() {
    let tree = Tree::new();

    drop(tree.open());
    drop(tree.open());

    assert!(!tree.backups().exists());
}

#[test]
fn a_database_is_not_migrated_when_it_cannot_be_copied() {
    let tree = Tree::new();
    drop(old_database(&tree.database()));
    fs_err::write(tree.backups(), "in the way").expect("the file is written");

    let error = Library::open(&tree.database(), silent()).expect_err("there is nowhere to copy to");

    let LibraryError::Backup { path, .. } = &error else {
        panic!("a backup error, not {error:?}");
    };
    assert_eq!(path.parent(), Some(tree.backups().as_path()));
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(message.contains("writable"), "{message}");
    assert!(
        error
            .source()
            .is_some_and(|cause| !cause.to_string().is_empty())
    );
    assert_eq!(user_version(&tree.database()), current() - 1);
    assert_eq!(playlists(&tree.database()), ["mine"]);
}

#[test]
fn a_copy_whose_name_cannot_be_made_durable_is_not_kept() {
    let tree = Tree::new();
    drop(old_database(&tree.database()));
    fs_err::create_dir(tree.backups()).expect("the directory is made");
    // Written to and searched but not listed: the directory cannot be opened to flush it.
    let permissions = |mode| {
        fs_err::set_permissions(tree.0.path(), Permissions::from_mode(mode))
            .expect("the permissions are set");
    };
    permissions(0o300);

    let opened = Library::open(&tree.database(), silent());

    permissions(0o700);
    let error = opened.expect_err("the copy may not survive a power cut");
    assert!(matches!(&error, LibraryError::Backup { .. }), "{error:?}");
    assert_eq!(tree.files(), [""; 0]);
    assert_eq!(user_version(&tree.database()), current() - 1);
}

/// Overwrites the first page of the track table with noise: a table that can no longer be read,
/// behind a header and a schema that still can.
fn damage(path: &Path) {
    let page: u32 = Connection::open(path)
        .expect("the database opens")
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'track'",
            [],
            |row| row.get(0),
        )
        .expect("the table has a page");
    let start = (usize::try_from(page).expect("it fits") - 1) * 4096;
    let mut bytes = fs_err::read(path).expect("the database reads");
    bytes[start..start + 4096].fill(0xa5);
    fs_err::write(path, bytes).expect("the database is written");
}

#[test]
fn a_damaged_database_is_refused_and_leaves_no_copy() {
    let tree = Tree::new();
    drop(old_database(&tree.database()));
    damage(&tree.database());

    let error = Library::open(&tree.database(), silent()).expect_err("the database is damaged");

    assert!(matches!(&error, LibraryError::Backup { .. }), "{error:?}");
    assert_eq!(tree.files(), [""; 0]);
}

#[test]
fn a_copy_that_fails_sqlites_check_is_not_kept() {
    let tree = Tree::new();
    let writer = old_database(&tree.database());
    // A row the schema forbids, which SQLite copies as it is: only checking the copy finds it.
    writer
        .execute_batch(
            "PRAGMA ignore_check_constraints = ON;
             INSERT INTO player_state (id, position_ns, playback_order, volume, replay_gain)\
                 VALUES (2, 0, 'default', 0, 'album');",
        )
        .expect("the row is inserted");
    drop(writer);

    let error = Library::open(&tree.database(), silent()).expect_err("the copy is not whole");

    let cause = error.source().expect("a cause").to_string();
    assert!(cause.contains("CHECK constraint failed"), "{cause}");
    assert_eq!(tree.files(), [""; 0]);
    assert_eq!(user_version(&tree.database()), current() - 1);
}

/// Puts an older database in place of the one there, and opens it: one more copy.
fn migrate_again(tree: &Tree) -> Vec<String> {
    let _ = fs_err::remove_file(tree.database());
    drop(old_database(&tree.database()));
    drop(tree.open());
    tree.files()
}

#[test]
fn a_fourth_copy_removes_the_oldest_and_leaves_what_aeri_did_not_name() {
    let tree = Tree::new();
    let first = migrate_again(&tree);
    let theirs = [
        "20000101T000000.000Z-v1-migration.db.bak",
        "20000101T000000.000Z-v+1-migration.db",
        "20000101T000000.000Z-v1-mine.db",
        "notes.txt",
    ];
    for name in theirs {
        fs_err::write(tree.backups().join(name), "theirs").expect("the file is written");
    }

    migrate_again(&tree);
    let third = migrate_again(&tree);
    let fourth = migrate_again(&tree);

    let oldest = &first[0];
    assert!(third.contains(oldest));
    assert!(!fourth.contains(oldest), "{fourth:?}");
    assert_eq!(fourth.len(), 3 + theirs.len(), "{fourth:?}");
    for name in theirs {
        assert!(fourth.iter().any(|file| file == name), "{name}: {fourth:?}");
    }
}

#[test]
fn copies_made_before_a_restore_count_with_those_made_before_a_migration() {
    let tree = Tree::new();
    fs_err::create_dir(tree.backups()).expect("the directory is made");
    let before_restore = "20000101T000000.000Z-v1-restore.db";
    let daily = "20000101T000000.000Z-v1-daily.db";
    for name in [before_restore, daily] {
        fs_err::write(tree.backups().join(name), "old").expect("the file is written");
    }

    migrate_again(&tree);
    migrate_again(&tree);
    let files = migrate_again(&tree);

    assert!(
        !files.iter().any(|file| file == before_restore),
        "{files:?}"
    );
    assert!(files.iter().any(|file| file == daily), "{files:?}");
    assert_eq!(files.len(), 4, "{files:?}");
}

#[test]
fn the_copy_just_made_is_kept_when_the_others_are_dated_after_it() {
    let tree = Tree::new();
    fs_err::create_dir(tree.backups()).expect("the directory is made");
    for year in [9001, 9002, 9003] {
        let name = format!("{year}0101T000000.000Z-v1-migration.db");
        fs_err::write(tree.backups().join(name), "from a wrong clock").expect("written");
    }

    let files = migrate_again(&tree);

    assert_eq!(files.len(), 3, "{files:?}");
    assert!(
        files[0].ends_with(&format!("-v{}-migration.db", current() - 1)),
        "{files:?}"
    );
}

#[test]
fn what_an_interrupted_copy_left_is_removed_before_the_next() {
    let tree = Tree::new();
    fs_err::create_dir(tree.backups()).expect("the directory is made");
    for name in [".aeri-partial-Ab3dE9", ".aeri-partial-Ab3dE9-journal"] {
        fs_err::write(tree.backups().join(name), "half a copy").expect("written");
    }

    let files = migrate_again(&tree);

    let [copy] = files.as_slice() else {
        panic!("only the copy, not {files:?}");
    };
    assert!(copy.ends_with("-migration.db"), "{copy}");
}

#[test]
fn only_a_name_of_the_shape_aeri_gives_is_taken_for_a_copy() {
    assert_eq!(
        reason_of("20261225T140307.123Z-v4-migration.db"),
        Some(CopyReason::Migration)
    );
    for name in [
        "20261225T140307Z-v4-migration.db",
        "20261225T140307.123Z-migration.db",
        "20261225X140307.123Z-v4-migration.db",
        "2026122aT140307.123Z-v4-migration.db",
        "20261225T140307.123Z-v-migration.db",
        "20261225T140307.123Z-v4x-migration.db",
        "20261225T140307.123Z-v4-weekly.db",
        "20261225T140307.123Z-v4-migration",
        ".aeri-partial-Ab3dE9",
    ] {
        assert_eq!(reason_of(name), None, "{name}");
    }
}

#[test]
fn a_database_named_without_a_directory_is_copied_into_the_current_one() {
    assert_eq!(parent_of(Path::new("library.db.backups")), Path::new("."));
    assert_eq!(
        parent_of(Path::new("data/library.db.backups")),
        Path::new("data")
    );
}

proptest! {
    #[test]
    fn every_name_given_to_a_copy_is_recognized(
        time in "[0-9]{8}T[0-9]{6}\\.[0-9]{3}Z",
        version in any::<u32>(),
        reason in prop::sample::select(CopyReason::ALL.to_vec()),
    ) {
        let name = format!("{time}-v{version}-{}.db", reason.name());
        prop_assert_eq!(reason_of(&name), Some(reason));
    }
}

/// A path need not be UTF-8 on Linux; macOS refuses such a name.
#[cfg(target_os = "linux")]
#[test]
fn a_database_at_a_path_that_is_not_utf8_is_copied() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let tree = Tree::new();
    let directory = tree.0.path().join(OsStr::from_bytes(b"\xff"));
    fs_err::create_dir(&directory).expect("the directory is made");
    let database = directory.join("library.db");
    drop(old_database(&database));

    drop(Library::open(&database, silent()).expect("it opens"));

    let mut reasons: Vec<Option<CopyReason>> =
        fs_err::read_dir(directory.join("library.db.backups"))
            .expect("there are copies")
            .map(|entry| entry.expect("the entry reads").file_name())
            .map(|name| reason_of(name.to_str().expect("the name is UTF-8")))
            .collect();
    reasons.sort_by_key(|reason| reason.map(CopyReason::name));
    assert_eq!(
        reasons,
        [Some(CopyReason::Daily), Some(CopyReason::Migration)]
    );
}
