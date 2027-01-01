use std::fs::Permissions;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::time::Duration;

use proptest::prelude::*;
use tempfile::TempDir;

use super::*;
use crate::testing::{another_disk, on_placed, on_read_under};

const MOVE: Transfer = Transfer::Move { freed: false };

fn directory() -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("a directory");
    let path = fs_err::canonicalize(directory.path()).expect("it exists");
    (directory, path)
}

fn file(path: &Path) -> FileStamp {
    fs_err::write(path, path.as_os_str().as_encoded_bytes()).expect("written");
    stamp(path)
}

fn stamp(path: &Path) -> FileStamp {
    FileStamp::of(&fs_err::symlink_metadata(path).expect("it is there")).expect("it has a time")
}

fn names(folder: &Path) -> Vec<OsString> {
    fs_err::read_dir(folder)
        .expect("it lists")
        .map(|entry| entry.expect("it lists").file_name())
        .collect()
}

#[test]
fn a_folder_that_is_there_by_the_time_it_is_made_is_not_one_made() {
    let (_directory, root) = directory();
    let mut made = Vec::new();

    // `new/..` is not there until `new` is, and is a folder when its turn comes.
    make_folders(&root.join("new/.."), &mut made).expect("made");

    assert_eq!(made, [root.join("new")]);
}

#[test]
fn a_file_where_a_folder_is_to_be_made_is_refused() {
    let (_directory, root) = directory();
    let taken = root.join("taken");
    file(&taken);
    let mut made = Vec::new();

    make_folders(&taken, &mut made).expect_err("it is no folder");

    assert_eq!(made, [] as [PathBuf; 0]);
}

#[test]
fn a_chain_is_ordered_from_its_free_end() {
    let (order, cyclic) = order(&[Some(1), Some(2), None, None]);

    assert_eq!(order, [2, 1, 0, 3]);
    assert_eq!(cyclic, [] as [usize; 0]);
}

#[test]
fn only_those_in_the_circle_are_cyclic_and_not_those_waiting_for_it() {
    let (order, cyclic) = order(&[Some(1), Some(2), Some(1)]);

    assert_eq!(order, [2, 1, 0]);
    assert_eq!(cyclic, [1, 2]);
}

/// Who holds whose destination: no two share a holder, since no two share a destination.
fn holders() -> impl Strategy<Value = Vec<Option<usize>>> {
    (0..8_usize).prop_flat_map(|length| {
        let shuffled = Just((0..length).collect::<Vec<_>>()).prop_shuffle();
        let held = prop::collection::vec(any::<bool>(), length);
        (shuffled, held).prop_map(|(holders, held)| {
            holders
                .into_iter()
                .zip(held)
                .enumerate()
                .map(|(index, (holder, held))| (held && holder != index).then_some(holder))
                .collect()
        })
    })
}

proptest! {
    #[test]
    fn every_move_comes_after_its_holder_unless_they_wait_in_a_circle(holders in holders()) {
        let (order, cyclic) = order(&holders);

        let mut seen = order.clone();
        seen.sort_unstable();
        prop_assert_eq!(seen, (0..holders.len()).collect::<Vec<_>>());
        let place = |index| order.iter().position(|&other| other == index);
        for (index, holder) in holders.iter().enumerate() {
            let mut next = *holder;
            let circles = (0..holders.len()).any(|_| {
                let back = next == Some(index);
                next = next.and_then(|at| holders[at]);
                back
            });
            prop_assert_eq!(cyclic.contains(&index), circles);
            if let Some(holder) = *holder && !circles {
                prop_assert!(place(holder) < place(index));
            }
        }
    }
}

#[test]
fn a_move_needs_a_full_path_to_a_file() {
    let (_directory, root) = directory();
    let path = root.join("a");
    let planned = file(&path);

    for to in [
        Path::new("b"),
        Path::new("/"),
        &root.join(".."),
        &root.join("new/../b"),
    ] {
        let result = prepare(&path, planned, to, MOVE);

        assert!(
            matches!(result, Err(ApplyError::NotAPlace { .. })),
            "{to:?}: {result:?}"
        );
    }
}

