//! [`Library::rescan`]: the folders, and then the files outside them that are held.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::OptionalExtension as _;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::timeout;

use crate::testing::{Held, PATIENCE, World, next_change, title};
use crate::{Edit, Library, LibraryEvent};

/// Reads `paths` and puts them in a playlist, which holds them.
async fn hold(world: &World, paths: &[&PathBuf]) {
    let paths: Vec<PathBuf> = paths.iter().map(|path| (*path).clone()).collect();
    world.library.tracks(paths.clone()).await.expect("added");
    let entries = (1..).zip(paths).collect();
    world
        .library
        .edits(vec![
            Edit::CreatePlaylist {
                id: 1,
                name: "kept".to_owned(),
            },
            Edit::Insert {
                playlist: 1,
                before: None,
                entries,
            },
        ])
        .expect("the library runs");
    world.library.settled().await.expect("the library runs");
}

/// Opens the library again, with the events it sends.
fn listened(world: World) -> (World, UnboundedReceiver<LibraryEvent>) {
    let World { directory, library } = world;
    drop(library);
    let (sender, events) = unbounded_channel();
    let quiet = Duration::from_secs(3600);
    let library = Library::open_quiet(&directory.path().join("library.db"), quiet, sender)
        .expect("it reopens");
    (World { directory, library }, events)
}

/// Rescans, and waits until what was read outside the folders is stored.
async fn rescanned(world: &World, events: &mut UnboundedReceiver<LibraryEvent>) {
    world.library.rescan().expect("it starts");
    timeout(PATIENCE, next_change(events))
        .await
        .expect("something changes")
        .expect("the library runs");
    // One request stores all of these few files, and this one is done after it.
    world.library.settled().await.expect("the library runs");
}

fn missing(world: &World, path: &Path) -> Option<bool> {
    world
        .raw()
        .query_row(
            "SELECT missing FROM track WHERE path = ?1",
            [std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())],
            |row| row.get(0),
        )
        .optional()
        .expect("it is read")
}

#[tokio::test]
async fn held_files_outside_every_folder_are_read_again_or_marked_missing() {
    let world = World::new();
    let changed = world.put("no-tags.flac", "changed.flac");
    let gone = world.put("no-tags.flac", "gone.flac");
    let loose = world.put("no-tags.flac", "loose.flac");
    let back = world.music().join("back.flac");
    hold(&world, &[&changed, &gone, &back]).await;
    world
        .library
        .tracks(vec![loose.clone()])
        .await
        .expect("added");
    assert_eq!(missing(&world, &back), Some(true));
    let (world, mut events) = listened(world);
    world.put("flac-picard-totals.flac", "changed.flac");
    world.put("no-tags.flac", "back.flac");
    fs_err::remove_file(&gone).expect("removed");
    fs_err::remove_file(&loose).expect("removed");

    rescanned(&world, &mut events).await;

    assert_eq!(title(&world, &changed).as_deref(), Some("Totals"));
    assert_eq!(missing(&world, &back), Some(false));
    // A gone track that has a copy among the held files takes it.
    assert_ne!(missing(&world, &gone), Some(false));
    // Nothing holds it, so it is not in the library and is not looked at.
    assert_eq!(missing(&world, &loose), Some(false));
}

#[tokio::test]
async fn a_held_file_whose_folder_is_gone_or_empty_is_not_marked_missing() {
    let world = World::new();
    let changed = world.put("no-tags.flac", "there/changed.flac");
    let unplugged = world.put("no-tags.mp3", "disk/a.mp3");
    let emptied = world.put("id3v24-multi-artist.mp3", "mount/b.mp3");
    hold(&world, &[&changed, &unplugged, &emptied]).await;
    let (world, mut events) = listened(world);
    world.put("flac-picard-totals.flac", "there/changed.flac");
    fs_err::remove_dir_all(world.music().join("disk")).expect("removed");
    fs_err::remove_file(&emptied).expect("removed");

    rescanned(&world, &mut events).await;

    assert_eq!(missing(&world, &unplugged), Some(false));
    assert_eq!(missing(&world, &emptied), Some(false));
}

#[tokio::test]
async fn a_held_file_that_is_gone_is_marked_missing() {
    let world = World::new();
    let gone = world.put("no-tags.mp3", "gone.mp3");
    let changed = world.put("no-tags.flac", "z.flac");
    hold(&world, &[&gone, &changed]).await;
    let (world, mut events) = listened(world);
    world.put("flac-picard-totals.flac", "z.flac");
    fs_err::remove_file(&gone).expect("removed");

    rescanned(&world, &mut events).await;

    assert_eq!(missing(&world, &gone), Some(true));
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn a_row_stored_since_the_rescan_looked_is_not_marked_missing() {
    let world = World::new();
    let gone = world.put("no-tags.mp3", "a.mp3");
    let read = world.put("no-tags.flac", "b.flac");
    hold(&world, &[&gone, &read]).await;
    let (world, mut events) = listened(world);
    world.put("flac-picard-totals.flac", "b.flac");
    fs_err::remove_file(&gone).expect("removed");
    // `a.mp3` is looked at first, and found gone, before `b.flac` is read.
    let held = Held::at_first_read(&world.music());
    world.library.rescan().expect("it starts");
    held.first();
    world.put("id3v24-multi-artist.mp3", "a.mp3");
    world
        .library
        .tracks(vec![gone.clone()])
        .await
        .expect("added");

    drop(held);
    timeout(PATIENCE, async {
        while title(&world, &read).is_none() {
            next_change(&mut events).await.expect("the library runs");
        }
    })
    .await
    .expect("the rescan stores what it read");
    world.library.settled().await.expect("the library runs");

    assert_eq!(missing(&world, &gone), Some(false));
}

/// A folder's scan can reconnect a gone track to a file outside every folder, which would drop
/// what was being read of that file.
#[tokio::test]
async fn the_files_outside_are_looked_at_after_the_folders() {
    let world = World::new();
    let changed = world.put("no-tags.flac", "downloads/changed.flac");
    hold(&world, &[&changed]).await;
    let folder = world.music().join("folder");
    fs_err::create_dir(&folder).expect("made");
    world.library.scan(folder.clone()).await.expect("it scans");
    let (world, _events) = listened(world);
    let added = world.put("no-tags.mp3", "folder/added.mp3");
    world.put("flac-picard-totals.flac", "downloads/changed.flac");
    let held = Held::at_first_read(&world.music().join("downloads"));

    world.library.rescan().expect("it starts");
    held.first();

    assert!(
        world.library.snapshot().borrow().get(&added).is_some(),
        "the folder is scanned first"
    );
}
