use std::collections::BTreeMap;
use std::fs::Permissions;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use aeri_core::{ChangeSet, FieldName, FileChange, FileStamp, JobKind, Stopper, Tags};

use super::*;
use crate::library::Notify;
use crate::read::read_track;
use crate::scan::ScanReport;
use crate::testing::{World, arrived_change, next_change, on_read_under, panic_on_read};
use crate::trash::Trash;
use crate::watch::QUIET;
use crate::write::{TagProblem, WriteError};
use crate::{Library, LibraryEvent};

mod copies;
mod moves;
mod trash;

fn stamp(path: &Path) -> FileStamp {
    FileStamp::of(&fs_err::metadata(path).expect("it is there")).expect("it has a time")
}

fn bytes(path: &Path) -> Vec<u8> {
    fs_err::read(path).expect("it reads")
}

fn own_tags(path: &Path) -> Tags {
    read_track(path).expect("it reads").track.tags
}

/// `tags` with `name` holding only `value`.
fn with(tags: &Tags, name: &str, value: &str) -> Tags {
    let others = tags
        .iter()
        .filter(|(other, _)| other.as_str() != name)
        .flat_map(|(name, values)| values.iter().map(|value| (name.clone(), Arc::clone(value))));
    others
        .chain([(FieldName::from(name), Arc::from(value))])
        .collect()
}

/// A change of the file at `path`, as it is now, to the tags `after`.
fn change_to(path: &Path, after: Tags) -> FileChange {
    FileChange::tags(path.to_owned(), stamp(path), own_tags(path), after).expect("the tags differ")
}

fn retitled(path: &Path) -> FileChange {
    change_to(path, with(&own_tags(path), "TITLE", "New"))
}

fn set<const N: usize>(changes: [FileChange; N]) -> Arc<ChangeSet> {
    Arc::new(ChangeSet::new(changes).expect("one change per file"))
}

#[tokio::test]
async fn a_check_that_passes_says_what_a_write_would_change_and_writes_nothing() {
    let world = World::new();
    let flac = world.put("flac-picard-totals.flac", "a.flac");
    let mp3 = world.put("id3v24-variant-only.mp3", "b.mp3");
    let paths = [&flac, &mp3];
    let before = paths.map(|path| (bytes(path), stamp(path)));
    let expected = paths.map(|path| {
        let tags = with(&own_tags(path), "TITLE", "New");
        let tags = WritableTags::try_from(&tags).expect("they are writable");
        check(path, stamp(path), &tags).expect("it can be written")
    });

    let report = world
        .library
        .check(set([retitled(&flac), retitled(&mp3)]))
        .await
        .expect("it is checked");

    assert!(report.passed());
    let found: Vec<(&PathBuf, u64)> = report
        .files
        .iter()
        .map(|file| (&file.path, file.other_links))
        .collect();
    assert_eq!(found, [(&flac, 0), (&mp3, 0)]);
    for (file, expected) in report.files.iter().zip(&expected) {
        assert_eq!(file.result.as_ref().expect("it passes"), expected);
    }
    assert_eq!(paths.map(|path| (bytes(path), stamp(path))), before);
}

fn set_mode(path: &Path, mode: u32) {
    fs_err::set_permissions(path, Permissions::from_mode(mode)).expect("the mode is set");
}

/// Changes the file's size, as another program writing it would.
fn edit_elsewhere(path: &Path) {
    let mut contents = bytes(path);
    contents.push(0);
    fs_err::write(path, contents).expect("it is written");
}

async fn checked<const N: usize>(world: &World, changes: [FileChange; N]) -> CheckReport {
    world
        .library
        .check(set(changes))
        .await
        .expect("it is checked")
}