#[test]
fn a_link_is_not_moved_and_its_target_is_named() {
    let (_directory, root) = directory();
    let (target, link) = (root.join("a"), root.join("link"));
    file(&target);
    symlink(&target, &link).expect("linked");

    let result = prepare(&link, stamp(&link), &root.join("b"), MOVE);

    assert!(
        matches!(&result, Err(ApplyError::Symlink { target: named, .. }) if *named == target),
        "{result:?}"
    );
}

#[test]
fn a_file_changed_since_it_was_planned_is_refused() {
    let (_directory, root) = directory();
    let path = root.join("a");
    let planned = file(&path);
    fs_err::write(&path, "another program wrote this").expect("written");

    let result = prepare(&path, planned, &root.join("b"), MOVE);

    assert!(
        matches!(result, Err(ApplyError::Write(WriteError::Changed { .. }))),
        "{result:?}"
    );
}

#[test]
fn a_destination_below_a_file_is_refused_naming_the_file() {
    let (_directory, root) = directory();
    let (path, other) = (root.join("a"), root.join("b"));
    let planned = file(&path);
    file(&other);

    let result = prepare(&path, planned, &other.join("folder/a"), MOVE);

    assert!(
        matches!(&result, Err(ApplyError::NotAFolder { path }) if *path == other),
        "{result:?}"
    );
}

#[test]
fn the_same_place_by_another_name_of_its_folder_is_refused() {
    let (_directory, root) = directory();
    fs_err::create_dir(root.join("folder")).expect("made");
    symlink(root.join("folder"), root.join("link")).expect("linked");
    let path = root.join("folder/a");
    let planned = file(&path);

    let result = prepare(&path, planned, &root.join("link/a"), MOVE);

    assert!(
        matches!(result, Err(ApplyError::SamePlace { .. })),
        "{result:?}"
    );
}

#[test]
fn another_hard_link_to_the_file_is_in_the_way() {
    let (_directory, root) = directory();
    let (path, link) = (root.join("a"), root.join("b"));
    let planned = file(&path);
    fs_err::hard_link(&path, &link).expect("linked");

    let prepared = prepare(&path, planned, &link, MOVE);
    let performed = perform(&path, &link);
    let looked = look_then_rename(&path, &link);

    assert!(
        matches!(prepared, Err(ApplyError::Exists { .. })),
        "{prepared:?}"
    );
    assert!(
        matches!(performed, Err(ApplyError::Exists { .. })),
        "{performed:?}"
    );
    assert_eq!(
        looked.map_err(|error| error.kind()),
        Err(ErrorKind::AlreadyExists)
    );
    assert!(path.exists() && link.exists());
}

/// As a file is that was linked into the library from elsewhere.
#[test]
fn a_change_of_case_alone_works_for_a_file_linked_from_another_folder() {
    let (_directory, root) = directory();
    fs_err::create_dir(root.join("elsewhere")).expect("made");
    fs_err::create_dir(root.join("music")).expect("made");
    let path = root.join("music/a");
    let planned = file(&path);
    fs_err::hard_link(&path, root.join("elsewhere/a")).expect("linked");
    let upper = root.join("music/A");
    // A disk that tells the two names apart has nothing at the destination.

    let prepared = prepare(&path, planned, &upper, MOVE);
    let performed = perform(&path, &upper);

    assert!(prepared.is_ok(), "{prepared:?}");
    assert!(performed.is_ok(), "{performed:?}");
    assert_eq!(names(&root.join("music")), ["A"]);
    assert_eq!(names(&root.join("elsewhere")), ["a"]);
}

