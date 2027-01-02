use std::ffi::{OsStr, OsString};
use std::fs::Permissions;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::SystemTime;

use aeri_core::{Change, Codec, FieldName, FileStamp, FolderNote, Source, Track};
use aeri_script::Fallbacks;

use super::*;

const STAMP: FileStamp = FileStamp {
    size: 1,
    modified: SystemTime::UNIX_EPOCH,
};

/// A library of `folders` holding a track for each path, with its `ARTIST` and `TITLE`.
fn library(folders: &[&str], tracks: &[(&str, &str, &str)]) -> Snapshot {
    let tracks = tracks
        .iter()
        .map(|(path, artist, title)| {
            let mut track = Track::new(Source::File(path.into()));
            track.properties.codec = Some(Codec::Flac);
            track.tags = [("ARTIST", artist), ("TITLE", title)]
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(*value)))
                .collect();
            (Arc::new(track), Some(STAMP))
        })
        .collect();
    Snapshot::from_stamped_tracks(tracks).with_folders(folders.iter().map(PathBuf::from).collect())
}

/// Plans `action` on every track, naming each `{artist}/{title}`.
fn planned(snapshot: &Snapshot, action: &FileAction) -> FilePlan {
    let format = Format::parse("{artist}/{title}", &Fallbacks::default()).expect("a format");
    let paths = snapshot
        .tracks()
        .iter()
        .filter_map(|track| track.source.file().map(Path::to_owned))
        .collect();
    plan(snapshot, paths, action, &format)
        .expect("the folder resolves")
        .expect("every track is in the snapshot")
}

fn moves(plan: &FilePlan) -> Vec<(&str, &str)> {
    plan.changes
        .files()
        .iter()
        .map(|file| {
            let Change::Move { to } = file.change() else {
                panic!("{file:?} is not a move");
            };
            (
                file.path().to_str().expect("UTF-8"),
                to.to_str().expect("UTF-8"),
            )
        })
        .collect()
}

const IN_LIBRARY: FileAction = FileAction::Move { to: None };

#[test]
fn a_rename_keeps_the_folder_and_a_move_starts_at_the_library_folder() {
    let snapshot = library(&["/m"], &[("/m/in/a.flac", "A", "T")]);

    assert_eq!(
        moves(&planned(&snapshot, &FileAction::Rename)),
        [("/m/in/a.flac", "/m/in/T.flac")]
    );
    assert_eq!(
        moves(&planned(&snapshot, &IN_LIBRARY)),
        [("/m/in/a.flac", "/m/A/T.flac")]
    );
}

#[test]
fn a_move_uses_the_library_folder_the_file_is_in() {
    let snapshot = library(&["/m", "/m2"], &[("/m2/in/a.flac", "A", "T")]);

    assert_eq!(
        moves(&planned(&snapshot, &IN_LIBRARY)),
        [("/m2/in/a.flac", "/m2/A/T.flac")]
    );
}

#[test]
fn a_move_to_a_given_folder_takes_files_from_anywhere() {
    let snapshot = library(&[], &[("/elsewhere/a.flac", "A", "T")]);
    let to = FileAction::Move {
        to: Some("/new".into()),
    };

    assert_eq!(
        moves(&planned(&snapshot, &to)),
        [("/elsewhere/a.flac", "/new/A/T.flac")]
    );
}

#[test]
fn a_file_outside_every_library_folder_needs_a_folder() {
    let snapshot = library(&["/m"], &[("/music/a.flac", "A", "T")]);

    let plan = planned(&snapshot, &IN_LIBRARY);

    assert!(plan.changes.is_empty());
    assert_eq!(
        *plan.unplaced,
        [Unplaced {
            path: "/music/a.flac".into(),
            reason: PlaceError::OutsideLibrary
        }]
    );
}

#[test]
fn every_track_with_an_empty_name_is_named_and_the_rest_are_planned() {
    let snapshot = library(
        &["/m"],
        &[
            ("/m/a.flac", "", "T"),
            ("/m/b.flac", "A", ""),
            ("/m/c.flac", "A", "C"),
        ],
    );

    let plan = planned(&snapshot, &IN_LIBRARY);

    assert_eq!(moves(&plan), [("/m/c.flac", "/m/A/C.flac")]);
    let unplaced: Vec<_> = plan
        .unplaced
        .iter()
        .map(|one| (one.path.to_str(), one.reason))
        .collect();
    assert_eq!(
        unplaced,
        [
            (Some("/m/a.flac"), PlaceError::Empty(EmptyName::Folder)),
            (Some("/m/b.flac"), PlaceError::Empty(EmptyName::File)),
        ]
    );
}