#[tokio::test]
async fn a_check_gives_every_file_a_result() {
    let world = World::new();
    let locked = world.put("no-tags.flac", "a.flac");
    let good = world.put("no-tags.flac", "b.flac");
    let edited = world.put("no-tags.flac", "c.flac");
    let changes = [retitled(&locked), retitled(&good), retitled(&edited)];
    set_mode(&locked, 0o444);
    edit_elsewhere(&edited);

    let report = checked(&world, changes).await;

    assert!(!report.passed());
    let results: Vec<_> = report.files.iter().map(|file| &file.result).collect();
    assert!(
        matches!(
            results.as_slice(),
            [
                Err(ApplyError::ReadOnlyFile { path }),
                Ok(_),
                Err(ApplyError::Write(WriteError::Changed { .. })),
            ] if *path == locked
        ),
        "{results:?}"
    );
}

#[tokio::test]
async fn a_file_in_a_read_only_folder_is_refused_naming_the_folder() {
    let world = World::new();
    let folder = world.music().join("locked");
    fs_err::create_dir(&folder).expect("the folder is made");
    let file = world.put("no-tags.flac", "locked/a.flac");
    let change = retitled(&file);
    set_mode(&folder, 0o555);

    let report = checked(&world, [change]).await;
    set_mode(&folder, 0o755);

    let result = &report.files[0].result;
    assert!(
        matches!(result, Err(ApplyError::ReadOnlyFolder { path }) if *path == folder),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_file_that_is_gone_cannot_be_read() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");
    let change = retitled(&file);
    fs_err::remove_file(&file).expect("it is removed");

    let report = checked(&world, [change]).await;

    let file_report = &report.files[0];
    assert_eq!(file_report.other_links, 0);
    assert!(
        matches!(
            &file_report.result,
            Err(ApplyError::Write(WriteError::Io { path, .. })) if *path == file
        ),
        "{:?}",
        file_report.result
    );
}

/// The file can go between being resolved and being asked about, which no change set can set up.
#[test]
fn a_file_gone_when_asked_about_is_not_called_read_only() {
    let world = World::new();
    let gone = world.music().join("a.flac");

    let result = permitted(&gone, Access::WRITE_OK, || ApplyError::ReadOnlyFile {
        path: gone.clone(),
    });

    assert!(
        matches!(result, Err(ApplyError::Write(WriteError::Io { .. }))),
        "{result:?}"
    );
}

#[tokio::test]
async fn tags_that_cannot_be_written_are_refused_with_every_problem() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");
    let after = with(&with(&own_tags(&file), "DATE", "today"), "TRACKNUMBER", "0");

    let report = checked(&world, [change_to(&file, after)]).await;

    let result = &report.files[0].result;
    let Err(ApplyError::Tags(error)) = result else {
        panic!("{result:?}");
    };
    assert!(
        matches!(
            *error.problems,
            [
                TagProblem::NotTimestamp { .. },
                TagProblem::NotNumber { .. }
            ]
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn another_hard_link_is_counted_and_does_not_stop_a_write() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");
    fs_err::hard_link(&file, world.music().join("seeding.flac")).expect("it is linked");

    let report = checked(&world, [retitled(&file)]).await;

    assert!(report.passed());
    assert_eq!(report.files[0].other_links, 1);
}

#[tokio::test]
async fn a_symlink_and_its_target_are_one_file() {
    let world = World::new();
    let target = world.put("no-tags.flac", "a.flac");
    let link = world.music().join("b.flac");
    symlink(&target, &link).expect("it is linked");

    let report = checked(&world, [retitled(&target), retitled(&link)]).await;

    let results: Vec<_> = report.files.iter().map(|file| &file.result).collect();
    assert!(
        matches!(
            results.as_slice(),
            [Ok(_), Err(ApplyError::SameFile { path, first })]
                if *path == link && *first == target
        ),
        "{results:?}"
    );
}

fn title(path: &Path) -> Vec<String> {
    let tags = own_tags(path);
    tags.get("TITLE").iter().map(ToString::to_string).collect()
}

#[tokio::test]
async fn a_write_applies_every_file() {
    let world = World::new();
    let flac = world.put("flac-picard-totals.flac", "a.flac");
    let mp3 = world.put("id3v24-variant-only.mp3", "b.mp3");

    let report = world
        .library
        .apply(set([retitled(&flac), retitled(&mp3)]))
        .await
        .expect("it is written");

    let applied: Vec<&PathBuf> = report.applied.iter().map(|file| &file.path).collect();
    assert_eq!(applied, [&flac, &mp3]);
    assert!(
        report
            .applied
            .iter()
            .all(|file| !file.normalizations.is_empty())
    );
    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert!(report.not_attempted.is_empty());
    assert_eq!(title(&flac), ["New"]);
    assert_eq!(title(&mp3), ["New"]);
}

#[tokio::test]
async fn a_write_stops_at_the_first_file_that_fails() {
    let world = World::new();
    let first = world.put("no-tags.flac", "a.flac");
    let second = world.put("no-tags.flac", "b.flac");
    let third = world.put("no-tags.flac", "c.flac");
    let changes = set([retitled(&first), retitled(&second), retitled(&third)]);
    edit_elsewhere(&second);
    let untouched = bytes(&third);

    let report = world.library.apply(changes).await.expect("it is written");

    let applied: Vec<&PathBuf> = report.applied.iter().map(|file| &file.path).collect();
    assert_eq!(applied, [&first]);
    assert!(
        matches!(
            &report.failed,
            Some(Failed { path, error: ApplyError::Write(WriteError::Changed { .. }) })
                if *path == second
        ),
        "{:?}",
        report.failed
    );
    assert_eq!(*report.not_attempted, *std::slice::from_ref(&third));
    assert_eq!(title(&first), ["New"]);
    assert_eq!(bytes(&third), untouched);
}

#[test]
fn a_write_nobody_awaits_writes_nothing() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");
    let before = bytes(&file);
    let (reply, answer) = oneshot::channel();
    drop(answer);

    let (writer, mut inbox) = mpsc::unbounded_channel();

    let notify: Notify = Arc::new(|_| {});

    Job::Apply {
        changes: set([retitled(&file)]),
        reply,
        stopper: Stopper::default(),
    }
    .run(&writer, &notify, &Trash::System);

    assert_eq!(bytes(&file), before);
    assert!(inbox.try_recv().is_err());
}

/// A library that has scanned, and so watches, a FLAC and an MP3.
async fn scanned() -> (World, [PathBuf; 2]) {
    let world = World::new();
    let flac = world.put("flac-picard-totals.flac", "a.flac");
    let mp3 = world.put("id3v24-variant-only.mp3", "b.mp3");
    world
        .library
        .scan(world.music())
        .await
        .expect("it is scanned");
    (world, [flac, mp3])
}

/// A change to the title, planned from what the snapshot holds.
fn planned(world: &World, path: &Path, title: &str) -> FileChange {
    let snapshot = world.library.snapshot().borrow().clone();
    let before = snapshot.get(path).expect("the library has it").tags.clone();
    let stamp = snapshot.stamp(path).expect("the library has read it");
    let after = with(&before, "TITLE", title);
    FileChange::tags(path.to_owned(), stamp, before, after).expect("the tags differ")
}

async fn applied<const N: usize>(world: &World, changes: [FileChange; N]) {
    let report = world
        .library
        .apply(set(changes))
        .await
        .expect("it is written");
    assert!(report.failed.is_none(), "{:?}", report.failed);
}

#[tokio::test]
async fn an_applied_change_set_is_in_the_snapshot_without_a_scan() {
    let (world, paths) = scanned().await;

    applied(
        &world,
        paths.each_ref().map(|path| planned(&world, path, "New")),
    )
    .await;

    let snapshot = world.library.snapshot().borrow().clone();
    for path in &paths {
        let track = snapshot.get(path).expect("it is still there");
        let read = read_track(path).expect("it reads").track;
        assert_eq!(track.tags.title(), Some("New"));
        assert_eq!(track.tags, read.tags);
        assert_eq!(track.properties, read.properties);
        assert_eq!(snapshot.stamp(path), Some(stamp(path)));
    }
}

#[tokio::test]
async fn a_scan_after_a_write_finds_nothing_changed() {
    let (world, paths) = scanned().await;
    applied(
        &world,
        paths.each_ref().map(|path| planned(&world, path, "New")),
    )
    .await;

    let report = world
        .library
        .scan(world.music())
        .await
        .expect("it is scanned");

    let expected = ScanReport {
        unchanged: 2,
        ..ScanReport::default()
    };
    assert_eq!(report, expected);
}

#[tokio::test]
async fn the_watchers_rescan_of_written_files_publishes_nothing() {
    let (world, paths) = scanned().await;
    applied(
        &world,
        paths.each_ref().map(|path| planned(&world, path, "New")),
    )
    .await;
    let mut snapshot = world.library.snapshot();
    snapshot.mark_unchanged();

    // Past the quiet period, with room for the rescan it starts.
    let published = tokio::time::timeout(QUIET * 2, snapshot.changed()).await;

    assert!(published.is_err(), "{published:?}");
}

#[tokio::test]
async fn a_file_can_be_written_twice_with_no_scan_between() {
    let (world, [flac, _]) = scanned().await;
    applied(&world, [planned(&world, &flac, "Once")]).await;

    applied(&world, [planned(&world, &flac, "Twice")]).await;

    assert_eq!(title(&flac), ["Twice"]);
    let snapshot = world.library.snapshot().borrow().clone();
    let track = snapshot.get(&flac).expect("it is there");
    assert_eq!(track.tags.title(), Some("Twice"));
}

#[tokio::test]
async fn a_write_through_a_symlink_shows_under_both_of_the_files_names() {
    let (world, [flac, _]) = scanned().await;
    let link = world.put("flac-picard-totals.flac", "link.flac");
    world
        .library
        .scan(world.music())
        .await
        .expect("it is scanned");
    // The library keeps the row of a file that has since become a link.
    fs_err::remove_file(&link).expect("it is removed");
    symlink(&flac, &link).expect("it is linked");
    let snapshot = world.library.snapshot().borrow().clone();
    let before = snapshot
        .get(&flac)
        .expect("the library has it")
        .tags
        .clone();
    let planned_at = snapshot.stamp(&flac).expect("the library has read it");
    let after = with(&before, "TITLE", "New");
    let change =
        FileChange::tags(link.clone(), planned_at, before, after).expect("the tags differ");

    applied(&world, [change]).await;

    let snapshot = world.library.snapshot().borrow().clone();
    for path in [&link, &flac] {
        let track = snapshot.get(path).expect("it is there");
        assert_eq!(track.tags.title(), Some("New"), "{}", path.display());
        assert_eq!(snapshot.stamp(path), Some(stamp(&flac)));
    }
}

#[tokio::test]
async fn a_written_file_the_library_does_not_have_is_not_added() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");
    let published = world.library.snapshot().borrow().clone();

    applied(&world, [retitled(&file)]).await;

    assert!(Arc::ptr_eq(&published, &world.library.snapshot().borrow()));
}

