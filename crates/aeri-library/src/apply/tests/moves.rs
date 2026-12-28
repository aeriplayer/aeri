//! Moves, checked and carried out by the library.

use std::ffi::OsString;
use std::iter;
use std::os::unix::fs::symlink;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::time::{Duration, SystemTime};

use aeri_core::{FolderNote, Source, StayReason};
use rustix::fs::{XattrFlags, getxattr, listxattr_query, setxattr};
use tokio::sync::mpsc;

use super::*;
use crate::Edit;
use crate::testing::{another_disk, next_change, on_placed};

/// A change set moving each of `pairs`.
fn moving<const N: usize>(pairs: [(&Path, &Path); N]) -> Arc<ChangeSet> {
    set(pairs.map(|(from, to)| {
        FileChange::moved(from.to_owned(), stamp(from), to.to_owned()).expect("another path")
    }))
}

async fn refusals<const N: usize>(
    world: &World,
    pairs: [(&Path, &Path); N],
) -> Vec<Option<ApplyError>> {
    let report = world
        .library
        .check(moving(pairs))
        .await
        .expect("it is checked");
    report
        .files
        .into_iter()
        .map(|file| file.result.err())
        .collect()
}

fn stored(library: &Library) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = library
        .snapshot()
        .borrow()
        .tracks()
        .iter()
        .filter_map(|track| match &track.source {
            Source::File(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    paths.sort();
    paths
}

/// What the library tells of a move of `pairs`, scanned first, with no watcher in the way.
async fn told<const N: usize>(
    world: World,
    pairs: [(&Path, &Path); N],
) -> (Vec<LibraryEvent>, Vec<PathBuf>) {
    let database = world.database();
    let music = world.music();
    let World { directory, library } = world;
    drop(library);
    let (events, mut inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open_quiet(&database, Duration::from_secs(600), events).expect("opens");
    library.scan(music).await.expect("scans");
    // The scan answers before its change is told, so wait for that rather than drain.
    next_change(&mut inbox).await.expect("the scan is told");

    let report = library.apply(moving(pairs)).await.expect("it is applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    let told = iter::from_fn(|| inbox.try_recv().ok())
        .filter(|event| matches!(event, LibraryEvent::Moved(_) | LibraryEvent::Changed))
        .collect();
    let paths = stored(&library);
    drop(directory);
    (told, paths)
}

fn moved(from: &Path, to: &Path) -> LibraryEvent {
    LibraryEvent::Moved(vec![(from.to_owned(), to.to_owned())])
}

#[tokio::test]
async fn each_move_is_told_at_once_and_shown_when_all_are_done() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let b = world.put("no-tags.mp3", "b.mp3");
    let (to_a, to_b) = (world.music().join("c.flac"), world.music().join("d.mp3"));

    let (told, paths) = told(world, [(&a, &to_a), (&b, &to_b)]).await;

    assert_eq!(
        told,
        [moved(&a, &to_a), moved(&b, &to_b), LibraryEvent::Changed]
    );
    assert_eq!(paths, [to_a, to_b]);
}

#[tokio::test]
async fn a_move_onto_a_place_just_left_is_told_after_that_is_shown() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let b = world.put("no-tags.mp3", "b.mp3");
    let c = world.music().join("c.mp3");

    let (told, paths) = told(world, [(&a, &b), (&b, &c)]).await;

    assert_eq!(
        told,
        [
            moved(&b, &c),
            LibraryEvent::Changed,
            moved(&a, &b),
            LibraryEvent::Changed
        ]
    );
    assert_eq!(paths, [b, c]);
}

#[tokio::test]
async fn a_moved_track_keeps_its_id_in_the_snapshot() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let b = world.put("no-tags.mp3", "b.mp3");
    let c = world.music().join("c.mp3");
    world.library.scan(world.music()).await.expect("scans");
    let before = world.library.snapshot().borrow().clone();

    let report = world
        .library
        .apply(moving([(&a, &b), (&b, &c)]))
        .await
        .expect("it is applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    let after = world.library.snapshot().borrow().clone();
    assert!(before.id(&a).is_some() && before.id(&a) != before.id(&b));
    assert_eq!(after.id(&b), before.id(&a));
    assert_eq!(after.id(&c), before.id(&b));
    assert_eq!(after.id(&a), None);
}

#[tokio::test]
async fn a_move_waiting_for_one_that_cannot_be_made_is_refused_with_it() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let b = world.put("no-tags.flac", "b.flac");
    let c = world.put("no-tags.flac", "c.flac");

    let blocked = refusals(&world, [(&a, &b), (&b, &c)]).await;

    assert!(
        matches!(
            blocked.as_slice(),
            [Some(ApplyError::Exists { path: first }), Some(ApplyError::Exists { path: second })]
                if *first == b && *second == c
        ),
        "{blocked:?}"
    );
}

#[tokio::test]
async fn a_chain_passes_and_a_circle_is_refused() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let b = world.put("no-tags.flac", "b.flac");
    let free = world.music().join("c.flac");

    let chain = refusals(&world, [(&a, &b), (&b, &free)]).await;
    let circle = refusals(&world, [(&a, &b), (&b, &a)]).await;

    assert!(chain.iter().all(Option::is_none), "{chain:?}");
    assert!(
        matches!(
            circle.as_slice(),
            [
                Some(ApplyError::Cycle { .. }),
                Some(ApplyError::Cycle { .. })
            ]
        ),
        "{circle:?}"
    );
}

