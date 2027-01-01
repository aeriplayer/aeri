//! Trashing files, on the apply thread. What becomes of their tracks is `aeri-player`'s
//! `tests/trash.rs`.

use super::*;

fn trashed(path: &Path) -> FileChange {
    FileChange::trashed(path.to_owned(), stamp(path))
}

#[test]
fn a_write_that_is_stopped_stores_the_files_that_went_and_names_the_rest() {
    let world = World::new();
    let first = world.put("no-tags.flac", "a.flac");
    let second = world.put("no-tags.flac", "b.flac");
    let trash = Trash::Folder(world.music().with_file_name("trash"));
    let stopper = Stopper::default();
    // Asks to stop as soon as one file is done.
    let notify: Notify = Arc::new({
        let stopper = stopper.clone();
        move |event| {
            if let LibraryEvent::JobRunning(job) = event
                && job.done == 1
            {
                stopper.stop();
            }
        }
    });
    let (writer, mut inbox) = mpsc::unbounded_channel();
    let writer_stand_in = std::thread::Builder::new().name("writer stand-in".into());
    let stored = writer_stand_in.spawn(move || match inbox.blocking_recv() {
        Some(library::Job::Request(library::Request::Trashed { paths, done })) => {
            done.send(Ok(())).expect("the apply thread waits");
            paths
        }
        other => panic!("{other:?}"),
    });
    let stored = stored.expect("the thread starts");
    let (reply, mut answer) = oneshot::channel();

    Job::Apply {
        changes: set([trashed(&first), trashed(&second)]),
        reply,
        stopper,
    }
    .run(&writer, &notify, &trash);

    let report = answer.try_recv().expect("it has answered");
    assert!(report.failed.is_none(), "{:?}", report.failed);
    let applied: Vec<&PathBuf> = report.applied.iter().map(|file| &file.path).collect();
    assert_eq!(applied, [&first]);
    assert_eq!(*report.not_attempted, *std::slice::from_ref(&second));
    assert!(!first.exists() && second.exists());
    assert_eq!(stored.join().expect("it was asked"), [first]);
}

/// Each row's path and whether it is marked missing, in path order.
fn rows(world: &World) -> Vec<(PathBuf, bool)> {
    use std::os::unix::ffi::OsStringExt as _;

    let connection = world.raw();
    let mut statement = connection
        .prepare("SELECT path, missing FROM track ORDER BY path")
        .expect("it prepares");
    statement
        .query_map([], |row| {
            let path = std::ffi::OsString::from_vec(row.get(0)?);
            Ok((PathBuf::from(path), row.get(1)?))
        })
        .expect("it queries")
        .collect::<Result<_, _>>()
        .expect("each row reads")
}

#[tokio::test]
async fn trashed_tracks_are_stored_missing_and_a_kept_copy_takes_one_over() {
    let world = World::trashing();
    let copy = world.put("no-tags.flac", "a.flac");
    let kept = world.put("no-tags.flac", "b.flac");
    let alone = world.put("flac-picard-totals.flac", "c.flac");
    world.library.scan(world.music()).await.expect("it scans");

    let changes = set([trashed(&copy), trashed(&alone)]);
    let report = world.library.apply(changes).await.expect("it is applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(rows(&world), [(kept, false), (alone, true)]);
}

#[tokio::test]
async fn a_read_only_or_changed_file_is_refused() {
    let world = World::trashing();
    let locked = world.put("no-tags.flac", "a.flac");
    let edited = world.put("no-tags.flac", "b.flac");
    let changes = [trashed(&locked), trashed(&edited)];
    set_mode(&locked, 0o444);
    edit_elsewhere(&edited);

    let report = checked(&world, changes).await;

    let results: Vec<_> = report.files.iter().map(|file| &file.result).collect();
    assert!(
        matches!(
            results.as_slice(),
            [
                Err(ApplyError::ReadOnlyFile { .. }),
                Err(ApplyError::Write(WriteError::Changed { .. })),
            ]
        ),
        "{results:?}"
    );
}

#[test]
fn the_systems_trash_says_so_when_it_cannot_take_a_path() {
    // Not even its folder is there, so the tester's own Trash is not so much as made.
    let nothing = World::new().music().join("nothing/nothing.flac");

    assert!(Trash::System.put(&nothing).is_err());
}

#[test]
fn the_systems_trash_can_be_asked_about_a_file_without_moving_it() {
    let world = World::new();
    let file = world.put("no-tags.flac", "a.flac");

    Trash::System.check(&file).expect("there is a Trash for it");
    assert!(Trash::System.check(Path::new("")).is_err());
    assert!(file.exists());
}

#[tokio::test]
async fn trashed_files_the_library_cannot_record_are_said_to_have_gone() {
    let world = World::trashing();
    let file = world.put("no-tags.flac", "a.flac");
    world.library.scan(world.music()).await.expect("it scans");
    world
        .raw()
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF missing ON track WHEN new.missing = 1
             BEGIN SELECT RAISE(ABORT, 'disk is full'); END;",
        )
        .expect("the trigger is made");

    let report = world.library.apply(set([trashed(&file)])).await;

    let report = report.expect("it is applied");
    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(report.applied.len(), 1);
    assert!(!file.exists());
    assert!(
        matches!(
            report.trash_not_stored,
            Some(ApplyError::TrashNotStored { .. })
        ),
        "{:?}",
        report.trash_not_stored
    );
}

/// The change that moves `folder` whole, planned with `files` as all there is in it.
fn trashed_folder(folder: &Path, files: &[&Path]) -> FileChange {
    FileChange::trashed_folder(
        folder.to_owned(),
        stamp(folder),
        files.iter().map(|&file| (file.to_owned(), stamp(file))),
    )
}

#[tokio::test]
async fn a_folder_as_planned_passes_whatever_the_finder_has_written_in_it() {
    let world = World::trashing();
    let track = world.put("no-tags.flac", "album/a.flac");
    let cover = world.put("no-tags.flac", "album/scans/cover.jpg");
    let album = world.music().join("album");
    let changes = [trashed_folder(&album, &[&track, &cover])];
    for finders in [".DS_Store", "scans/._.DS_Store"] {
        fs_err::write(album.join(finders), "its own").expect("written");
    }

    let report = checked(&world, changes).await;

    assert!(report.passed(), "{:?}", report.files);
}

#[tokio::test]
async fn a_folder_with_a_file_it_was_not_planned_with_is_refused() {
    let world = World::trashing();
    let track = world.put("no-tags.flac", "album/a.flac");
    let album = world.music().join("album");
    let changes = [trashed_folder(&album, &[&track])];
    let added = world.put("no-tags.flac", "album/scans/late.jpg");

    let report = checked(&world, changes).await;

    let results: Vec<_> = report.files.iter().map(|file| &file.result).collect();
    assert!(
        matches!(
            results.as_slice(),
            [Err(ApplyError::FolderHasMore { file, .. })] if *file == added
        ),
        "{results:?}"
    );
}