#[tokio::test]
async fn an_applied_change_set_is_published_once() {
    let directory = tempfile::tempdir().expect("the temporary directory is created");
    fs_err::create_dir(directory.path().join("music")).expect("the music directory is made");
    let (events, mut inbox) = mpsc::unbounded_channel::<LibraryEvent>();
    let library = Library::open(&directory.path().join("library.db"), events).expect("it opens");
    let world = World { directory, library };
    let paths = [("no-tags.flac", "a.flac"), ("no-tags.mp3", "b.mp3")]
        .map(|(fixture, name)| world.put(fixture, name));
    world
        .library
        .scan(world.music())
        .await
        .expect("it is scanned");
    assert_eq!(next_change(&mut inbox).await, Some(LibraryEvent::Changed));

    applied(
        &world,
        paths.each_ref().map(|path| planned(&world, path, "New")),
    )
    .await;

    assert_eq!(arrived_change(&mut inbox), Some(LibraryEvent::Changed));
    assert!(arrived_change(&mut inbox).is_none());
}

#[tokio::test]
async fn a_panic_while_checking_a_file_is_that_files_error_and_the_rest_are_checked() {
    let world = World::new();
    let [first, second, third] =
        ["a.flac", "b.flac", "c.flac"].map(|name| world.put("no-tags.flac", name));
    let changes = [retitled(&first), retitled(&second), retitled(&third)];
    panic_on_read(&second, 0);

    let report = checked(&world, changes).await;

    let results: Vec<_> = report.files.iter().map(|file| &file.result).collect();
    let [Ok(_), Err(error @ ApplyError::Panicked { path, .. }), Ok(_)] = results.as_slice() else {
        panic!("{results:?}");
    };
    assert_eq!(*path, second);
    assert_eq!(
        error.to_string(),
        format!(
            "a fault in aeri or its tag parser, not in anything you did, stopped work on {} \
             (the parser fault a test asked for); please report it, with the file if you can",
            second.display()
        )
    );
    assert!(checked(&world, [retitled(&second)]).await.passed());
}

