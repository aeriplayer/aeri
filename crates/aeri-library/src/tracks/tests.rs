use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::Source;

use crate::testing::{World, fixture, panic_on_read};

fn missing_flag(world: &World, path: &std::path::Path) -> Option<i64> {
    world
        .raw()
        .query_row(
            "SELECT missing FROM track WHERE path = ?1",
            [std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())],
            |row| row.get(0),
        )
        .ok()
}

fn rows(world: &World) -> i64 {
    world
        .raw()
        .query_row("SELECT COUNT(*) FROM track", [], |row| row.get(0))
        .expect("the rows are counted")
}

#[tokio::test]
async fn a_file_the_library_has_not_read_is_read_and_stored() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].source, Source::File(path.clone()));
    assert!(tracks[0].tags.title().is_some());
    assert_eq!(missing_flag(&world, &path), Some(0));
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn a_track_is_the_snapshots_own_when_the_file_is_present() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");

    let tracks = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(Arc::ptr_eq(&tracks[0], &world.snapshot()[0]));
}

#[tokio::test]
async fn a_file_that_has_not_changed_is_not_opened_again() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");

    let again = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(again[0].tags.title().is_some());
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
}

#[tokio::test]
async fn a_file_that_changed_is_read_again() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");
    let first = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    assert!(first[0].tags.title().is_none());

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file is replaced");
    let second = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(second[0].tags.iter().next().is_some());
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn a_file_that_cannot_be_read_gets_a_row_without_tags() {
    let world = World::new();
    let path = world.music().join("broken.flac");
    fs_err::write(&path, b"this is not audio").expect("the file is written");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks[0].source, Source::File(path.clone()));
    assert!(tracks[0].tags.iter().next().is_none());
    assert_eq!(missing_flag(&world, &path), Some(0));
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn a_file_that_is_not_there_gets_a_row_marked_missing() {
    let world = World::new();
    let path = world.music().join("gone.flac");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks[0].source, Source::File(path.clone()));
    assert_eq!(missing_flag(&world, &path), Some(1));
    assert_eq!(world.snapshot().len(), 0);
}

#[tokio::test]
async fn a_missing_file_behind_a_symlinked_directory_is_the_one_a_scan_later_finds() {
    let world = World::new();
    let link = world.music().with_file_name("link");
    std::os::unix::fs::symlink(world.music(), &link).expect("linked");

    let tracks = world
        .library
        .tracks(vec![link.join("later").join("a.flac")])
        .await
        .expect("resolves");
    fs_err::create_dir(world.music().join("later")).expect("the folder appears");
    let path = world.put("custom-field.flac", "later/a.flac");
    world.library.scan(world.music()).await.expect("scans");

    assert_eq!(tracks[0].source, Source::File(path));
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn a_file_that_appears_where_a_missing_row_was_is_read_by_the_next_call() {
    let world = World::new();
    let path = world.music().join("later.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file appears");
    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(tracks[0].tags.iter().next().is_some());
    assert_eq!(missing_flag(&world, &path), Some(0));
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn a_scan_fills_in_the_row_of_a_file_that_was_missing_when_it_was_asked_for() {
    let world = World::new();
    let path = world.music().join("later.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    fs_err::copy(fixture("custom-field.flac"), &path).expect("the file appears");
    let report = world.library.scan(world.music()).await.expect("scans");

    assert_eq!(report.added, 1);
    assert_eq!(world.snapshot().len(), 1);
}

#[tokio::test]
async fn a_track_the_scan_marked_missing_keeps_its_tags() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(world.snapshot().len(), 0);

    let tracks = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(tracks[0].tags.title().is_some());
}

#[tokio::test]
async fn the_same_path_twice_is_one_row_and_one_track() {
    let world = World::new();
    let path = world.put("no-tags.flac", "a.flac");

    let tracks = world
        .library
        .tracks(vec![path.clone(), path.clone()])
        .await
        .expect("resolves");

    assert_eq!(tracks.len(), 2);
    assert!(Arc::ptr_eq(&tracks[0], &tracks[1]));
    assert_eq!(rows(&world), 1);
}

#[tokio::test]
async fn tracks_come_back_in_the_order_the_paths_were_given() {
    let world = World::new();
    let first = world.put("no-tags.flac", "z.flac");
    let second = world.put("no-tags.mp3", "a.mp3");
    let third = world.music().join("gone.flac");
    let paths: Vec<PathBuf> = vec![first, second, third];

    let tracks = world.library.tracks(paths.clone()).await.expect("resolves");

    let sources: Vec<_> = tracks.iter().map(|track| track.source.clone()).collect();
    let wanted: Vec<_> = paths.into_iter().map(Source::File).collect();
    assert_eq!(sources, wanted);
}

#[tokio::test]
async fn no_paths_is_no_tracks() {
    let world = World::new();

    assert_eq!(
        world
            .library
            .tracks(Vec::new())
            .await
            .expect("resolves")
            .len(),
        0
    );
}

#[tokio::test]
async fn a_panic_while_reading_a_file_leaves_its_row_without_tags_and_the_others_are_read() {
    let world = World::new();
    let paths = ["a.mp3", "b.mp3", "c.mp3"].map(|name| world.put("id3v23-utf16.mp3", name));
    panic_on_read(&paths[1], 0);

    let tracks = world
        .library
        .tracks(paths.to_vec())
        .await
        .expect("resolves");

    let sources: Vec<_> = tracks.iter().map(|track| track.source.clone()).collect();
    assert_eq!(sources, paths.clone().map(Source::File));
    let tagged: Vec<_> = tracks
        .iter()
        .map(|track| track.tags.title().is_some())
        .collect();
    assert_eq!(tagged, [true, false, true]);
    assert_eq!(missing_flag(&world, &paths[1]), Some(0));

    let again = world
        .library
        .tracks(vec![paths[1].clone()])
        .await
        .expect("the library still answers");

    assert!(again[0].tags.title().is_some());
}

/// Puts the file back as it was: same bytes, same modification time.
fn restore(from: &std::path::Path, to: &std::path::Path, modified: std::time::SystemTime) {
    fs_err::copy(from, to).expect("the file is back");
    fs_err::File::options()
        .write(true)
        .open(to)
        .expect("the file opens")
        .set_modified(modified)
        .expect("the time is set");
}

#[tokio::test]
async fn a_file_that_comes_back_unchanged_is_shown_again_without_being_opened() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    let modified = fs_err::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("a modification time");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(world.snapshot().len(), 0);

    restore(&fixture("id3v23-utf16.mp3"), &path, modified);
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(world.snapshot().len(), 1);
    assert_eq!(missing_flag(&world, &path), Some(0));
}

#[tokio::test]
async fn a_file_that_changed_into_something_unreadable_keeps_the_tags_it_had() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    fs_err::write(&path, b"no longer audio").expect("the file is overwritten");
    let tracks = world.library.tracks(vec![path]).await.expect("resolves");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(world.snapshot().len(), 1);
}

