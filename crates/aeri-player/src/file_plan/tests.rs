use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::sync::Arc;
use std::time::SystemTime;

use aeri_core::{Change, Codec, FieldName, FileStamp, Source, Track};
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