/// The copies a write left in the music folder.
fn leftover_copies(world: &World) -> Vec<PathBuf> {
    fs_err::read_dir(world.music())
        .expect("the folder is listed")
        .map(|entry| entry.expect("it is read").path())
        .filter(|path| path.to_string_lossy().ends_with(".aeri-tmp"))
        .collect()
}

#[tokio::test]
async fn a_panic_while_writing_a_file_stops_the_write_and_leaves_that_file_as_it_was() {
    let world = World::new();
    let [first, second, third] =
        ["a.flac", "b.flac", "c.flac"].map(|name| world.put("no-tags.flac", name));
    let changes = set([retitled(&first), retitled(&second), retitled(&third)]);
    let before = [bytes(&second), bytes(&third)];
    // The second read of a file being written is of its temporary copy.
    panic_on_read(&second, 1);

    let report = world.library.apply(changes).await.expect("it is answered");

    let written: Vec<&PathBuf> = report.applied.iter().map(|file| &file.path).collect();
    assert_eq!(written, [&first]);
    assert!(
        matches!(
            &report.failed,
            Some(Failed { path, error: ApplyError::Panicked { .. } }) if *path == second
        ),
        "{:?}",
        report.failed
    );
    assert_eq!(*report.not_attempted, *std::slice::from_ref(&third));
    assert_eq!(title(&first), ["New"]);
    assert_eq!([bytes(&second), bytes(&third)], before);
    assert_eq!(leftover_copies(&world), Vec::<PathBuf>::new());
    applied(&world, [retitled(&second)]).await;
    assert_eq!(title(&second), ["New"]);
}