/// What a disk that cannot be asked not to replace gets instead.
#[test]
fn looking_first_renames_into_a_free_place_and_never_replaces() {
    let (_directory, root) = directory();
    let (from, taken, free) = (root.join("a"), root.join("b"), root.join("c"));
    file(&from);
    file(&taken);
    let contents = fs_err::read(&taken).expect("it reads");

    let refused = look_then_rename(&from, &taken);
    let moved = look_then_rename(&from, &free);

    assert_eq!(
        refused.map_err(|error| error.kind()),
        Err(ErrorKind::AlreadyExists)
    );
    assert!(moved.is_ok(), "{moved:?}");
    assert_eq!(fs_err::read(&taken).expect("it reads"), contents);
    assert!(!from.exists() && free.exists());
}

#[test]
fn a_move_lands_at_the_path_of_the_folder_a_link_leads_to() {
    let (_directory, root) = directory();
    fs_err::create_dir(root.join("folder")).expect("made");
    symlink(root.join("folder"), root.join("link")).expect("linked");
    let path = root.join("a");
    file(&path);

    let now = perform(&path, &root.join("link/deeper/b"));

    assert_eq!(now.expect("moved").path, root.join("folder/deeper/b"));
}

#[test]
fn a_rename_that_fails_removes_the_folders_made_for_it_and_no_others() {
    let (_directory, root) = directory();
    fs_err::create_dir(root.join("kept")).expect("made");

    let performed = perform(&root.join("gone"), &root.join("kept/new/deeper/b"));

    assert!(
        matches!(performed, Err(ApplyError::Move { .. })),
        "{performed:?}"
    );
    assert_eq!(names(&root), ["kept"]);
    assert_eq!(names(&root.join("kept")), [] as [OsString; 0]);
}

#[test]
fn a_folder_that_cannot_be_made_takes_those_made_above_it_along() {
    let (_directory, root) = directory();
    let path = root.join("a");
    file(&path);
    // Longer than any file system takes.
    let to = root.join("new").join("x".repeat(300)).join("a");

    let performed = perform(&path, &to);

    assert!(performed.is_err(), "{performed:?}");
    assert_eq!(names(&root), ["a"]);
}

/// Two folders, `music` holding `a` and `elsewhere` holding another link to it.
fn linked_elsewhere(root: &Path) -> (PathBuf, PathBuf) {
    let (music, elsewhere) = (root.join("music"), root.join("elsewhere"));
    fs_err::create_dir(&music).expect("made");
    fs_err::create_dir(&elsewhere).expect("made");
    file(&music.join("a"));
    fs_err::hard_link(music.join("a"), elsewhere.join("a")).expect("linked");
    (music.join("a"), elsewhere.join("a"))
}

fn is_own(from: &Path, to: &Path) -> bool {
    let metadata = |path| fs_err::symlink_metadata(path).expect("it is there");
    is_own_entry(from, &metadata(from), to, &metadata(to))
}

/// A disk that ignores case finds the file's own entry under another spelling, which this asks
/// of one that need not.
#[test]
fn a_linked_file_found_in_its_own_folder_is_its_own_entry_and_elsewhere_is_not() {
    let (_directory, root) = directory();
    let (path, other) = linked_elsewhere(&root);
    symlink(root.join("music"), root.join("link")).expect("linked");

    assert!(is_own(&path, &path));
    assert!(is_own(&path, &root.join("link/a")));
    assert!(!is_own(&path, &other));
    assert!(look_then_rename(&path, &path).is_ok());

    fs_err::hard_link(&path, root.join("music/b")).expect("linked");
    assert!(!is_own(&path, &root.join("music/b")));
    assert!(!is_own(&path, &path));
}

#[test]
fn a_file_with_one_link_is_its_own_entry_without_listing_its_folder() {
    let (_directory, root) = directory();
    let path = root.join("a");
    file(&path);
    fs_err::set_permissions(&root, Permissions::from_mode(0o333)).expect("set");

    let own = is_own(&path, &path);
    fs_err::set_permissions(&root, Permissions::from_mode(0o755)).expect("set");

    assert!(own);
}