#[tokio::test]
async fn one_destination_reached_through_a_linked_folder_is_still_one() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let b = world.put("no-tags.flac", "b.flac");
    let folder = world.music().join("folder");
    fs_err::create_dir(&folder).expect("made");
    let link = world.music().join("link");
    symlink(&folder, &link).expect("linked");

    let refused = refusals(&world, [(&a, &folder.join("c")), (&b, &link.join("C"))]).await;

    assert!(
        matches!(
            refused.as_slice(),
            [
                Some(ApplyError::SameDestination { other: of_a, .. }),
                Some(ApplyError::SameDestination { other: of_b, .. })
            ] if *of_a == b && *of_b == a
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn one_file_named_twice_and_a_link_are_refused() {
    let world = World::new();
    let a = world.put("no-tags.flac", "a.flac");
    let music = world.music();
    symlink(&music, music.join("again")).expect("linked");
    let other_name = music.join("again/a.flac");
    let link = music.join("b.flac");
    symlink(&a, &link).expect("linked");

    let twice = refusals(
        &world,
        [(&a, &music.join("x")), (&other_name, &music.join("y"))],
    )
    .await;
    let linked = world
        .library
        .check(set([
            retitled(&a),
            FileChange::moved(link.clone(), stamp(&link), music.join("z")).expect("another path"),
        ]))
        .await
        .expect("it is checked");

    assert_eq!(
        twice
            .iter()
            .filter(|refusal| matches!(refusal, Some(ApplyError::SameFile { .. })))
            .count(),
        1,
        "{twice:?}"
    );
    assert!(
        matches!(linked.files[1].result, Err(ApplyError::Symlink { .. })),
        "{:?}",
        linked.files[1].result
    );
}

/// A file that goes along with a move.
fn along(from: &Path, to: &Path) -> FileChange {
    FileChange::moved_along(from.to_owned(), stamp(from), to.to_owned()).expect("another path")
}

/// The name of each file of `changes` that stays, and why.
fn stays(changes: impl IntoIterator<Item = FileChange>) -> Vec<(String, StayReason)> {
    staying(&ChangeSet::new(changes).expect("one change per file"))
        .into_iter()
        .map(|file| {
            let name = file.path.file_name().expect("a name").to_string_lossy();
            (name.into_owned(), file.reason)
        })
        .collect()
}

#[tokio::test]
async fn a_file_that_goes_along_stays_when_its_place_stays_taken() {
    let world = World::new();
    let music = world.music();
    let [a, b, c, free, loop_one, loop_two, behind] =
        ["a", "b", "c", "free", "one", "two", "behind"].map(|name| music.join(name));
    for file in [&a, &b, &c, &free, &loop_one, &loop_two, &behind] {
        fs_err::write(file, "x").expect("written");
    }

    // `a` waits for `b`, which waits for `c`, which nothing moves; `free` takes a place left.
    let held = stays([
        along(&a, &b),
        along(&b, &c),
        along(&loop_one, &loop_two),
        along(&loop_two, &loop_one),
        along(&free, &music.join("new")),
        along(&behind, &free),
    ]);
    let in_a_file = stays([along(&a, &c.join("a"))]);

    assert_eq!(
        held,
        [
            ("a".to_owned(), StayReason::Taken(b)),
            ("b".to_owned(), StayReason::Taken(c.clone())),
            ("one".to_owned(), StayReason::Taken(loop_two)),
            ("two".to_owned(), StayReason::Taken(loop_one)),
        ]
    );
    assert_eq!(
        in_a_file,
        [("a".to_owned(), StayReason::Taken(c.join("a")))]
    );
}

#[tokio::test]
async fn only_a_file_that_goes_along_is_said_to_stay() {
    let world = World::new();
    let music = world.music();
    let [chosen, other, shut, link] =
        ["chosen", "other", "shut", "link"].map(|name| music.join(name));
    for file in [&chosen, &other, &shut] {
        fs_err::write(file, "x").expect("written");
    }
    symlink(&other, &link).expect("linked");
    set_mode(&shut, 0o444);
    let one = music.join("new/one");

    let held = stays([
        FileChange::moved(chosen.clone(), stamp(&chosen), one.clone()).expect("another path"),
        along(&other, &one),
        along(&shut, &music.join("new/shut")),
        FileChange::moved_along(link.clone(), stamp(&link), music.join("new/link"))
            .expect("another path"),
    ]);
    let chosen_alone = stays([retitled(&world.put("no-tags.flac", "a.flac"))]);

    assert_eq!(
        held,
        [
            ("link".to_owned(), StayReason::Symlink),
            ("other".to_owned(), StayReason::SharedDestination(one)),
            ("shut".to_owned(), StayReason::ReadOnly),
        ]
    );
    assert_eq!(chosen_alone, []);
}

#[tokio::test]
async fn a_file_that_goes_along_stays_when_a_folder_it_needs_is_read_only() {
    let world = World::new();
    let music = world.music();
    let [locked, open] = ["locked", "open"].map(|name| music.join(name));
    for folder in [&locked, &open] {
        fs_err::create_dir(folder).expect("made");
    }
    let [out, into] = [locked.join("out"), open.join("into")];
    for file in [&out, &into] {
        fs_err::write(file, "x").expect("written");
    }
    set_mode(&locked, 0o555);

    let held = stays([
        along(&out, &music.join("new/out")),
        along(&into, &locked.join("into")),
    ]);
    let chosen =
        FileChange::moved(out.clone(), stamp(&out), music.join("new/out")).expect("another path");
    let chosen = stays([chosen]);
    set_mode(&locked, 0o755);

    let reason = StayReason::ReadOnlyFolder(locked);
    assert_eq!(
        held,
        [
            ("out".to_owned(), reason.clone()),
            ("into".to_owned(), reason),
        ]
    );
    assert_eq!(chosen, []);
}

#[tokio::test]
async fn a_file_that_goes_along_stays_when_a_folder_it_would_go_into_cannot_be_searched() {
    let world = World::new();
    let music = world.music();
    let file = music.join("q");
    fs_err::write(&file, "x").expect("written");
    let shut = music.join("shut");
    fs_err::create_dir(&shut).expect("made");
    // Not there yet, so nothing is found out about it without searching `shut`.
    let to = shut.join("sub/q");
    set_mode(&shut, 0o444);

    let held = stays([along(&file, &to)]);
    set_mode(&shut, 0o755);

    assert_eq!(held, [("q".to_owned(), StayReason::ReadOnlyFolder(shut))]);
}

#[tokio::test]
async fn a_file_that_has_gone_is_not_said_to_stay_for_its_read_only_folder() {
    let world = World::new();
    let music = world.music();
    let shut = music.join("shut");
    fs_err::create_dir(&shut).expect("made");
    let file = shut.join("q");
    fs_err::write(&file, "x").expect("written");
    let change = along(&file, &music.join("new/q"));
    fs_err::remove_file(&file).expect("removed");
    set_mode(&shut, 0o555);

    let held = stays([change]);
    set_mode(&shut, 0o755);

    assert_eq!(held, []);
}

#[test]
fn only_a_move_onto_a_disk_without_attributes_has_a_companion_made() {
    let world = World::new();
    let from = world.put("no-tags.flac", "a.flac");
    let away = other_disk(&world);
    setxattr(&from, "user.aeri.test", b"kept", XattrFlags::empty()).expect("it is set");

    assert!(makes_companion(&from, &away.join("Nails/a.flac")));
    assert!(!makes_companion(&from, &world.music().join("Nails/a.flac")));
}

#[test]
fn a_file_without_attributes_has_no_companion_made() {
    let world = World::new();
    let from = world.put("no-tags.flac", "a.flac");
    let away = other_disk(&world);
    // macOS may give every new file an attribute of its own, which nothing can take off again.
    let attributed = listxattr_query(&from).expect("listed") > 0;

    assert_eq!(makes_companion(&from, &away.join("a.flac")), attributed);
}

#[tokio::test]
async fn a_companion_the_system_made_on_another_disk_is_not_replaced() {
    let world = World::new();
    let old = world.music().join("new");
    fs_err::create_dir(&old).expect("made");
    let from = world.put("no-tags.flac", "new/a.flac");
    let stray = old.join("._a.flac");
    fs_err::write(&stray, "stray").expect("written");
    let away = other_disk(&world);
    let made = away.join("._a.flac");
    on_placed(&away, {
        let made = made.clone();
        move || fs_err::write(&made, "made").expect("written")
    });

    let report = world
        .library
        .apply(moving([(&from, &away.join("a.flac"))]))
        .await
        .expect("it is applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(bytes(&made), b"made");
    assert_eq!(bytes(&stray), b"stray");
}

/// Moves `from` to `to`, listing `folders` as left empty by it.
async fn moving_out(world: &World, from: &Path, to: &Path, folders: &[&Path]) {
    let file =
        FileChange::moved(from.to_owned(), stamp(from), to.to_owned()).expect("another path");
    let folders = folders
        .iter()
        .map(|folder| FolderNote::Emptied(folder.to_path_buf()));
    let changes = ChangeSet::new([file])
        .expect("one file")
        .with_folders(folders);
    let report = world
        .library
        .apply(Arc::new(changes))
        .await
        .expect("it is applied");
    assert!(report.failed.is_none(), "{:?}", report.failed);
}

#[tokio::test]
async fn an_emptied_folder_goes_with_the_finders_files_and_the_folders_in_it() {
    let world = World::new();
    let old = world.music().join("old");
    let a = world.put("no-tags.flac", "old/a.flac");
    let nested = old.join("nested");
    fs_err::create_dir(&nested).expect("the folder");
    for file in [".DS_Store", "._.DS_Store", "nested/.DS_Store"] {
        fs_err::write(old.join(file), "x").expect("written");
    }
    // Listed, and empty, but no file left it.
    let other = world.music().join("other");
    fs_err::create_dir(&other).expect("the folder");
    let to = world.music().join("new/a.flac");

    moving_out(&world, &a, &to, &[&old, &nested, &other]).await;

    assert!(!old.exists());
    assert!(other.exists());
}

// A disk with attributes, as this one is, does not move a `._` file with the file it is named for.
#[tokio::test]
async fn a_companion_goes_with_its_file() {
    let world = World::new();
    let old = world.music().join("old");
    let a = world.put("no-tags.flac", "old/a.flac");
    fs_err::write(old.join("._a.flac"), "attributes").expect("written");
    let to = world.music().join("new/b.flac");

    moving_out(&world, &a, &to, &[&old]).await;

    assert!(!old.exists());
    let companion = world.music().join("new/._b.flac");
    assert_eq!(fs_err::read(companion).expect("it is there"), b"attributes");
}

#[test]
fn nothing_can_be_removed_from_a_read_only_folder() {
    let directory = tempfile::tempdir().expect("a directory");
    let folder = directory.path();
    let mode = |mode| {
        fs_err::set_permissions(folder, Permissions::from_mode(mode)).expect("the mode is set");
    };
    assert!(can_remove_from(folder));

    mode(0o555);
    let read_only = can_remove_from(folder);
    mode(0o755);

    assert!(!read_only);
}

#[tokio::test]
async fn a_folder_that_holds_a_file_stays_as_it_is() {
    let world = World::new();
    let old = world.music().join("old");
    let a = world.put("no-tags.flac", "old/a.flac");
    // No folder beside them: one would end the removal early or late, as the disk lists it.
    for file in [".DS_Store", "notes.txt"] {
        fs_err::write(old.join(file), "x").expect("written");
    }
    let to = world.music().join("new/a.flac");

    moving_out(&world, &a, &to, &[&old]).await;

    assert!(old.join(".DS_Store").exists());
    assert!(old.join("notes.txt").exists());
}

/// A change of the folder name `from` to `to`, planned with the audio files `tracks`.
fn renaming(from: &Path, to: &Path, tracks: &[&Path]) -> FileChange {
    let tracks = tracks.iter().map(|path| path.to_path_buf());
    FileChange::folder_name(from.to_owned(), stamp(from), to.to_owned(), tracks)
        .expect("another case")
}

async fn applied(world: &World, changes: impl IntoIterator<Item = FileChange>) -> ApplyReport {
    let changes = Arc::new(ChangeSet::new(changes).expect("one change per path"));
    let checked = world
        .library
        .check(Arc::clone(&changes))
        .await
        .expect("it is checked");
    assert!(checked.passed(), "{checked:?}");
    world.library.apply(changes).await.expect("it is applied")
}

#[tokio::test]
async fn a_folder_takes_its_new_name_with_every_track_in_it() {
    let world = World::new();
    let a = world.put("no-tags.flac", "nails/a.flac");
    let b = world.put("no-tags.mp3", "nails/old/b.mp3");
    // Beside the folder, though its path begins with the folder's.
    let beside = world.put("no-tags.flac", "nails.flac");
    // A cover is no track, nor is what macOS keeps beside one on a disk without attributes.
    let music = world.music();
    fs_err::write(music.join("nails/cover.jpg"), "a cover").expect("written");
    fs_err::write(music.join("nails/._a.flac"), "attributes").expect("written");
    world.library.scan(world.music()).await.expect("scans");

    let report = applied(
        &world,
        [
            renaming(&music.join("nails"), &music.join("Nails"), &[&a, &b]),
            renaming(&music.join("nails/old"), &music.join("Nails/Old"), &[&b]),
        ],
    )
    .await;

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(report.applied.len(), 2);
    let (a, b) = (music.join("Nails/a.flac"), music.join("Nails/Old/b.mp3"));
    assert!(a.is_file() && b.is_file());
    assert_eq!(stored(&world.library), [b, a, beside]);
}

#[tokio::test]
async fn a_folders_tracks_are_told_of_in_one_move() {
    let world = World::new();
    let a = world.put("no-tags.flac", "nails/a.flac");
    let b = world.put("no-tags.mp3", "nails/b.mp3");
    let music = world.music();
    let database = world.database();
    let World { directory, library } = world;
    drop(library);
    let (events, mut inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open_quiet(&database, Duration::from_secs(600), events).expect("opens");
    library.scan(music.clone()).await.expect("scans");
    // The scan answers before its change is told, so wait for that rather than drain.
    next_change(&mut inbox).await.expect("the scan is told");
    let change = renaming(&music.join("nails"), &music.join("Nails"), &[&a, &b]);

    library
        .apply(Arc::new(ChangeSet::new([change]).expect("one folder")))
        .await
        .expect("it is applied");

    let told: Vec<_> = iter::from_fn(|| inbox.try_recv().ok())
        .filter(|event| matches!(event, LibraryEvent::Moved(_) | LibraryEvent::Changed))
        .collect();
    let new = |name: &str| music.join("Nails").join(name);
    assert_eq!(
        told,
        [
            LibraryEvent::Moved(vec![(a, new("a.flac")), (b, new("b.mp3"))]),
            LibraryEvent::Changed
        ]
    );
    drop(directory);
}

#[tokio::test]
async fn files_move_after_their_folder_takes_its_name() {
    let world = World::new();
    let renamed = world.put("no-tags.flac", "nails/a.flac");
    let leaving = world.put("no-tags.mp3", "nails/b.mp3");
    let coming = world.put("no-tags.flac", "c.flac");
    world.library.scan(world.music()).await.expect("scans");
    let music = world.music();
    let moved = |from: &Path, to: &Path| {
        FileChange::moved(from.to_owned(), stamp(from), to.to_owned()).expect("another path")
    };
    let to = [
        music.join("Nails/A.flac"),
        music.join("other/b.mp3"),
        music.join("Nails/c.flac"),
    ];

    let report = applied(
        &world,
        [
            moved(&renamed, &to[0]),
            moved(&leaving, &to[1]),
            moved(&coming, &to[2]),
            renaming(
                &music.join("nails"),
                &music.join("Nails"),
                &[&renamed, &leaving],
            ),
        ],
    )
    .await;

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(report.applied[0].path, music.join("nails"));
    let [a, b, c] = to;
    assert_eq!(stored(&world.library), [a, c, b]);
}

#[tokio::test]
async fn a_folder_holding_audio_the_change_was_not_planned_with_keeps_its_name() {
    let world = World::new();
    let a = world.put("no-tags.flac", "nails/a.flac");
    let other = world.put("no-tags.flac", "nails/deeper/other.flac");
    let music = world.music();
    let change = renaming(&music.join("nails"), &music.join("Nails"), &[&a]);
    let changes = Arc::new(ChangeSet::new([change]).expect("one folder"));

    let report = world.library.apply(changes).await.expect("it is applied");

    let error = report.failed.expect("refused").error;
    assert!(
        matches!(&error, ApplyError::FolderHasMore { file, .. } if *file == other),
        "{error:?}"
    );
    assert!(a.is_file());
}

/// macOS refuses to change the case of a folder that may not be written; Linux asks only for
/// write permission on the folder around it.
#[tokio::test]
async fn a_read_only_folder_takes_its_new_name_only_where_the_disk_allows_it() {
    let world = World::new();
    let a = world.put("no-tags.flac", "nails/a.flac");
    let music = world.music();
    let nails = music.join("nails");
    let changes = Arc::new(
        ChangeSet::new([renaming(&nails, &music.join("Nails"), &[&a])]).expect("one folder"),
    );
    fs_err::set_permissions(&nails, Permissions::from_mode(0o555)).expect("made read-only");

    let checked = world
        .library
        .check(Arc::clone(&changes))
        .await
        .expect("it is checked");
    let written = world.library.apply(changes).await.expect("it is applied");
    let name = names(&music);
    fs_err::set_permissions(music.join(&name[0]), Permissions::from_mode(0o755))
        .expect("made writable");

    let [file] = &*checked.files else {
        panic!("{checked:?}");
    };
    if cfg!(target_os = "macos") {
        let failed = written.failed.expect("refused");
        for error in [file.result.as_ref().expect_err("refused"), &failed.error] {
            assert!(
                matches!(error, ApplyError::UnrenamableFolder { path } if *path == nails),
                "{error:?}"
            );
        }
        assert_eq!(name, ["nails"]);
    } else {
        assert!(file.result.is_ok(), "{checked:?}");
        assert!(written.failed.is_none(), "{:?}", written.failed);
        assert_eq!(name, ["Nails"]);
    }
}

/// An access control list can forbid renaming a folder that may still be written.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_folder_its_access_list_keeps_from_being_renamed_is_refused() {
    let world = World::new();
    let a = world.put("no-tags.flac", "nails/a.flac");
    let music = world.music();
    let nails = music.join("nails");
    let change = renaming(&nails, &music.join("Nails"), &[&a]);
    let access_list = |arguments: &[&str]| {
        let status = Command::new("chmod").args(arguments).arg(&nails).status();
        assert!(status.expect("chmod runs").success());
    };
    access_list(&["+a", "everyone deny delete"]);

    let checked = world
        .library
        .check(Arc::new(ChangeSet::new([change]).expect("one folder")))
        .await
        .expect("it is checked");
    access_list(&["-N"]);

    let [file] = &*checked.files else {
        panic!("{checked:?}");
    };
    assert!(
        matches!(file.result, Err(ApplyError::UnrenamableFolder { .. })),
        "{checked:?}"
    );
}

#[tokio::test]
async fn only_a_folder_takes_a_folders_new_name() {
    let world = World::new();
    world.put("no-tags.flac", "kept/a.flac");
    let music = world.music();
    let link = music.join("link");
    symlink(music.join("kept"), &link).expect("a link");
    fs_err::write(music.join("file"), "not a folder").expect("written");
    let changes = ChangeSet::new([
        renaming(&music.join("file"), &music.join("File"), &[]),
        renaming(&link, &music.join("Link"), &[]),
    ])
    .expect("two changes");

    let checked = world
        .library
        .check(Arc::new(changes))
        .await
        .expect("it is checked");

    let errors: Vec<_> = checked.files.iter().map(|file| &file.result).collect();
    assert!(
        matches!(
            errors.as_slice(),
            [
                Err(ApplyError::NotAFolder { .. }),
                Err(ApplyError::Symlink { .. })
            ]
        ),
        "{errors:?}"
    );
}

/// Where the disk keeps the two spellings apart.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_folder_does_not_take_the_name_of_another() {
    let world = World::new();
    let a = world.put("no-tags.flac", "nails/a.flac");
    world.put("no-tags.flac", "Nails/b.flac");
    let music = world.music();
    let change = renaming(&music.join("nails"), &music.join("Nails"), &[&a]);

    let checked = world
        .library
        .check(Arc::new(ChangeSet::new([change]).expect("one folder")))
        .await
        .expect("it is checked");

    let [file] = &*checked.files else {
        panic!("{checked:?}");
    };
    assert!(
        matches!(file.result, Err(ApplyError::Exists { .. })),
        "{checked:?}"
    );
}

/// A folder in the music folder of `world` that is another disk.
fn other_disk(world: &World) -> PathBuf {
    let away = world.music().join("away");
    fs_err::create_dir(&away).expect("made");
    another_disk(&away, Duration::ZERO);
    away
}

fn names(folder: &Path) -> Vec<OsString> {
    let mut names: Vec<OsString> = fs_err::read_dir(folder)
        .expect("it lists")
        .map(|entry| entry.expect("it lists").file_name())
        .collect();
    names.sort();
    names
}

fn modified(path: &Path) -> SystemTime {
    fs_err::symlink_metadata(path)
        .and_then(|metadata| metadata.modified())
        .expect("it has a time")
}

#[tokio::test]
async fn a_move_to_another_disk_keeps_the_time_the_permissions_and_the_attributes() {
    let world = World::new();
    let from = world.put("no-tags.flac", "a.flac");
    let away = other_disk(&world);
    let to = away.join("Nails/a.flac");
    let planned_time = SystemTime::UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
    fs_err::File::options()
        .write(true)
        .open(&from)
        .and_then(|file| file.file().set_modified(planned_time))
        .expect("the time is set");
    set_mode(&from, 0o640);
    setxattr(&from, "user.aeri.test", b"kept", XattrFlags::empty()).expect("it is set");
    let contents = bytes(&from);

    let report = world
        .library
        .apply(moving([(&from, &to)]))
        .await
        .expect("it is applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert!(!from.exists());
    assert_eq!(bytes(&to), contents);
    assert_eq!(modified(&to), planned_time);
    let mode = fs_err::metadata(&to)
        .expect("it is there")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o640);
    let mut value = [0; 16];
    let length = getxattr(&to, "user.aeri.test", &mut value[..]).expect("it is there");
    assert_eq!(&value[..length], b"kept");
    assert_eq!(names(to.parent().expect("a folder")), ["a.flac"]);
}

#[tokio::test]
async fn a_move_to_another_disk_asked_to_stop_leaves_the_rest_where_it_was() {
    let world = World::new();
    let [a, b, c] = ["a.flac", "b.flac", "c.flac"].map(|name| world.put("no-tags.flac", name));
    let away = other_disk(&world);
    let to = ["a.flac", "b.flac", "c.flac"].map(|name| away.join(name));
    let (library, events) = listening(&world);
    let _stopper = stop_at(&b, events);

    let report = library
        .apply(moving([(&a, &to[0]), (&b, &to[1]), (&c, &to[2])]))
        .await
        .expect("it is applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(*report.not_attempted, *std::slice::from_ref(&c));
    assert!(c.exists());
    assert_eq!(names(&away), ["a.flac", "b.flac"]);
}

#[tokio::test]
async fn a_track_moved_to_a_disk_that_keeps_coarser_times_can_be_tagged_at_once() {
    let world = World::new();
    let from = world.put("no-tags.flac", "a.flac");
    world.library.scan(world.music()).await.expect("scans");
    let away = world.music().join("away");
    fs_err::create_dir(&away).expect("made");
    another_disk(&away, Duration::from_secs(2));
    let to = away.join("a.flac");
    let odd = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_001);
    fs_err::File::options()
        .write(true)
        .open(&from)
        .and_then(|file| file.file().set_modified(odd))
        .expect("the time is set");

    applied(
        &world,
        [FileChange::moved(from.clone(), stamp(&from), to.clone()).expect("another path")],
    )
    .await;

    let snapshot = world.library.snapshot().borrow().clone();
    assert_eq!(snapshot.stamp(&to), Some(stamp(&to)));
    assert_eq!(modified(&to), odd - Duration::from_secs(1));
}

/// A change set copying each of `pairs`.
fn copying<const N: usize>(pairs: [(&Path, &Path); N]) -> Arc<ChangeSet> {
    set(pairs.map(|(from, to)| {
        FileChange::copied(from.to_owned(), stamp(from), to.to_owned()).expect("another path")
    }))
}

#[tokio::test]
async fn a_copy_leaves_the_original_and_its_playlists_alone() {
    let world = World::new();
    let from = world.put("no-tags.flac", "a.flac");
    let to = world.music().join("copies/a.flac");
    let database = world.database();
    let World { directory, library } = world;
    drop(library);
    let (events, mut inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open_quiet(&database, Duration::from_secs(600), events).expect("opens");
    library
        .scan(directory.path().join("music"))
        .await
        .expect("scans");
    let playlist = Edit::CreatePlaylist {
        id: 1,
        name: "kept".to_owned(),
    };
    library.edit(playlist).expect("sent");
    let entry = Edit::Insert {
        playlist: 1,
        before: None,
        entries: vec![(1, from.clone())],
    };
    library.edit(entry).expect("sent");
    // The scan answers before its change is told, so wait for that rather than drain.
    next_change(&mut inbox).await.expect("the scan is told");
    let changes = copying([(&from, &to)]);

    let checked = library.check(Arc::clone(&changes)).await.expect("checked");
    let report = library.apply(changes).await.expect("it is applied");

    assert!(checked.passed(), "{checked:?}");
    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(bytes(&to), bytes(&from));
    assert_eq!(modified(&to), modified(&from));
    assert_eq!(stored(&library), std::slice::from_ref(&from));
    let session = library.session().expect("loads");
    let listed: Vec<&Path> = session.playlists[0]
        .entries
        .iter()
        .map(|entry| entry.track.as_ref())
        .filter_map(|track| match &track.source {
            Source::File(path) => Some(path.as_path()),
            _ => None,
        })
        .collect();
    assert_eq!(listed, [from.as_path()]);
    assert!(
        !iter::from_fn(|| inbox.try_recv().ok())
            .any(|event| matches!(event, LibraryEvent::Moved(_)))
    );
}

#[tokio::test]
async fn a_copy_never_replaces_a_file() {
    let world = World::new();
    let from = world.put("no-tags.flac", "a.flac");
    let taken = world.put("no-tags.mp3", "b.flac");
    let before = bytes(&taken);

    let report = world
        .library
        .apply(copying([(&from, &taken)]))
        .await
        .expect("it is applied");

    let error = report.failed.expect("refused").error;
    assert!(matches!(error, ApplyError::Exists { .. }), "{error:?}");
    assert_eq!(bytes(&taken), before);
}
