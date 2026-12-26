use std::os::unix::fs::symlink;

use proptest::prelude::*;
use tempfile::TempDir;

use super::*;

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
        let result = prepare(&path, planned, to, false);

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

    let result = prepare(&link, stamp(&link), &root.join("b"), false);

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

    let result = prepare(&path, planned, &root.join("b"), false);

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

    let result = prepare(&path, planned, &other.join("folder/a"), false);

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

    let result = prepare(&path, planned, &root.join("link/a"), false);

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

    let prepared = prepare(&path, planned, &link, false);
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

    let prepared = prepare(&path, planned, &upper, false);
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

    assert_eq!(now.expect("moved"), root.join("folder/deeper/b"));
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