#[test]
fn a_destination_that_cannot_be_looked_at_is_an_error_and_not_free() {
    let (_directory, root) = directory();
    let path = root.join("a");
    let planned = file(&path);
    let locked = root.join("locked");
    fs_err::create_dir(&locked).expect("made");
    fs_err::set_permissions(&locked, Permissions::from_mode(0o000)).expect("set");
    // Longer than any file system takes.
    let long = root.join("x".repeat(300));

    let below = prepare(&path, planned, &locked.join("folder/a"), MOVE);
    let at = prepare(&path, planned, &long, MOVE);
    fs_err::set_permissions(&locked, Permissions::from_mode(0o755)).expect("set");

    for result in [below, at] {
        assert!(
            matches!(result, Err(ApplyError::Write(WriteError::Io { .. }))),
            "{result:?}"
        );
    }
}

#[test]
fn a_read_only_folder_is_neither_moved_from_nor_into() {
    let (_directory, root) = directory();
    let locked = root.join("locked");
    fs_err::create_dir(&locked).expect("made");
    let (inside, outside) = (locked.join("a"), root.join("a"));
    let (planned_inside, planned_outside) = (file(&inside), file(&outside));
    fs_err::set_permissions(&locked, Permissions::from_mode(0o555)).expect("set");

    let from = prepare(&inside, planned_inside, &root.join("b"), MOVE);
    let into = prepare(&outside, planned_outside, &locked.join("new/b"), MOVE);
    fs_err::set_permissions(&locked, Permissions::from_mode(0o755)).expect("set");

    for result in [from, into] {
        assert!(
            matches!(&result, Err(ApplyError::ReadOnlyFolder { path }) if *path == locked),
            "{result:?}"
        );
    }
}

/// A folder of `root` that is another disk, and a file beside it.
fn across(root: &Path) -> (PathBuf, PathBuf) {
    let away = root.join("away");
    fs_err::create_dir(&away).expect("made");
    another_disk(&away, Duration::ZERO);
    let path = root.join("a");
    file(&path);
    (path, away)
}

#[test]
fn a_move_to_another_disk_never_replaces_a_file() {
    let (_directory, root) = directory();
    let (path, away) = across(&root);
    let taken = away.join("a");
    file(&taken);
    let before = fs_err::read(&taken).expect("it reads");

    let performed = perform(&path, &taken);

    assert!(
        matches!(performed, Err(ApplyError::Exists { .. })),
        "{performed:?}"
    );
    assert_eq!(fs_err::read(&taken).expect("it reads"), before);
    assert!(path.exists());
    assert_eq!(names(&away), ["a"]);
}

#[test]
fn a_file_that_cannot_be_read_stays_and_leaves_nothing_at_its_destination() {
    let (_directory, root) = directory();
    let (path, away) = across(&root);
    fs_err::set_permissions(&path, Permissions::from_mode(0o200)).expect("made unreadable");

    let performed = perform(&path, &away.join("new/a"));

    assert!(
        matches!(performed, Err(ApplyError::Move { .. })),
        "{performed:?}"
    );
    assert!(path.exists());
    assert_eq!(names(&away), [] as [OsString; 0]);
}

#[test]
fn a_file_that_cannot_be_removed_stays_and_its_copy_goes() {
    let (_directory, root) = directory();
    let away = root.join("away");
    let kept = root.join("kept");
    fs_err::create_dir(&away).expect("made");
    fs_err::create_dir(&kept).expect("made");
    another_disk(&away, Duration::ZERO);
    let path = kept.join("a");
    file(&path);
    fs_err::set_permissions(&kept, Permissions::from_mode(0o500)).expect("made read-only");

    let performed = perform(&path, &away.join("new/a"));

    fs_err::set_permissions(&kept, Permissions::from_mode(0o700)).expect("made writable");
    assert!(
        matches!(performed, Err(ApplyError::Move { .. })),
        "{performed:?}"
    );
    assert!(path.exists());
    assert_eq!(names(&away), [] as [OsString; 0]);
}

