use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aeri_core::{FieldName, Tags};
use rustix::fs::{XattrFlags, getxattr, setxattr};
use rustix::io::Errno;
use tempfile::TempDir;

use super::*;
use crate::read::read_track;
use crate::testing::fixture;
use crate::write::check;

fn put(folder: &TempDir, name: &str, to: &str) -> PathBuf {
    let path = folder.path().join(to);
    fs_err::copy(fixture(name), &path).expect("the fixture is copied");
    path
}

fn stamp(path: &Path) -> FileStamp {
    FileStamp::of(&fs_err::metadata(path).expect("it is there")).expect("it has a time")
}

fn bytes(path: &Path) -> Vec<u8> {
    fs_err::read(path).expect("it reads")
}

fn names(folder: &TempDir) -> Vec<String> {
    let mut names: Vec<String> = fs_err::read_dir(folder.path())
        .expect("the folder reads")
        .map(|entry| {
            let entry = entry.expect("the entry reads");
            entry.file_name().to_string_lossy().into_owned()
        })
        .collect();
    names.sort();
    names
}

/// The file's own tags, titled `title`.
fn retitled(path: &Path, title: &str) -> WritableTags {
    let own = read_track(path).expect("it reads").track.tags;
    let others = own
        .iter()
        .filter(|(name, _)| name.as_str() != "TITLE")
        .flat_map(|(name, values)| values.iter().map(|value| (name.clone(), Arc::clone(value))));
    let tags: Tags = others
        .chain([(FieldName::from("TITLE"), Arc::from(title))])
        .collect();
    WritableTags::try_from(&tags).expect("the tags are writable")
}

fn title(path: &Path) -> Vec<String> {
    let tags = read_track(path).expect("it reads").track.tags;
    tags.get("TITLE").iter().map(ToString::to_string).collect()
}

/// Writes the title `New` into the file as it is now.
fn rewritten(path: &Path) -> Result<Written, WriteError> {
    write(path, stamp(path), &retitled(path, "New"))
}

#[test]
fn a_write_says_what_check_said_and_the_tags_read_back() {
    for name in ["id3v24-variant-only.mp3", "flac-picard-totals.flac"] {
        let folder = tempfile::tempdir().expect("a folder");
        let path = put(&folder, name, name);
        let tags = retitled(&path, "New");
        let said = check(&path, stamp(&path), &tags).expect("it can be written");

        let written = write(&path, stamp(&path), &tags).expect("it is written");

        assert_eq!(written.normalizations, said, "{name}");
        assert!(!said.is_empty(), "{name}");
        assert_eq!(written.stamp, stamp(&path), "{name}");
        let after = read_track(&path).expect("it reads").track.tags;
        assert_eq!(&after, tags.tags(), "{name}");
        assert_eq!(names(&folder), [name]);
    }
}

#[test]
fn a_refused_file_is_left_as_it_was_with_no_copy() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "invalid-utf8.flac", "a.flac");
    let original = bytes(&path);

    let tags = WritableTags::try_from(&Tags::default()).expect("no tags are writable");
    let error = write(&path, stamp(&path), &tags).expect_err("it is refused");

    assert!(matches!(error, WriteError::NotStrict { .. }), "{error}");
    assert!(bytes(&path) == original, "the file changed");
    assert_eq!(names(&folder), ["a.flac"]);
}

#[test]
fn a_file_changed_since_it_was_planned_is_left_alone() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "no-tags.flac", "a.flac");
    let planned = stamp(&path);
    let tags = retitled(&path, "New");
    let file = fs_err::OpenOptions::new().append(true).open(&path);
    file.expect("it opens").write_all(&[0]).expect("it grows");
    let changed = bytes(&path);

    let error = write(&path, planned, &tags).expect_err("it is refused");

    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
    assert!(bytes(&path) == changed, "the file changed");
    assert_eq!(names(&folder), ["a.flac"]);
}

fn set_modified(path: &Path, time: SystemTime) {
    let file = fs_err::OpenOptions::new().write(true).open(path);
    file.expect("it opens")
        .set_modified(time)
        .expect("the time is set");
}

#[test]
fn a_file_is_unchanged_only_while_it_is_the_same_file_with_the_same_size_and_time() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("a");
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
    let other = folder.path().join("b");
    let write_at = |path: &Path, content: &str, time| {
        fs_err::write(path, content).expect("it is written");
        set_modified(path, time);
        fs_err::metadata(path).expect("it is there")
    };
    let first = write_at(&path, "one", time);
    assert!(unchanged(&first, &write_at(&path, "two", time)));

    for (case, now) in [
        ("size", write_at(&path, "three", time)),
        (
            "seconds",
            write_at(&path, "one", time + Duration::from_secs(1)),
        ),
        (
            "nanoseconds",
            write_at(&path, "one", time + Duration::from_nanos(100)),
        ),
        ("inode", write_at(&other, "one", time)),
    ] {
        assert!(!unchanged(&first, &now), "{case}");
    }
}

#[test]
fn a_write_through_a_symlink_replaces_the_target_and_keeps_the_link() {
    let folder = tempfile::tempdir().expect("a folder");
    let target = put(&folder, "no-tags.flac", "a.flac");
    let link = folder.path().join("link.flac");
    symlink(&target, &link).expect("it links");

    rewritten(&link).expect("it is written");

    assert!(
        fs_err::symlink_metadata(&link)
            .expect("it is there")
            .is_symlink()
    );
    assert_eq!(title(&target), ["New"]);
}

