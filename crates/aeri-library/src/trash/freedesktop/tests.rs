//! Each test has folders of its own for a home Trash and for other disks, and never touches the
//! tester's Trash.

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::time::Duration;

use proptest::prelude::*;
use tempfile::TempDir;

use super::*;
use crate::testing::another_disk;

const NOTHING: [OsString; 0] = [];

/// A music folder and a home Trash on one disk, and a second disk.
struct World {
    _directory: TempDir,
    root: PathBuf,
}

impl World {
    fn new() -> Self {
        let directory = TempDir::new().expect("a temporary folder");
        let root = fs_err::canonicalize(directory.path()).expect("it is there");
        fs_err::create_dir_all(root.join("music")).expect("made");
        fs_err::create_dir_all(root.join("usb/music")).expect("made");
        another_disk(&root.join("usb"), Duration::ZERO);
        Self {
            _directory: directory,
            root,
        }
    }

    fn home(&self) -> PathBuf {
        self.root.join("data/Trash")
    }

    fn file(&self, name: impl AsRef<Path>) -> PathBuf {
        let path = self.root.join(name);
        fs_err::write(&path, b"sound").expect("written");
        path
    }

    fn trash(&self, path: &Path) -> io::Result<()> {
        put(Some(&self.home()), path, &ZonedDateTime::now())
    }

    /// The disk's own Trash for this user.
    fn own(&self) -> PathBuf {
        self.root.join(format!("usb/.Trash-{}", getuid().as_raw()))
    }
}

/// The names in `folder`, in order. None where there is no folder.
fn names(folder: &Path) -> Vec<OsString> {
    let Ok(entries) = fs_err::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<OsString> = entries
        .map(|entry| entry.expect("readable").file_name())
        .collect();
    names.sort();
    names
}

/// The `Path` a record has, and its `DeletionDate`.
fn read_record(record: &Path) -> (String, String) {
    let record = fs_err::read_to_string(record).expect("a record");
    let mut lines = record.lines();
    assert_eq!(lines.next(), Some("[Trash Info]"), "{record}");
    let mut value = |key| {
        lines
            .next()
            .and_then(|line| line.strip_prefix(key))
            .unwrap_or_else(|| panic!("no {key} in {record}"))
            .to_owned()
    };
    (value("Path="), value("DeletionDate="))
}

fn unescaped(path: &str) -> Vec<u8> {
    let mut bytes = path.bytes();
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex = [
                bytes.next().expect("a digit"),
                bytes.next().expect("a digit"),
            ];
            let hex = std::str::from_utf8(&hex).expect("digits");
            out.push(u8::from_str_radix(hex, 16).expect("hexadecimal"));
        } else {
            out.push(byte);
        }
    }
    out
}

#[test]
fn a_record_has_the_escaped_path_and_the_local_time() {
    let now: ZonedDateTime = "2027-03-04T05:06:07.8-06:00[America/Chicago]"
        .parse()
        .expect("a time");
    let path = Path::new(OsStr::from_bytes(b"/m/a b/100%\n\xff\xc3\xa9#.flac"));

    assert_eq!(
        record(path, &now),
        "[Trash Info]\nPath=/m/a%20b/100%25%0A%FF%C3%A9%23.flac\n\
         DeletionDate=2027-03-04T05:06:07\n"
    );
}

proptest! {
    #[test]
    fn any_path_is_escaped_to_printable_text_that_gives_it_back(
        path in proptest::collection::vec(1_u8.., 0..80),
    ) {
        let text = escaped(&path);

        prop_assert!(text.bytes().all(|byte| byte.is_ascii_graphic()), "{text}");
        prop_assert_eq!(unescaped(&text), path);
    }

    #[test]
    fn a_name_in_the_trash_leaves_room_for_its_record(
        name in "[a-zé.]{1,300}",
        number in 1_u32..2000,
    ) {
        let taken = taken_name(OsStr::new(&name), number);

        prop_assert!(taken.len() + SUFFIX.len() <= NAME_MAX);
        prop_assert!(taken.to_str().is_some(), "a character was cut");
    }
}

#[test]
fn a_file_on_the_home_disk_goes_to_the_home_trash_with_a_record() {
    let world = World::new();
    let file = world.file("music/a b.flac");
    let now = || {
        ZonedDateTime::now()
            .strftime("%Y-%m-%dT%H:%M:%S")
            .to_string()
    };

    let before = now();
    world.trash(&file).expect("trashed");
    let after = now();

    assert!(!file.exists());
    assert_eq!(names(&world.home().join("files")), ["a b.flac"]);
    let (path, date) = read_record(&world.home().join("info/a b.flac.trashinfo"));
    assert_eq!(unescaped(&path), file.as_os_str().as_bytes());
    assert!(before <= date && date <= after, "{date}");
}