#[tokio::test]
async fn a_panic_while_reading_a_written_file_back_leaves_it_applied() {
    let world = World::new();
    let [first, second] = ["a.flac", "b.flac"].map(|name| world.put("no-tags.flac", name));
    let changes = set([retitled(&first), retitled(&second)]);
    // The third read of a file being written is of the file in its place.
    panic_on_read(&first, 2);

    let report = world.library.apply(changes).await.expect("it is answered");

    let written: Vec<&PathBuf> = report.applied.iter().map(|file| &file.path).collect();
    assert_eq!(written, [&first, &second]);
    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(title(&first), ["New"]);
    applied(
        &world,
        [change_to(
            &second,
            with(&own_tags(&second), "TITLE", "Again"),
        )],
    )
    .await;
    assert_eq!(title(&second), ["Again"]);
}

/// What the events said of one job: its kind, then the files done and the total each time it
/// was listed, and that it ended, with nothing about it after that.
fn told_of(events: &mut mpsc::UnboundedReceiver<LibraryEvent>) -> (JobKind, Vec<(u64, u64)>) {
    let mut jobs = iter::from_fn(|| events.try_recv().ok()).filter_map(|event| match event {
        LibraryEvent::JobRunning(job) => Some(Ok(job)),
        LibraryEvent::JobEnded(id) => Some(Err(id)),
        _ => None,
    });
    let first = jobs
        .next()
        .expect("a job")
        .expect("it starts before it ends");
    let mut counts = vec![(first.done, first.total.expect("known from the start"))];
    for job in jobs.by_ref() {
        match job {
            Ok(job) => {
                assert_eq!((job.id, &job.kind), (first.id, &first.kind));
                counts.push((job.done, job.total.expect("it stays")));
            }
            Err(ended) => {
                assert_eq!(ended, first.id);
                assert!(jobs.next().is_none(), "nothing follows the end");
                return (first.kind, counts);
            }
        }
    }
    panic!("the job never ended: {counts:?}");
}