/// What another program does while a file is moved: it writes to it.
fn write_more(path: &Path) {
    fs_err::write(path, "another program wrote this").expect("written");
}

#[test]
fn a_file_written_while_it_is_copied_stays_and_has_no_copy() {
    let (_directory, root) = directory();
    let (path, away) = across(&root);
    on_read_under(&path, {
        let path = path.clone();
        move || write_more(&path)
    });

    let performed = perform(&path, &away.join("a"));

    assert!(
        matches!(
            performed,
            Err(ApplyError::Write(WriteError::Changed { .. }))
        ),
        "{performed:?}"
    );
    assert!(path.exists());
    assert_eq!(names(&away), [] as [OsString; 0]);
}

#[test]
fn a_file_written_once_it_is_copied_stays_and_its_copy_goes() {
    let (_directory, root) = directory();
    let (path, away) = across(&root);
    on_placed(&away, {
        let path = path.clone();
        move || write_more(&path)
    });

    let performed = perform(&path, &away.join("a"));

    assert!(
        matches!(
            performed,
            Err(ApplyError::Write(WriteError::Changed { .. }))
        ),
        "{performed:?}"
    );
    assert!(path.exists());
    assert_eq!(names(&away), [] as [OsString; 0]);
}

#[test]
fn a_file_removed_once_it_is_copied_has_moved() {
    let (_directory, root) = directory();
    let (path, away) = across(&root);
    on_placed(&away, {
        let path = path.clone();
        move || fs_err::remove_file(&path).expect("removed")
    });

    let performed = perform(&path, &away.join("a"));

    assert!(performed.is_ok(), "{performed:?}");
    assert_eq!(names(&away), ["a"]);
}

#[test]
fn a_move_that_fails_on_one_disk_is_not_tried_as_a_copy() {
    let (_directory, root) = directory();
    let kept = root.join("kept");
    fs_err::create_dir(&kept).expect("made");
    let path = kept.join("a");
    file(&path);
    fs_err::set_permissions(&kept, Permissions::from_mode(0o500)).expect("made read-only");
    on_read_under(&kept, || panic!("a file that stays is not read"));

    let performed = perform(&path, &root.join("b"));

    fs_err::set_permissions(&kept, Permissions::from_mode(0o700)).expect("made writable");
    assert!(
        matches!(performed, Err(ApplyError::Move { .. })),
        "{performed:?}"
    );
}

#[test]
fn a_copy_never_replaces_a_file_and_says_one_is_there() {
    let (_directory, root) = directory();
    let (path, taken) = (root.join("a"), root.join("b"));
    file(&path);
    file(&taken);

    let copied = duplicate(&path, &taken);

    assert!(
        matches!(copied, Err(ApplyError::Exists { .. })),
        "{copied:?}"
    );
    assert_eq!(names(&root), ["a", "b"]);
}

#[test]
fn a_copy_whose_name_cannot_be_flushed_is_removed() {
    let (_directory, root) = directory();
    let path = root.join("a");
    file(&path);
    // A folder that can be written to but not opened, so that nothing can flush it.
    let shut = root.join("shut");
    fs_err::create_dir(&shut).expect("made");
    fs_err::set_permissions(&shut, Permissions::from_mode(0o300)).expect("made unreadable");

    let copied = duplicate(&path, &shut.join("a"));

    fs_err::set_permissions(&shut, Permissions::from_mode(0o700)).expect("made readable");
    assert!(matches!(copied, Err(ApplyError::Copy { .. })), "{copied:?}");
    assert_eq!(names(&shut), [] as [OsString; 0]);
}