/// macOS takes no such name, so only Linux can try it on a disk.
#[cfg(target_os = "linux")]
#[test]
fn a_file_whose_name_is_not_utf_8_is_trashed_under_it() {
    let world = World::new();
    let name = OsStr::from_bytes(b"\xff.flac");
    let file = world.file(Path::new("music").join(name));

    world.trash(&file).expect("trashed");

    assert_eq!(names(&world.home().join("files")), [name]);
    let info = world
        .home()
        .join("info")
        .join(OsStr::from_bytes(b"\xff.flac.trashinfo"));
    assert_eq!(
        unescaped(&read_record(&info).0),
        file.as_os_str().as_bytes()
    );
}

#[test]
fn two_files_of_one_name_both_go() {
    let world = World::new();
    fs_err::create_dir(world.root.join("music/other")).expect("made");
    let first = world.file("music/a.flac");
    let second = world.file("music/other/a.flac");

    world.trash(&first).expect("trashed");
    world.trash(&second).expect("trashed");

    assert_eq!(names(&world.home().join("files")), ["a.2.flac", "a.flac"]);
    let (path, _) = read_record(&world.home().join("info/a.2.flac.trashinfo"));
    assert_eq!(unescaped(&path), second.as_os_str().as_bytes());
}

#[test]
fn a_file_left_without_a_record_is_not_replaced() {
    let world = World::new();
    fs_err::create_dir_all(world.home().join("files")).expect("made");
    let orphan = world.file("data/Trash/files/a.flac");
    let file = world.file("music/a.flac");

    world.trash(&file).expect("trashed");

    assert!(orphan.exists());
    assert_eq!(names(&world.home().join("info")), ["a.2.flac.trashinfo"]);
}

#[test]
fn a_file_with_the_longest_name_there_is_goes() {
    let world = World::new();
    let file = world.file(format!("music/{}.flac", "a".repeat(250)));

    world.trash(&file).expect("trashed");

    assert!(!file.exists());
}

#[test]
fn a_folder_goes_as_one_item() {
    let world = World::new();
    world.file("music/a.flac");

    world.trash(&world.root.join("music")).expect("trashed");

    assert!(world.home().join("files/music/a.flac").exists());
    assert_eq!(names(&world.home().join("info")), ["music.trashinfo"]);
}

#[test]
fn a_move_that_fails_leaves_the_path_and_no_record() {
    let world = World::new();
    let music = world.root.join("music");
    let file = world.file("music/a.flac");
    // No folder can be moved into itself.
    let home = music.join("Trash");

    let moved = put(Some(&home), &music, &ZonedDateTime::now());

    assert!(moved.is_err());
    assert!(file.exists());
    assert_eq!(names(&home.join("info")), NOTHING);
}