#[test]
fn a_rename_needs_no_folder_names() {
    let snapshot = library(&[], &[("/x/a.flac", "", "T")]);

    let plan = planned(&snapshot, &FileAction::Rename);

    assert_eq!(moves(&plan), [("/x/a.flac", "/x/T.flac")]);
    assert!(plan.unplaced.is_empty());
}

#[test]
fn a_file_the_library_has_not_read_cannot_be_planned() {
    let snapshot = library(&["/m"], &[]);
    let format = Format::parse("{title}", &Fallbacks::default()).expect("a format");

    let error = plan(
        &snapshot,
        vec!["/m/a.flac".into()],
        &FileAction::Rename,
        &format,
    )
    .expect("nothing to resolve")
    .expect_err("no such track");

    assert_eq!(*error.paths, [PathBuf::from("/m/a.flac")]);
}

/// A folder that is a link stands for every folder the disk spells another way.
#[test]
fn a_destination_is_shown_as_the_disk_has_its_folders() {
    let directory = tempfile::tempdir().expect("a directory");
    let root = fs_err::canonicalize(directory.path()).expect("it exists");
    fs_err::create_dir(root.join("real")).expect("the folder");
    fs_err::os::unix::fs::symlink(root.join("real"), root.join("A")).expect("the link");
    let folder = root.to_str().expect("UTF-8");
    let track = format!("{folder}/a.flac");
    let snapshot = library(&[folder], &[(&track, "A", "T")]);

    let plan = planned(&snapshot, &IN_LIBRARY);

    let to = format!("{folder}/real/T.flac");
    assert_eq!(moves(&plan), [(track.as_str(), to.as_str())]);
    assert_eq!(plan.changes.folders(), []);
}

#[test]
fn a_folder_whose_name_is_not_text_is_not_taken_for_another() {
    let path = PathBuf::from(OsString::from_vec(b"/m/\xff/a.flac".to_vec()));
    let mut track = Track::new(Source::File(path.clone()));
    track.properties.codec = Some(Codec::Flac);
    let snapshot = Snapshot::from_stamped_tracks(vec![(Arc::new(track), Some(STAMP))])
        .with_folders(vec!["/m".into()]);
    let format = Format::parse("new/{filename}", &Fallbacks::default()).expect("a format");

    let plan = plan(&snapshot, vec![path], &IN_LIBRARY, &format)
        .expect("nothing to resolve")
        .expect("the track is there");

    let [file] = plan.changes.files() else {
        panic!("{:?}", plan.changes);
    };
    assert_eq!(
        file.change(),
        &Change::Move {
            to: "/m/new/a.flac".into()
        }
    );
}

mod folders {
    use aeri_core::KeepReason;

    use super::*;
    use crate::folder_case::{one_folder_on_disk, same_name};

    /// A library folder on the disk, holding what [`Disk::put`] writes.
    struct Disk {
        _directory: tempfile::TempDir,
        root: PathBuf,
    }

    impl Disk {
        fn with(files: &[&str]) -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            let root = fs_err::canonicalize(directory.path()).expect("it exists");
            let disk = Self {
                _directory: directory,
                root,
            };
            for file in files {
                disk.put(file);
            }
            disk
        }

        fn put(&self, file: &str) {
            let path = self.root.join(file);
            fs_err::create_dir_all(path.parent().expect("a folder")).expect("the folder");
            fs_err::write(path, "x").expect("the file");
        }

        fn path(&self, file: &str) -> PathBuf {
            self.root.join(file)
        }

        /// The library of this folder, with a track for each file and its `ARTIST`.
        fn library(&self, tracks: &[(&str, &str)]) -> Snapshot {
            let tracks: Vec<_> = tracks
                .iter()
                .map(|(file, artist)| {
                    let path = self.path(file);
                    let title = path.file_stem().and_then(OsStr::to_str).expect("a name");
                    (
                        path.to_str().expect("UTF-8").to_owned(),
                        *artist,
                        title.to_owned(),
                    )
                })
                .collect();
            let tracks: Vec<_> = tracks
                .iter()
                .map(|(path, artist, title)| (path.as_str(), *artist, title.as_str()))
                .collect();
            library(&[self.root.to_str().expect("UTF-8")], &tracks)
        }

        /// Each move of `plan`, as paths within the folder.
        fn moves(&self, plan: &ChangeSet) -> Vec<(String, String)> {
            let within = |path: &Path| {
                let path = path.strip_prefix(&self.root).unwrap_or(path);
                path.to_str().expect("UTF-8").to_owned()
            };
            plan.files()
                .iter()
                .map(|file| {
                    let Change::Move { to } = file.change() else {
                        panic!("{file:?} is not a move");
                    };
                    (within(file.path()), within(to))
                })
                .collect()
        }