/// A library whose events are kept, over the files of `world`.
fn listening(world: &World) -> (Library, mpsc::UnboundedReceiver<LibraryEvent>) {
    let (sender, events) = mpsc::unbounded_channel();
    let library =
        Library::open(&world.directory.path().join("other.db"), sender).expect("it opens");
    (library, events)
}

#[tokio::test]
async fn a_check_is_a_job_that_counts_every_file_the_refused_ones_included() {
    let world = World::new();
    let locked = world.put("no-tags.flac", "a.flac");
    let good = world.put("no-tags.flac", "b.flac");
    let changes = set([retitled(&locked), retitled(&good)]);
    set_mode(&locked, 0o444);
    let (library, mut events) = listening(&world);

    library
        .check(Arc::clone(&changes))
        .await
        .expect("it is checked");
    // Joins the apply thread, which ends the job after it has answered.
    drop(library);

    let (kind, counts) = told_of(&mut events);
    assert!(
        matches!(&kind, JobKind::Check { changes: listed } if Arc::ptr_eq(listed, &changes)),
        "{kind:?}"
    );
    assert_eq!(counts, [(0, 2), (1, 2), (2, 2)]);
}

#[tokio::test]
async fn a_write_is_a_job_that_counts_the_files_written() {
    let world = World::new();
    let first = world.put("no-tags.flac", "a.flac");
    let second = world.put("no-tags.flac", "b.flac");
    let changes = set([retitled(&first), retitled(&second)]);
    let (library, mut events) = listening(&world);

    library
        .apply(Arc::clone(&changes))
        .await
        .expect("it is written");
    drop(library);

    let (kind, counts) = told_of(&mut events);
    assert!(
        matches!(&kind, JobKind::Write { changes: listed } if Arc::ptr_eq(listed, &changes)),
        "{kind:?}"
    );
    assert_eq!(counts, [(0, 2), (1, 2), (2, 2)]);
}

#[tokio::test]
async fn a_write_that_stops_at_a_file_ends_its_job_short_of_the_total() {
    let world = World::new();
    let first = world.put("no-tags.flac", "a.flac");
    let locked = world.put("no-tags.flac", "b.flac");
    let third = world.put("no-tags.flac", "c.flac");
    let changes = set([retitled(&first), retitled(&locked), retitled(&third)]);
    set_mode(&locked, 0o444);
    let (library, mut events) = listening(&world);

    library.apply(changes).await.expect("it reports");
    drop(library);

    assert_eq!(told_of(&mut events).1, [(0, 3), (1, 3)]);
}

#[test]
fn a_check_and_a_write_nobody_awaits_end_their_jobs() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");
    let changes = set([retitled(&file)]);
    let (writer, _inbox) = mpsc::unbounded_channel();
    let (sender, mut events) = mpsc::unbounded_channel();
    let notify: Notify = Arc::new(move |event| sender.send(event).expect("listening"));
    let (reply, answer) = oneshot::channel();
    drop(answer);
    let check = Job::Check {
        changes: Arc::clone(&changes),
        reply,
        stopper: Stopper::default(),
    };
    let (reply, answer) = oneshot::channel();
    drop(answer);
    let apply = Job::Apply {
        changes,
        reply,
        stopper: Stopper::default(),
    };

    check.run(&writer, &notify, &Trash::System);
    assert_eq!(told_of(&mut events).1, [(0, 1)]);
    apply.run(&writer, &notify, &Trash::System);
    assert_eq!(told_of(&mut events).1, [(0, 1)]);
}

