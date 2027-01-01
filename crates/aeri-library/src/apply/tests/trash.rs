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
            done.send(()).expect("the apply thread waits");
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

#[test]
fn a_system_with_no_trash_of_its_own_refuses_every_file() {
    assert_eq!(Trash::System.supported(), cfg!(target_os = "macos"));
    assert!(Trash::Folder("/anywhere".into()).supported());
}