        fn folders(&self, plan: &ChangeSet) -> Vec<FolderNote> {
            plan.folders()
                .iter()
                .map(|note| match note {
                    FolderNote::Emptied(path) => {
                        FolderNote::Emptied(path.strip_prefix(&self.root).expect("in it").into())
                    }
                    FolderNote::OthersStay(path) => {
                        FolderNote::OthersStay(path.strip_prefix(&self.root).expect("in it").into())
                    }
                    FolderNote::KeepsName(path, reason) => FolderNote::KeepsName(
                        path.strip_prefix(&self.root).expect("in it").into(),
                        *reason,
                    ),
                })
                .collect()
        }
    }

    /// Moves every track of `snapshot` in its library folder, naming each by `format`.
    fn moved(snapshot: &Snapshot, format: &str) -> ChangeSet {
        let format = Format::parse(format, &Fallbacks::default()).expect("a format");
        let paths = snapshot
            .tracks()
            .iter()
            .filter_map(|track| track.source.file().map(Path::to_owned))
            .collect();
        plan(snapshot, paths, &IN_LIBRARY, &format)
            .expect("the folders resolve")
            .expect("every track is in the snapshot")
            .changes
    }

    fn pairs<const N: usize>(pairs: [(&str, &str); N]) -> Vec<(String, String)> {
        pairs.map(|(from, to)| (from.into(), to.into())).to_vec()
    }

    fn emptied(path: &str) -> FolderNote {
        FolderNote::Emptied(path.into())
    }

    fn stay(path: &str) -> FolderNote {
        FolderNote::OthersStay(path.into())
    }

    #[test]
    fn one_track_leaves_the_other_files_and_the_plan_says_so() {
        let disk = Disk::with(&["old/a.flac", "old/b.flac", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), [stay("old")]);
    }

    #[test]
    fn a_whole_folder_takes_its_other_files_and_is_left_empty() {
        let disk = Disk::with(&[
            "old/a.flac",
            "old/b.flac",
            "old/cover.jpg",
            "old/Scans/1.png",
            "old/.DS_Store",
        ]);
        let snapshot = disk.library(&[("old/a.flac", "A"), ("old/b.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("old/Scans/1.png", "A/Scans/1.png"),
                ("old/a.flac", "A/a.flac"),
                ("old/b.flac", "A/b.flac"),
                ("old/cover.jpg", "A/cover.jpg"),
            ])
        );
        assert_eq!(disk.folders(&plan), [emptied("old"), emptied("old/Scans")]);
    }

    #[test]
    fn an_audio_file_the_library_does_not_have_keeps_the_others() {
        let disk = Disk::with(&["old/a.flac", "old/new.mp3", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), [stay("old")]);
    }

    #[test]
    fn discs_in_subfolders_keep_their_albums_cover() {
        let disk = Disk::with(&["old/CD1/a.flac", "old/CD2/b.flac", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/CD1/a.flac", "CD1"), ("old/CD2/b.flac", "CD2")]);

        let plan = moved(&snapshot, "Album/{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("old/CD1/a.flac", "Album/CD1/a.flac"),
                ("old/CD2/b.flac", "Album/CD2/b.flac"),
                ("old/cover.jpg", "Album/cover.jpg"),
            ])
        );
        assert_eq!(
            disk.folders(&plan),
            [emptied("old"), emptied("old/CD1"), emptied("old/CD2")]
        );
    }

    #[test]
    fn a_renamed_subfolder_keeps_the_album_cover_behind() {
        let disk = Disk::with(&["old/CD1/a.flac", "old/CD1/log.txt", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/CD1/a.flac", "Disc 1")]);

        let plan = moved(&snapshot, "Album/{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("old/CD1/a.flac", "Album/Disc 1/a.flac"),
                ("old/CD1/log.txt", "Album/Disc 1/log.txt"),
            ])
        );
        assert_eq!(disk.folders(&plan), [emptied("old/CD1"), stay("old")]);
    }

    #[test]
    fn outside_every_library_folder_only_the_chosen_file_moves() {
        let disk = Disk::with(&["in/keep", "downloads/a.flac", "downloads/cover.jpg"]);
        let inside = disk.path("in");
        let file = disk.path("downloads/a.flac");
        let file = file.to_str().expect("UTF-8");
        let snapshot = library(&[inside.to_str().expect("UTF-8")], &[(file, "A", "a")]);
        let to = FileAction::Move { to: Some(inside) };
        let format = Format::parse("{artist}/{title}", &Fallbacks::default()).expect("a format");

        let plan = plan(&snapshot, vec![file.into()], &to, &format)
            .expect("the folders resolve")
            .expect("the track is there")
            .changes;

        assert_eq!(
            disk.moves(&plan),
            pairs([("downloads/a.flac", "in/A/a.flac")])
        );
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_library_folder_keeps_its_own_other_files_and_stays() {
        let disk = Disk::with(&["a.flac", "notes.txt"]);
        let snapshot = disk.library(&[("a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(disk.moves(&plan), pairs([("a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn emptied_folders_are_listed_up_to_the_library_folder() {
        let disk = Disk::with(&["x/y/old/a.flac", "x/other.txt"]);
        fs_err::create_dir(disk.path("x/y/old/empty")).expect("the folder");
        let snapshot = disk.library(&[("x/y/old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(
            disk.folders(&plan),
            [
                emptied("x/y"),
                emptied("x/y/old"),
                emptied("x/y/old/empty"),
                stay("x"),
            ]
        );
    }

    #[test]
    fn a_companion_goes_with_its_file_and_has_no_line() {
        let disk = Disk::with(&["old/a.flac", "old/._a.flac", "old/c.jpg", "old/._c.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([("old/a.flac", "A/a.flac"), ("old/c.jpg", "A/c.jpg")])
        );
        assert_eq!(disk.folders(&plan), [emptied("old")]);
    }

    #[test]
    fn a_folder_inside_a_read_only_one_is_not_emptied() {
        let disk = Disk::with(&["old/a.flac", "old/Scans/sub/q.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);
        let scans = disk.path("old/Scans");
        let mode = |mode| {
            fs_err::set_permissions(&scans, Permissions::from_mode(mode)).expect("the mode is set");
        };
        mode(0o555);

        let plan = moved(&snapshot, "{artist}/{title}");

        mode(0o755);
        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("old/Scans/sub/q.jpg", "A/Scans/sub/q.jpg"),
                ("old/a.flac", "A/a.flac"),
            ])
        );
        assert_eq!(disk.folders(&plan), []);
    }

    // The Finder's file has to be removed first, which the folder does not allow.
    #[test]
    fn a_read_only_folder_with_the_finders_file_is_not_emptied() {
        let disk = Disk::with(&["old/a.flac", "old/Scans/.DS_Store"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);
        let scans = disk.path("old/Scans");
        let mode = |mode| {
            fs_err::set_permissions(&scans, Permissions::from_mode(mode)).expect("the mode is set");
        };
        mode(0o555);

        let plan = moved(&snapshot, "{artist}/{title}");

        mode(0o755);
        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_companion_with_its_place_taken_keeps_its_folder() {
        let disk = Disk::with(&["old/a.flac", "old/._a.flac", "A/._a.flac"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_companion_in_the_way_of_none_holds_nothing_back() {
        let disk = Disk::with(&["old/a.flac", "A/._a.flac"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(disk.folders(&plan), [emptied("old")]);
    }

    #[test]
    fn a_move_to_a_folder_above_takes_the_other_files_up() {
        let disk = Disk::with(&["A/old/a.flac", "A/old/cover.jpg"]);
        let snapshot = disk.library(&[("A/old/a.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("A/old/a.flac", "A/a.flac"),
                ("A/old/cover.jpg", "A/cover.jpg")
            ])
        );
        assert_eq!(disk.folders(&plan), [emptied("A/old")]);
    }

    #[test]
    fn a_move_into_a_subfolder_leaves_what_is_already_there() {
        let disk = Disk::with(&["A/a.flac", "A/cover.jpg", "A/new/scan.png"]);
        let snapshot = disk.library(&[("A/a.flac", "new")]);

        let plan = moved(&snapshot, "A/{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("A/a.flac", "A/new/a.flac"),
                ("A/cover.jpg", "A/new/cover.jpg")
            ])
        );
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_track_whose_name_says_no_audio_keeps_the_others() {
        let disk = Disk::with(&["old/a.flac", "old/song", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A"), ("old/song", "A")]);
        let format = Format::parse("{artist}/{title}", &Fallbacks::default()).expect("a format");

        let plan = plan(
            &snapshot,
            vec![disk.path("old/a.flac")],
            &IN_LIBRARY,
            &format,
        )
        .expect("the folders resolve")
        .expect("the track is there")
        .changes;

        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), [stay("old")]);
    }

    #[test]
    fn a_missing_track_in_a_missing_folder_holds_nothing_back() {
        let disk = Disk::with(&["old/a.flac", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A"), ("old/gone/b.flac", "A")]);

        let plan = moved(&snapshot, "{artist}/{title}");

        assert_eq!(
            disk.moves(&plan),
            pairs([
                ("old/a.flac", "A/a.flac"),
                ("old/cover.jpg", "A/cover.jpg"),
                ("old/gone/b.flac", "A/b.flac"),
            ])
        );
        assert_eq!(disk.folders(&plan), [emptied("old")]);
    }

    #[test]
    fn a_folder_that_cannot_be_listed_keeps_the_others() {
        let disk = Disk::with(&["old/a.flac", "old/cover.jpg", "old/shut/x"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);
        let shut = disk.path("old/shut");
        let mode = |mode| {
            fs_err::set_permissions(&shut, Permissions::from_mode(mode)).expect("the mode is set");
        };
        mode(0o000);

        let plan = moved(&snapshot, "{artist}/{title}");

        mode(0o700);
        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "A/a.flac")]));
        assert_eq!(disk.folders(&plan), [stay("old")]);
    }

    #[test]
    fn a_copy_takes_only_the_chosen_tracks_and_leaves_the_folders_alone() {
        let disk = Disk::with(&["keep", "old/a.flac", "old/b.flac", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A"), ("old/b.flac", "A")]);
        let to = FileAction::Copy {
            to: disk.path("keep-copies"),
        };
        let format = Format::parse("{artist}/{title}", &Fallbacks::default()).expect("a format");
        let paths = vec![disk.path("old/a.flac"), disk.path("old/b.flac")];

        let changes = plan(&snapshot, paths, &to, &format)
            .expect("the folders resolve")
            .expect("the tracks are there")
            .changes;

        assert_eq!(
            disk.copies(&changes),
            pairs([
                ("old/a.flac", "keep-copies/A/a.flac"),
                ("old/b.flac", "keep-copies/A/b.flac"),
            ])
        );
        assert_eq!(changes.folders(), []);
        assert_eq!(changes.staying(), []);
        let rest = leave_out(&snapshot, &changes, vec![disk.path("old/a.flac")]);
        assert_eq!(
            disk.copies(&rest),
            pairs([("old/b.flac", "keep-copies/A/b.flac")])
        );
    }

    #[test]
    fn a_rename_takes_nothing_along() {
        let disk = Disk::with(&["old/a.flac", "old/cover.jpg"]);
        let snapshot = disk.library(&[("old/a.flac", "A")]);
        let format = Format::parse("{artist}", &Fallbacks::default()).expect("a format");

        let plan = plan(
            &snapshot,
            vec![disk.path("old/a.flac")],
            &FileAction::Rename,
            &format,
        )
        .expect("nothing to resolve")
        .expect("the track is there")
        .changes;

        assert_eq!(disk.moves(&plan), pairs([("old/a.flac", "old/A.flac")]));
        assert_eq!(disk.folders(&plan), []);
    }

    /// A disk that ignores case and Unicode form, whatever this one does.
    fn ignoring_case(_: &Path, one: &OsStr, other: &OsStr) -> bool {
        same_name(one, other)
    }

    /// Plans the move of `paths` within their library folder, on a disk that ignores case.
    fn respelled(snapshot: &Snapshot, paths: &[PathBuf], format: &str) -> ChangeSet {
        let format = Format::parse(format, &Fallbacks::default()).expect("a format");
        plan_on(
            snapshot,
            paths.to_vec(),
            &IN_LIBRARY,
            &format,
            &ignoring_case,
        )
        .expect("the folders resolve")
        .expect("every track is in the snapshot")
        .changes
    }

    impl Disk {
        /// Each change of `plan` as paths within the folder, a folder's name ending in `/`.
        fn changes(&self, plan: &ChangeSet) -> Vec<(String, String)> {
            let within = |path: &Path| {
                let path = path.strip_prefix(&self.root).unwrap_or(path);
                path.to_str().expect("UTF-8").to_owned()
            };
            plan.files()
                .iter()
                .map(|file| match file.change() {
                    Change::Move { to } => (within(file.path()), within(to)),
                    Change::FolderName { to, .. } => (within(file.path()) + "/", within(to) + "/"),
                    Change::Tags(_)
                    | Change::Copy { .. }
                    | Change::CopyUnchanged { .. }
                    | Change::Convert { .. }
                    | Change::Trash
                    | Change::TrashFolder { .. } => {
                        panic!("{file:?} is not a move")
                    }
                })
                .collect()
        }

        /// Each copy of `plan` as paths within the folder.
        fn copies(&self, plan: &ChangeSet) -> Vec<(String, String)> {
            let within = |path: &Path| {
                let path = path.strip_prefix(&self.root).unwrap_or(path);
                path.to_str().expect("UTF-8").to_owned()
            };
            plan.files()
                .iter()
                .map(|file| match file.change() {
                    Change::Copy { to } => (within(file.path()), within(to)),
                    _ => panic!("{file:?} is not a copy"),
                })
                .collect()
        }

        fn paths(&self, files: &[&str]) -> Vec<PathBuf> {
            files.iter().map(|file| self.path(file)).collect()
        }
    }

    fn keeps(path: &str, reason: KeepReason) -> FolderNote {
        FolderNote::KeepsName(path.into(), reason)
    }

    fn tracks_of(plan: &ChangeSet) -> Vec<PathBuf> {
        plan.files()
            .iter()
            .filter_map(|file| match file.change() {
                Change::FolderName { tracks, .. } => Some(tracks.to_vec()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    #[test]
    fn a_folder_whose_audio_all_moves_takes_the_new_spelling_as_one_change() {
        let disk = Disk::with(&["nails/a.flac", "nails/b.flac", "nails/cover.jpg"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails"), ("nails/b.flac", "Nails")]);
        let all = disk.paths(&["nails/a.flac", "nails/b.flac"]);

        let plan = respelled(&snapshot, &all, "{artist}/{title}");

        assert_eq!(disk.changes(&plan), pairs([("nails/", "Nails/")]));
        assert_eq!(tracks_of(&plan), all);
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_file_that_also_takes_another_name_moves_under_the_new_folder() {
        let disk = Disk::with(&["nails/a.flac"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails")]);

        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac"]),
            "{artist}/{title} x",
        );

        assert_eq!(
            disk.changes(&plan),
            pairs([("nails/", "Nails/"), ("nails/a.flac", "Nails/a x.flac")])
        );
    }

    #[test]
    fn a_folder_inside_one_that_changes_changes_too() {
        let disk = Disk::with(&["nails/old/a.flac"]);
        let snapshot = disk.library(&[("nails/old/a.flac", "Nails")]);

        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/old/a.flac"]),
            "{artist}/Old/{title}",
        );

        assert_eq!(
            disk.changes(&plan),
            pairs([("nails/", "Nails/"), ("nails/old/", "Nails/Old/")])
        );
    }

    #[test]
    fn a_folder_with_audio_that_does_not_move_keeps_its_name_and_the_others_move() {
        for other in ["nails/b.flac", "nails/deeper/b.mp3"] {
            for in_library in [true, false] {
                let disk = Disk::with(&["nails/a.flac", other, "in/c.flac"]);
                let mut tracks = vec![("nails/a.flac", "Nails"), ("in/c.flac", "C")];
                if in_library {
                    tracks.push((other, "Nails"));
                }
                let snapshot = disk.library(&tracks);
                let chosen = disk.paths(&["nails/a.flac", "in/c.flac"]);

                let plan = respelled(&snapshot, &chosen, "{artist}/{title}");

                assert_eq!(disk.changes(&plan), pairs([("in/c.flac", "C/c.flac")]));
                assert!(
                    disk.folders(&plan)
                        .contains(&keeps("nails", KeepReason::NotAllMove)),
                    "{other} {in_library}: {plan:?}"
                );
            }
        }
    }

    #[test]
    fn a_folder_whose_tracks_disagree_on_the_spelling_keeps_its_name() {
        let disk = Disk::with(&["nails/a.flac", "nails/b.flac"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails"), ("nails/b.flac", "NAILS")]);

        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac", "nails/b.flac"]),
            "{artist}/{title}",
        );

        assert_eq!(disk.changes(&plan), []);
        assert_eq!(disk.folders(&plan), [keeps("nails", KeepReason::Disagree)]);
    }

    #[test]
    fn a_track_that_moves_elsewhere_has_no_say_in_the_folders_spelling() {
        let disk = Disk::with(&["nails/a.flac", "nails/b.flac"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails"), ("nails/b.flac", "Other")]);

        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac", "nails/b.flac"]),
            "{artist}/{title}",
        );

        assert_eq!(
            disk.changes(&plan),
            pairs([("nails/", "Nails/"), ("nails/b.flac", "Other/b.flac")])
        );
    }

    #[test]
    fn a_library_folder_and_a_folder_outside_every_one_keep_their_names() {
        let disk = Disk::with(&["lib/a.flac", "out/a.flac", "lib/out/b.flac"]);
        let library_folder = disk.path("lib");
        for (to, folder) in [(disk.root.clone(), "lib"), (disk.path("out"), "out/lib")] {
            fs_err::create_dir_all(disk.path(folder)).expect("the folder");
            let snapshot = Snapshot::from_stamped_tracks(
                disk.library(&[("lib/a.flac", "A")])
                    .tracks()
                    .iter()
                    .map(|track| (Arc::clone(track), Some(STAMP)))
                    .collect(),
            )
            .with_folders(vec![library_folder.clone()]);
            let format = Format::parse("Lib/{title}", &Fallbacks::default()).expect("a format");

            let plan = plan_on(
                &snapshot,
                vec![disk.path("lib/a.flac")],
                &FileAction::Move { to: Some(to) },
                &format,
                &ignoring_case,
            )
            .expect("the folders resolve")
            .expect("the track is there")
            .changes;

            assert!(
                disk.folders(&plan)
                    .contains(&keeps(folder, KeepReason::NotInALibrary)),
                "{plan:?}"
            );
        }
    }

    #[test]
    fn leaving_out_a_track_that_only_the_folders_change_names_keeps_the_folders_name() {
        let disk = Disk::with(&["nails/a.flac", "nails/b.flac"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails"), ("nails/b.flac", "Nails")]);
        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac", "nails/b.flac"]),
            "{artist}/{title} x",
        );

        let rest = leave_out(&snapshot, &plan, vec![disk.path("nails/b.flac")]);

        assert_eq!(
            disk.changes(&rest),
            pairs([("nails/a.flac", "nails/a x.flac")])
        );
        assert_eq!(
            disk.folders(&rest),
            [keeps("nails", KeepReason::NotAllMove)]
        );
    }

    #[test]
    fn a_renamed_folder_and_those_in_it_have_no_line_saying_their_files_stay() {
        // `b` leaves the folder `c`, so what is left there does not follow it.
        let files = [
            "nails/a/a.flac",
            "nails/c/b.flac",
            "nails/c/c.flac",
            "nails/cover.jpg",
            "nails/c/log.txt",
        ];
        let disk = Disk::with(&files);
        let tracks = [files[0], files[1], files[2]];
        let snapshot = disk.library(&tracks.map(|file| (file, "Nails")));

        let plan = respelled(&snapshot, &disk.paths(&tracks), "{artist}/{title}/{title}");

        assert!(tracks_of(&plan).contains(&disk.path("nails/a/a.flac")));
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_folders_change_can_be_left_out_and_its_files_still_move_within_it() {
        let disk = Disk::with(&["nails/a.flac", "nails/b.flac"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails"), ("nails/b.flac", "Nails")]);
        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac", "nails/b.flac"]),
            "{artist}/{title} x",
        );

        let rest = leave_out(&snapshot, &plan, vec![disk.path("nails")]);

        assert_eq!(
            disk.changes(&rest),
            pairs([
                ("nails/a.flac", "nails/a x.flac"),
                ("nails/b.flac", "nails/b x.flac")
            ])
        );
        assert_eq!(disk.folders(&rest), []);
    }

    #[test]
    fn leaving_out_an_unrelated_file_keeps_the_folders_change_and_the_reasons() {
        let disk = Disk::with(&["nails/a.flac", "kept/b.flac", "kept/c.flac", "x.flac"]);
        let snapshot = disk.library(&[
            ("nails/a.flac", "Nails"),
            ("kept/b.flac", "Kept"),
            ("x.flac", "X"),
        ]);
        let chosen = disk.paths(&["nails/a.flac", "kept/b.flac", "x.flac"]);
        let plan = respelled(&snapshot, &chosen, "{artist}/{title}");

        let rest = leave_out(&snapshot, &plan, vec![disk.path("x.flac")]);

        assert_eq!(disk.changes(&rest), pairs([("nails/", "Nails/")]));
        assert_eq!(disk.folders(&rest), [keeps("kept", KeepReason::NotAllMove)]);
    }

    #[test]
    fn folders_the_moves_would_make_under_two_spellings_are_one() {
        let disk = Disk::with(&["a.flac", "b.flac"]);
        let snapshot = disk.library(&[("a.flac", "Nails"), ("b.flac", "NAILS")]);
        let both = disk.paths(&["a.flac", "b.flac"]);

        let plan = respelled(&snapshot, &both, "{artist}/{title}");

        assert_eq!(
            disk.changes(&plan),
            pairs([("a.flac", "Nails/a.flac"), ("b.flac", "Nails/b.flac")])
        );
        let format = Format::parse("{artist}/{title}", &Fallbacks::default()).expect("a format");
        let two = plan_on(&snapshot, both, &IN_LIBRARY, &format, &|_, _, _| false)
            .expect("the folders resolve")
            .expect("every track is in the snapshot");
        assert_eq!(
            disk.changes(&two.changes),
            pairs([("a.flac", "Nails/a.flac"), ("b.flac", "NAILS/b.flac")])
        );
    }

    #[test]
    fn a_folder_that_is_there_is_spelled_as_the_disk_has_it_wherever_the_file_comes_from() {
        let disk = Disk::with(&["a.flac", "Nails/b.flac"]);
        let snapshot = disk.library(&[("a.flac", "NAILS")]);

        let plan = respelled(&snapshot, &disk.paths(&["a.flac"]), "{artist}/{title}");

        assert_eq!(disk.changes(&plan), pairs([("a.flac", "Nails/a.flac")]));
        assert_eq!(
            disk.folders(&plan),
            [keeps("Nails", KeepReason::NotAllMove)]
        );
    }

    #[test]
    fn a_folder_holding_one_that_cannot_be_listed_keeps_its_name() {
        let disk = Disk::with(&["nails/a.flac", "nails/shut/notes.txt"]);
        let snapshot = disk.library(&[("nails/a.flac", "Nails")]);
        let mode = |mode| {
            fs_err::set_permissions(disk.path("nails/shut"), Permissions::from_mode(mode))
                .expect("the mode");
        };
        mode(0o000);

        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac"]),
            "{artist}/{title}",
        );

        mode(0o700);
        assert_eq!(disk.changes(&plan), []);
        assert_eq!(
            disk.folders(&plan),
            [keeps("nails", KeepReason::NotAllMove)]
        );
    }

    #[test]
    fn a_link_spelled_another_way_is_not_taken_for_the_folder_it_leads_to() {
        let disk = Disk::with(&["a.flac", "real/notes.txt"]);
        fs_err::os::unix::fs::symlink(disk.path("real"), disk.path("nails")).expect("the link");
        let snapshot = disk.library(&[("a.flac", "Nails")]);

        let plan = respelled(&snapshot, &disk.paths(&["a.flac"]), "{artist}/{title}");

        assert_eq!(disk.changes(&plan), pairs([("a.flac", "real/a.flac")]));
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_new_folder_inside_a_respelled_one_takes_one_spelling_without_a_note() {
        let disk = Disk::with(&["nails/a.flac", "nails/b.flac"]);
        let snapshot = disk.library(&[("nails/a.flac", "CD"), ("nails/b.flac", "cd")]);

        let plan = respelled(
            &snapshot,
            &disk.paths(&["nails/a.flac", "nails/b.flac"]),
            "Nails/{artist}/{title}",
        );

        assert_eq!(
            disk.changes(&plan),
            pairs([
                ("nails/", "Nails/"),
                ("nails/a.flac", "Nails/CD/a.flac"),
                ("nails/b.flac", "Nails/CD/b.flac")
            ])
        );
        assert_eq!(disk.folders(&plan), []);
    }

    #[test]
    fn a_disk_says_whether_two_spellings_are_one_folder() {
        let disk = Disk::with(&[]);
        let (lower, upper) = (OsStr::new("x"), OsStr::new("X"));
        fs_err::create_dir(disk.path("x")).expect("the folder");
        // Fails where the two are one name.
        let ignores = fs_err::create_dir(disk.path("X")).is_err();

        assert_eq!(one_folder_on_disk(&disk.root, lower, upper), ignores);
        assert_eq!(
            one_folder_on_disk(&disk.path("x/new"), lower, upper),
            ignores
        );
        assert!(!one_folder_on_disk(&disk.root, lower, OsStr::new("y")));
    }

    /// A hard link stands for the other spelling on a disk that keeps them apart.
    #[test]
    fn folders_not_there_yet_are_compared_as_the_disk_above_them_does() {
        let disk = Disk::with(&["abc"]);
        let _there = fs_err::hard_link(disk.path("abc"), disk.path("ABC"));
        let (lower, upper) = (OsStr::new("x"), OsStr::new("X"));

        assert!(one_folder_on_disk(&disk.root, lower, upper));
        assert!(one_folder_on_disk(&disk.path("new/newer"), lower, upper));
        assert!(!one_folder_on_disk(&disk.root, lower, OsStr::new("y")));
        assert!(one_folder_on_disk(
            &disk.root,
            OsStr::new("abc"),
            OsStr::new("ABC")
        ));
    }
}
