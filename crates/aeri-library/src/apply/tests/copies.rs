//! Copies and conversions of originals that may only be read.

use std::time::Duration;

use rustix::fs::{XattrFlags, getxattr, setxattr};

use super::*;
use crate::apply::convert::tests::converting;

const ATTRIBUTE: &str = "user.aeri.test";

fn mode(path: &Path) -> u32 {
    fs_err::metadata(path)
        .expect("it is there")
        .permissions()
        .mode()
        & 0o7777
}

fn attribute(path: &Path) -> Vec<u8> {
    let mut value = [0; 16];
    let length = getxattr(path, ATTRIBUTE, &mut value[..]).expect("the attribute is there");
    value[..length].to_vec()
}

fn copied(path: &Path, to: &Path) -> FileChange {
    FileChange::copied(path.to_owned(), stamp(path), to.to_owned()).expect("another path")
}

#[tokio::test]
async fn a_read_only_original_is_copied_and_the_copy_is_read_only_too() {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = world.music().join("copies/a.flac");
    setxattr(&original, ATTRIBUTE, b"kept", XattrFlags::empty()).expect("it is set");
    set_mode(&original, 0o444);
    let before = (bytes(&original), stamp(&original), mode(&original));

    let report = world
        .library
        .apply(set([copied(&original, &to)]))
        .await
        .expect("applied");

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(bytes(&to), before.0);
    assert_eq!(mode(&to), 0o444);
    assert_eq!(attribute(&to), b"kept");
    assert_eq!(
        (bytes(&original), stamp(&original), mode(&original)),
        before
    );
}

/// The program makes its output as `cp` does, with the permissions of what it read, so the copy
/// has to take tags while it may not be written.
#[tokio::test]
async fn a_read_only_original_is_converted_into_a_copy_that_keeps_its_makers_permissions() {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = world.music().join("a.mp3");
    let made = world.put("no-tags.mp3", "stand-in.mp3");
    set_mode(&made, 0o444);
    set_mode(&original, 0o444);
    let script = format!("cp '{}' \"$2\"", made.display());
    let before = (bytes(&original), stamp(&original));

    let change = converting(&original, &to, &script, Duration::ZERO);
    let report = world.library.apply(set([change])).await.expect("applied");

    assert!(report.unconverted.is_empty(), "{:?}", report.unconverted);
    assert_eq!(mode(&to), 0o444);
    let titles = with(&own_tags(&to), "TITLE", "New");
    assert_eq!(own_tags(&to), titles);
    assert_eq!((bytes(&original), stamp(&original)), before);
    assert_eq!(mode(&original), 0o444);
}

#[tokio::test]
async fn an_original_that_cannot_be_read_is_refused_by_the_check() {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = world.music().join("copies/a.flac");
    let change = copied(&original, &to);
    set_mode(&original, 0o200);

    let report = checked(&world, [change]).await;

    let result = &report.files[0].result;
    assert!(
        matches!(result, Err(ApplyError::UnreadableFile { path }) if *path == original),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_read_only_original_is_not_moved() {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = world.music().join("b.flac");
    let change = FileChange::moved(original.clone(), stamp(&original), to).expect("another path");
    set_mode(&original, 0o444);

    let report = checked(&world, [change]).await;

    let result = &report.files[0].result;
    assert!(
        matches!(result, Err(ApplyError::ReadOnlyFile { .. })),
        "{result:?}"
    );
}

/// A copy would be as locked, and could then be given no name and not be removed.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_locked_original_is_not_copied_and_leaves_nothing() {
    for (lock, unlock) in [("uchg", "nouchg"), ("uappnd", "nouappnd")] {
        for permissions in [0o644, 0o444] {
            let world = World::new();
            let original = world.put("no-tags.flac", "a.flac");
            let to = world.music().join("copies/a.flac");
            set_mode(&original, permissions);
            let change = copied(&original, &to);
            let chflags = |flag: &str| {
                let status = std::process::Command::new("chflags")
                    .args([flag.as_ref(), original.as_os_str()])
                    .status();
                assert!(status.expect("chflags runs").success());
            };
            chflags(lock);

            let report = world.library.apply(set([change])).await;
            chflags(unlock);

            let report = report.expect("applied");
            let error = report.failed.as_ref().map(|failed| &failed.error);
            assert!(
                matches!(error, Some(ApplyError::LockedFile { .. })),
                "{lock} {permissions:o}: {report:?}"
            );
            assert!(!world.music().join("copies").exists());
        }
    }
}
