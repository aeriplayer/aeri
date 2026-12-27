use std::ffi::OsString;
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
fn a_move_uses_the_outermost_library_folder() {
    let snapshot = library(&["/m/in", "/m"], &[("/m/in/a.flac", "A", "T")]);

    assert_eq!(
        moves(&planned(&snapshot, &IN_LIBRARY)),
        [("/m/in/a.flac", "/m/A/T.flac")]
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
fn a_folder_that_differs_only_in_case_or_form_keeps_its_name() {
    let snapshot = library(
        &["/m"],
        &[
            // Stays where it is.
            ("/m/nails/T.flac", "Nails", "T"),
            // Takes its new name inside the folder.
            ("/m/Mo\u{308}l/a.flac", "M\u{f6}l", "U"),
            // Does not hold the others up.
            ("/m/in/a.flac", "A", "V"),
            // Already as the format says.
            ("/m/A/W.flac", "A", "W"),
        ],
    );

    let plan = planned(&snapshot, &IN_LIBRARY);

    assert_eq!(
        moves(&plan),
        [
            ("/m/Mo\u{308}l/a.flac", "/m/Mo\u{308}l/U.flac"),
            ("/m/in/a.flac", "/m/A/V.flac"),
        ]
    );
    let kept: Vec<_> = plan.kept_folders.iter().map(|path| path.to_str()).collect();
    assert_eq!(
        kept,
        [Some("/m/nails/T.flac"), Some("/m/Mo\u{308}l/a.flac")]
    );
}

#[test]
fn only_the_leading_folders_a_file_is_in_keep_their_names() {
    let snapshot = library(&["/m"], &[("/m/nails/old/a.flac", "Nails", "T")]);
    let format = Format::parse("{artist}/Old/{title}", &Fallbacks::default()).expect("a format");
    let other = Format::parse("X/{artist}/{title}", &Fallbacks::default()).expect("a format");
    let path = PathBuf::from("/m/nails/old/a.flac");

    for (format, to) in [
        (format, "/m/nails/old/T.flac"),
        (other, "/m/X/Nails/T.flac"),
    ] {
        let plan = plan(&snapshot, vec![path.clone()], &IN_LIBRARY, &format)
            .expect("nothing to resolve")
            .expect("the track is there");

        assert_eq!(moves(&plan), [("/m/nails/old/a.flac", to)]);
    }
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
    assert!(plan.kept_folders.is_empty());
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
    use super::*;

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
    fn a_companion_of_an_exfat_disk_is_left_to_the_system() {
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
}