/// Asks the job `library` starts next to stop as it comes to read `file`.
fn stop_at(file: &Path, events: mpsc::UnboundedReceiver<LibraryEvent>) -> Arc<OnceLock<Stopper>> {
    let given: Arc<OnceLock<Stopper>> = Arc::default();
    let events = Mutex::new(events);
    on_read_under(file, {
        let given = Arc::clone(&given);
        move || {
            let mut events = events.lock().expect("one reader at a time");
            let stopper = given.get_or_init(|| {
                iter::from_fn(|| events.try_recv().ok())
                    .find_map(|event| match event {
                        LibraryEvent::JobRunning(job) => job.stopper,
                        _ => None,
                    })
                    .expect("a caller started it")
            });
            stopper.stop();
        }
    });
    given
}

#[tokio::test]
async fn a_check_asked_to_stop_answers_for_the_files_it_looked_at_and_has_not_passed() {
    let world = World::new();
    let [first, second, third] =
        ["a.flac", "b.flac", "c.flac"].map(|name| world.put("no-tags.flac", name));
    let changes = set([retitled(&first), retitled(&second), retitled(&third)]);
    let (library, events) = listening(&world);
    let _stopper = stop_at(&second, events);

    let report = library.check(changes).await.expect("it is answered");

    let checked: Vec<&PathBuf> = report.files.iter().map(|file| &file.path).collect();
    assert_eq!(checked, [&first, &second]);
    assert!(report.files.iter().all(|file| file.result.is_ok()));
    assert_eq!(*report.not_attempted, *std::slice::from_ref(&third));
    assert!(!report.passed());
}

#[tokio::test]
async fn a_stopped_check_leaves_in_the_writable_part_the_files_it_did_not_reach() {
    let world = World::new();
    let [first, second, third] =
        ["a.flac", "b.flac", "c.flac"].map(|name| world.put("no-tags.flac", name));
    let changes = set([retitled(&first), retitled(&second), retitled(&third)]);
    fs_err::set_permissions(&first, Permissions::from_mode(0o444)).expect("made read-only");
    let (library, events) = listening(&world);
    let _stopper = stop_at(&second, events);

    let report = library
        .check(Arc::clone(&changes))
        .await
        .expect("it is answered");

    let kept = report.writable_part(&changes);
    let kept: Vec<&Path> = kept.files().iter().map(FileChange::path).collect();
    assert_eq!(kept, [&second, &third]);
}

#[tokio::test]
async fn a_write_asked_to_stop_finishes_its_file_and_stores_the_tags_of_those_written() {
    let world = World::new();
    let [first, second, third] =
        ["a.flac", "b.flac", "c.flac"].map(|name| world.put("no-tags.flac", name));
    let (library, mut events) = listening(&world);
    library.scan(world.music()).await.expect("it is scanned");
    let changes = set([retitled(&first), retitled(&second), retitled(&third)]);
    let untouched = bytes(&third);
    // What the scan told of.
    while events.try_recv().is_ok() {}
    let _stopper = stop_at(&second, events);

    let report = library.apply(changes).await.expect("it is answered");

    let written: Vec<&PathBuf> = report.applied.iter().map(|file| &file.path).collect();
    assert_eq!(written, [&first, &second]);
    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(*report.not_attempted, *std::slice::from_ref(&third));
    assert_eq!(bytes(&third), untouched);
    let snapshot = library.snapshot().borrow().clone();
    let titles: BTreeMap<String, usize> = snapshot
        .tracks()
        .iter()
        .map(|track| (format!("{:?}", track.source), track.tags.get("TITLE").len()))
        .collect();
    let titles: Vec<usize> = titles.into_values().collect();
    assert_eq!(titles, [1, 1, 0]);
    assert_eq!(leftover_copies(&world), Vec::<PathBuf>::new());
}