#[test]
fn a_file_on_another_disk_goes_to_that_disks_trash_with_the_way_from_its_top() {
    let world = World::new();
    let file = world.file("usb/music/a b.flac");

    check(Some(&world.home()), &file).expect("there is a Trash for it");
    assert!(!world.own().exists(), "looking makes nothing");
    world.trash(&file).expect("trashed");

    assert!(!file.exists() && !world.home().exists());
    assert_eq!(names(&world.own().join("files")), ["a b.flac"]);
    let (path, _) = read_record(&world.own().join("info/a b.flac.trashinfo"));
    assert_eq!(path, "music/a%20b.flac");
    let mode = fs_err::metadata(world.own()).expect("made").mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

/// A `.Trash` on the second disk with the given mode.
fn shared(world: &World, at: &str, mode: u32) -> PathBuf {
    let shared = world.root.join(at);
    fs_err::create_dir_all(&shared).expect("made");
    fs_err::set_permissions(&shared, std::fs::Permissions::from_mode(mode)).expect("set");
    shared
}

#[test]
fn a_disks_shared_trash_takes_the_file_in_the_users_folder() {
    let world = World::new();
    let shared = shared(&world, "usb/.Trash", 0o1777);
    let file = world.file("usb/music/a.flac");

    world.trash(&file).expect("trashed");

    let own = shared.join(getuid().as_raw().to_string());
    assert_eq!(names(&own.join("files")), ["a.flac"]);
    assert!(!world.own().exists());
}

#[test]
fn a_shared_trash_without_the_sticky_bit_is_not_used() {
    let world = World::new();
    let shared = shared(&world, "usb/.Trash", 0o777);
    let file = world.file("usb/music/a.flac");

    world.trash(&file).expect("trashed");

    assert_eq!(names(&shared), NOTHING);
    assert_eq!(names(&world.own().join("files")), ["a.flac"]);
}

#[test]
fn a_shared_trash_that_is_a_link_is_not_used() {
    let world = World::new();
    let target = shared(&world, "usb/elsewhere", 0o1777);
    symlink(&target, world.root.join("usb/.Trash")).expect("linked");
    let file = world.file("usb/music/a.flac");

    world.trash(&file).expect("trashed");

    assert_eq!(names(&target), NOTHING);
    assert_eq!(names(&world.own().join("files")), ["a.flac"]);
}

#[test]
fn a_users_folder_in_a_shared_trash_that_is_a_link_is_not_used() {
    let world = World::new();
    let shared = shared(&world, "usb/.Trash", 0o1777);
    let target = world.root.join("usb/elsewhere");
    fs_err::create_dir(&target).expect("made");
    symlink(&target, shared.join(getuid().as_raw().to_string())).expect("linked");
    let file = world.file("usb/music/a.flac");

    world.trash(&file).expect("trashed");

    assert_eq!(names(&target), NOTHING);
    assert_eq!(names(&world.own().join("files")), ["a.flac"]);
}

#[test]
fn a_disk_where_no_trash_can_be_made_refuses_the_file() {
    let world = World::new();
    // A file where the Trash has to be.
    fs_err::write(world.own(), b"").expect("written");
    let file = world.file("usb/music/a.flac");

    let looked = check(Some(&world.home()), &file);
    let moved = world.trash(&file);

    for refused in [looked, moved] {
        let error = refused.expect_err("there is no Trash").to_string();
        assert!(error.contains("no Trash can be made"), "{error}");
    }
    assert!(file.exists() && !world.home().exists());
}

#[test]
fn a_disks_own_trash_that_is_a_link_refuses_the_file() {
    let world = World::new();
    let target = world.root.join("usb/elsewhere");
    fs_err::create_dir(&target).expect("made");
    symlink(&target, world.own()).expect("linked");
    let file = world.file("usb/music/a.flac");

    let moved = world.trash(&file);

    assert!(moved.is_err() && file.exists());
    assert_eq!(names(&target), NOTHING);
}

#[test]
fn a_second_file_goes_to_a_disks_trash_that_is_there() {
    let world = World::new();
    let first = world.file("usb/music/a.flac");
    let second = world.file("usb/music/b.flac");

    world.trash(&first).expect("trashed");
    world.trash(&second).expect("trashed");

    assert_eq!(names(&world.own().join("files")), ["a.flac", "b.flac"]);
}

fn set_mode(path: &Path, mode: u32) {
    fs_err::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("set");
}

#[test]
fn a_disk_that_takes_no_new_folder_is_said_to_have_no_trash() {
    let world = World::new();
    let file = world.file("usb/music/a.flac");
    set_mode(&world.root.join("usb"), 0o500);

    let looked = check(Some(&world.home()), &file);
    set_mode(&world.root.join("usb"), 0o700);

    assert!(looked.is_err(), "{looked:?}");
}

#[test]
fn a_record_that_cannot_be_made_leaves_the_file() {
    let world = World::new();
    let info = world.home().join("info");
    fs_err::create_dir_all(&info).expect("made");
    set_mode(&info, 0o500);
    let file = world.file("music/a.flac");

    let moved = world.trash(&file);
    set_mode(&info, 0o700);

    assert!(moved.is_err() && file.exists());
}

#[test]
fn a_taken_name_gets_its_number_before_a_short_extension() {
    let taken = |name: &str, number| taken_name(OsStr::new(name), number);
    let short = format!("x.{}", "e".repeat(31));
    let long = format!("x.{}", "e".repeat(32));

    assert_eq!(taken(".hidden", 2), ".hidden.2");
    assert_eq!(taken(&short, 2), *format!("x.2.{}", "e".repeat(31)));
    assert_eq!(taken(&long, 2), *format!("{long}.2"));
}

#[test]
fn a_name_too_long_for_its_record_is_cut_between_characters() {
    let flac = format!("{}.flac", "a".repeat(300));

    assert_eq!(
        taken_name(OsStr::new(&flac), 2).len(),
        NAME_MAX - SUFFIX.len()
    );
    assert_eq!(
        taken_name(OsStr::new(&"é".repeat(200)), 1),
        *"é".repeat(122)
    );
}

#[test]
fn the_home_trash_is_in_the_data_folder_of_the_xdg_specification() {
    let path = |text: &str| Some(PathBuf::from(text));

    assert_eq!(home_trash(path("/d"), path("/h")), path("/d/Trash"));
    assert_eq!(
        home_trash(path("d"), path("/h")),
        path("/h/.local/share/Trash")
    );
    assert_eq!(home_trash(None, path("/h")), path("/h/.local/share/Trash"));
    assert_eq!(home_trash(None, None), None);
}