/// A tagged file a scan has read, and then marked missing.
async fn scanned_then_missing(world: &World) -> PathBuf {
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    world.library.scan(world.music()).await.expect("scans");
    fs_err::remove_file(&path).expect("the file is removed");
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(missing_flag(world, &path), Some(1));
    path
}

#[tokio::test]
async fn a_missing_track_whose_file_returns_unreadable_keeps_its_tags_and_stays_missing() {
    let world = World::new();
    let path = scanned_then_missing(&world).await;
    fs_err::write(&path, b"no longer audio").expect("another file takes its place");

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(missing_flag(&world, &path), Some(1));
    let report = world.library.scan(world.music()).await.expect("scans");
    assert_eq!((report.added, report.unreadable), (0, 1));
    assert_eq!(missing_flag(&world, &path), Some(1));
}

#[tokio::test]
async fn a_missing_track_whose_returned_file_panics_the_parser_keeps_its_tags_and_stays_missing() {
    let world = World::new();
    let path = scanned_then_missing(&world).await;
    fs_err::copy(fixture("no-tags.mp3"), &path).expect("another file takes its place");
    panic_on_read(&path, 0);

    let tracks = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(tracks[0].tags.title().is_some());
    assert_eq!(missing_flag(&world, &path), Some(1));
}

#[tokio::test]
async fn an_unreadable_file_where_a_missing_row_was_leaves_it_missing_as_a_scan_does() {
    let world = World::new();
    let path = world.music().join("later.flac");
    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    fs_err::write(&path, b"this is not audio").expect("the file appears");

    world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert_eq!(missing_flag(&world, &path), Some(1));
    world.library.scan(world.music()).await.expect("scans");
    assert_eq!(missing_flag(&world, &path), Some(1));
}

#[tokio::test]
async fn a_file_that_could_not_be_read_is_read_when_it_is_added_again() {
    let world = World::new();
    let path = world.put("id3v23-utf16.mp3", "a.mp3");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let first = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");
    assert!(first[0].tags.title().is_none());
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    let again = world
        .library
        .tracks(vec![path.clone()])
        .await
        .expect("resolves");

    assert!(again[0].tags.title().is_some());
    assert!(world.library.snapshot().borrow().stamp(&path).is_some());
    assert_eq!(rows(&world), 1);
}