#[test]
fn a_write_keeps_the_mode_and_the_extended_attributes() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "no-tags.mp3", "a.mp3");
    fs_err::set_permissions(&path, PermissionsExt::from_mode(0o640)).expect("the mode is set");
    setxattr(&path, "user.aeri.test", b"kept", XattrFlags::empty()).expect("it is set");

    rewritten(&path).expect("it is written");

    let metadata = fs_err::metadata(&path).expect("it is there");
    assert_eq!(metadata.mode() & 0o7777, 0o640);
    let mut value = [0; 16];
    let length = getxattr(&path, "user.aeri.test", &mut value[..]).expect("it is there");
    assert_eq!(&value[..length], b"kept");
}

/// The kernel's form of an access ACL that also lets one other user read: a version, then
/// `(tag, permissions, id)` for the owner, that user, the group, the mask and everyone else.
#[cfg(target_os = "linux")]
#[test]
fn a_write_keeps_an_access_acl() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "no-tags.flac", "a.flac");
    let entry = |tag: u16, permissions: u16, id: u32| {
        [
            &tag.to_le_bytes()[..],
            &permissions.to_le_bytes(),
            &id.to_le_bytes(),
        ]
        .concat()
    };
    let acl = [
        2_u32.to_le_bytes().to_vec(),
        entry(0x01, 6, u32::MAX),
        entry(0x02, 4, 65534),
        entry(0x04, 4, u32::MAX),
        entry(0x10, 4, u32::MAX),
        entry(0x20, 0, u32::MAX),
    ]
    .concat();
    let name = "system.posix_acl_access";
    setxattr(&path, name, &acl, XattrFlags::empty()).expect("it is set");

    rewritten(&path).expect("it is written");

    let mut value = [0; 64];
    let length = getxattr(&path, name, &mut value[..]).expect("it is there");
    assert_eq!(&value[..length], acl);
}

#[test]
fn a_write_makes_a_new_file_and_a_hard_link_keeps_the_old_one() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "no-tags.flac", "a.flac");
    let link = folder.path().join("b.flac");
    fs_err::hard_link(&path, &link).expect("it links");
    let old = fs_err::metadata(&path).expect("it is there").ino();

    rewritten(&path).expect("it is written");

    assert_ne!(fs_err::metadata(&path).expect("it is there").ino(), old);
    assert_eq!(title(&path), ["New"]);
    assert_eq!(title(&link), [] as [String; 0]);
}

#[test]
fn a_folder_that_cannot_be_written_is_named_and_the_file_left_alone() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "no-tags.flac", "a.flac");
    let original = bytes(&path);
    let set_mode = |mode| {
        fs_err::set_permissions(folder.path(), PermissionsExt::from_mode(mode))
            .expect("the mode is set");
    };
    set_mode(0o500);

    let result = rewritten(&path);
    set_mode(0o700);

    let error = result.expect_err("it is refused");
    let expected = fs_err::canonicalize(folder.path()).expect("it is there");
    assert!(
        matches!(&error, WriteError::Io { path, .. } if *path == expected),
        "{error}"
    );
    assert!(bytes(&path) == original, "the file changed");
}

#[test]
fn a_read_only_file_is_named_and_left_with_no_copy() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = put(&folder, "no-tags.flac", "a.flac");
    fs_err::set_permissions(&path, PermissionsExt::from_mode(0o400)).expect("the mode is set");
    let original = bytes(&path);

    let error = rewritten(&path).expect_err("it is refused");

    assert!(
        matches!(&error, WriteError::Io { path: named, .. } if *named == path),
        "{error}"
    );
    assert!(bytes(&path) == original, "the file changed");
    assert_eq!(names(&folder), ["a.flac"]);
}

/// A name may be 255 bytes, and the copy's name is longer than the file's.
#[test]
fn a_file_with_the_longest_name_is_written() {
    let folder = tempfile::tempdir().expect("a folder");
    // `é` is two bytes, so a cut at any length lands inside one somewhere.
    let name = format!("{}.flac", "é".repeat(125));
    let path = put(&folder, "no-tags.flac", &name);

    rewritten(&path).expect("it is written");

    assert_eq!(title(&path), ["New"]);
    assert_eq!(names(&folder), [name]);
}

#[test]
fn a_copy_is_named_for_its_file_and_fits_the_filesystem() {
    assert_eq!(prefix(OsStr::new("a.flac")), ".a.flac.");
    for length in 236..=255 {
        let prefix = prefix(OsStr::new(&"é".repeat(length / 2)));
        assert!(prefix.len() + 6 + SUFFIX.len() <= 255, "{length}");
        assert!(prefix.len() >= 236.min(length), "{length}");
    }
}

#[test]
fn a_disk_that_cannot_empty_its_cache_gets_a_plain_flush() {
    let refused = Err(Errno::NOTSUP.into());
    let mut plain = 0;

    let flushed = or_plain(refused, || {
        plain += 1;
        Ok(())
    });

    assert!(flushed.is_ok(), "{flushed:?}");
    assert_eq!(plain, 1);
}

#[test]
fn a_flush_that_fails_is_not_tried_another_way() {
    let failed = Err(Errno::IO.into());

    let flushed = or_plain(failed, || panic!("a failed write may then look flushed"));

    assert_eq!(
        flushed.map_err(|error| Errno::from_io_error(&error)),
        Err(Some(Errno::IO))
    );
}

#[test]
fn a_flush_the_disk_refuses_is_reported() {
    // A pipe is on no disk, so there is nothing to flush it to.
    let (reader, _writer) = io::pipe().expect("a pipe is made");
    let pipe = fs_err::File::from_parts(OwnedFd::from(reader).into(), "pipe");

    assert!(flush(&pipe).is_err());
}
