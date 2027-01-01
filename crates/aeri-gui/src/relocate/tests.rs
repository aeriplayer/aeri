//! The move or rename dialog in a headless window, over a real player and real files, which it
//! plans, checks and moves.

use std::cell::RefCell;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aeri_core::{Change, ChangeSet, FileChange, FileStamp, PlaybackState, Source};
use aeri_player::{EntryId, FilePlan, SettingsChange};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::WindowExt;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, WindowOptions, point, px,
};
use tokio::sync::oneshot;

use super::{NO_FOLDER, Relocate, destination, title};
use crate::actions::MoveOrRename;
use crate::models::Models;
use crate::testing::{
    Library, Rig, Rooted, bind_default_keys, button, click, click_id, labels, press, redraw,
    rig_with_library,
};
use crate::widget::Widget as _;
use crate::widgets::playlist::PlaylistView;

mod convert;

const SETTINGS: &str = r#"columns = [{ title = "Title", format = "{title}" }]"#;

const ROW: f32 = 22.0;

/// A file's path under the library folder, and its tags.
type File<'a> = (&'a str, &'a [(&'a str, &'a str)]);

/// An album of two tracks in a folder of its own.
const ALBUM: [File<'static>; 2] = [
    ("old/a.flac", &[("ALBUM", "Album"), ("TITLE", "One")]),
    ("old/b.flac", &[("ALBUM", "Album"), ("TITLE", "Two")]),
];

/// The playlist view over a playlist of `files`, whose dialog the player behind it answers.
fn harness<'a>(
    app: &'a TestAppContext,
    files: &[File<'_>],
) -> (Library, &'a mut VisualTestContext) {
    let library = library(files);
    let mut rig = rig_over(app, &library);
    rig.models.commands = rig.models.commands.clone().moving_files(&library.player);
    let cx = window_over(app, &rig);
    (library, cx)
}

/// A library of `files`, each a FLAC file with those tags, all in one playlist.
fn library(files: &[File<'_>]) -> Library {
    let copies: Vec<_> = files
        .iter()
        .map(|&(name, _)| (name, "no-tags.flac"))
        .collect();
    let library = Library::new(&copies);
    for &(name, tags) in files {
        if !tags.is_empty() {
            let changes = library.edit(&[name], tags);
            library.apply(&changes);
        }
    }
    let names: Vec<_> = files.iter().map(|&(name, _)| name).collect();
    library.hold(&names);
    library
}

/// The models of `library`, whose commands are recorded and not carried out.
fn rig_over(app: &TestAppContext, library: &Library) -> Rig {
    let state = library.player.subscribe().borrow().clone();
    let rig = rig_with_library(app, state, PlaybackState::Stopped, Vec::new());
    let snapshot = library.player.library().borrow().clone();
    app.update(|cx| {
        rig.library.update(cx, |library, _| *library = snapshot);
    });
    rig
}

thread_local! {
    /// The dialog opened last. Each test runs on a thread of its own.
    static DIALOG: RefCell<Option<Entity<Relocate>>> = const { RefCell::new(None) };
}

fn window_over<'a>(app: &'a TestAppContext, rig: &Rig) -> &'a mut VisualTestContext {
    window_over_models(app, &rig.models)
}

fn window_over_models<'a>(app: &'a TestAppContext, models: &Models) -> &'a mut VisualTestContext {
    bind_default_keys(app);
    let table: toml::Table = SETTINGS.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = models.clone();
    app.update(|cx| {
        cx.observe_new::<Relocate>(|_, _, cx| DIALOG.set(Some(cx.entity())))
            .detach();
    });
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| PlaylistView::new(settings, &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    cx
}

/// The middle of the row of the entry at `position`, under the column headers.
fn row(position: u8) -> Point<Pixels> {
    point(px(100.0), px(ROW * (f32::from(position) + 1.5)))
}

/// Selects the first `count` rows and opens the dialog on them.
fn open(cx: &mut VisualTestContext, count: u8) {
    click(cx, row(0));
    let shift = Modifiers {
        shift: true,
        ..Modifiers::none()
    };
    press(cx, row(count - 1), shift, 1);
    cx.dispatch_action(MoveOrRename);
    redraw(cx);
}

fn click_label(cx: &mut VisualTestContext, label: &'static str) {
    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label(label).bounds().center()
    });
    click(cx, at);
    redraw(cx);
}

fn type_text(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    redraw(cx);
}

/// Types `text` in place of what the focused box holds.
fn retype(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_keystrokes(&crate::keys::spelled("secondary-a"));
    cx.simulate_keystrokes("backspace");
    type_text(cx, text);
}

/// Types `folder` in the folder's box.
fn type_folder(cx: &mut VisualTestContext, folder: &Path) {
    let input = cx.read_entity(&dialog(), |dialog, _| dialog.folder.clone());
    cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
    retype(cx, folder.to_str().expect("UTF-8"));
}

fn dialog() -> Entity<Relocate> {
    DIALOG
        .with_borrow(Clone::clone)
        .expect("the dialog has been opened")
}

/// What the dialog says the first track would get, or what is wrong.
fn example(cx: &mut VisualTestContext) -> Option<String> {
    labels(cx).into_iter().find(|text| {
        text.starts_with("First track: ")
            || text.starts_with("Format: ")
            || text.starts_with("Give ")
            || text.starts_with("cannot ")
    })
}

fn first_track(path: &Path) -> String {
    format!("First track: {}", path.display())
}

/// Whether a destination row, its arrow and then `path`, is drawn.
fn moves_to(drawn: &[String], path: &Path) -> bool {
    let row = ["→".to_owned(), path.display().to_string()];
    drawn.windows(2).any(|texts| texts == row)
}

fn previewing(cx: &mut VisualTestContext) -> bool {
    labels(cx)
        .iter()
        .any(|text| text.starts_with("Preview ") && text.contains(" of "))
}

/// The entries of the only playlist, each with its file.
fn entries(library: &Library) -> Vec<(EntryId, PathBuf)> {
    let state = library.player.subscribe().borrow().clone();
    state.playlists[0]
        .entries()
        .iter()
        .map(|entry| {
            let Source::File(path) = &entry.track.source else {
                panic!("a file");
            };
            (entry.id, path.clone())
        })
        .collect()
}

#[gpui_kit::test]
fn the_menu_opens_the_dialog_on_the_selected_tracks(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    click(cx, row(0));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(1), secondary, 1);

    cx.simulate_mouse_down(row(1), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row(1), MouseButton::Right, Modifiers::none());
    redraw(cx);
    click_label(cx, "Move or rename…");

    assert!(labels(cx).contains(&"Move or rename 2 tracks".to_owned()));
}

#[gpui_kit::test]
fn nothing_opens_with_no_track_selected(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    click(cx, row(0));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(0), secondary, 1);

    cx.dispatch_action(MoveOrRename);
    redraw(cx);

    assert!(!cx.update(WindowExt::has_active_dialog));
}

#[test]
fn the_title_counts_the_tracks() {
    assert_eq!(title(1), "Move or rename 1 track");
    assert_eq!(title(3), "Move or rename 3 tracks");
}

#[gpui_kit::test]
fn the_example_follows_the_format_the_action_and_the_folder(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);

    open(cx, 2);
    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&library.path("old/One.flac")))
    );

    retype(cx, "New {album}/x {title}");
    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&library.path("old/x One.flac")))
    );

    click_label(cx, "Move");
    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&library.path("New Album/x One.flac")))
    );

    let elsewhere = library.directory.path().canonicalize().expect("there");
    type_folder(cx, &elsewhere);
    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&elsewhere.join("New Album/x One.flac")))
    );
}

#[gpui_kit::test]
fn a_mistake_in_the_format_is_shown_and_blocks_the_preview(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    open(cx, 2);

    retype(cx, "{title");

    let shown = example(cx).expect("something is said");
    assert!(
        shown.starts_with("Format: ") && shown.contains("never closed"),
        "{shown}"
    );
    click_id(cx, "preview-relocate");
    assert!(!previewing(cx));

    retype(cx, "{title}");

    click_id(cx, "preview-relocate");
    assert!(previewing(cx));
}

#[gpui_kit::test]
fn each_action_asks_for_what_it_takes(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    let asked = |cx: &mut VisualTestContext| {
        let drawn = labels(cx);
        (
            drawn.contains(&"Folder".to_owned()),
            drawn.contains(&NO_FOLDER.to_owned()),
        )
    };
    open(cx, 1);
    assert_eq!(asked(cx), (false, false));

    click_label(cx, "Move");
    assert_eq!(asked(cx), (true, true));

    click_label(cx, "Copy");
    assert_eq!(asked(cx), (true, false));
}

#[gpui_kit::test]
fn a_copy_needs_a_folder_and_a_folder_its_full_path(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    open(cx, 1);

    click_label(cx, "Copy");
    assert_eq!(example(cx).as_deref(), Some("Give the folder to copy to"));

    type_folder(cx, Path::new("Music"));
    assert_eq!(example(cx).as_deref(), Some("Give the folder's full path"));
    click_id(cx, "preview-relocate");
    assert!(!previewing(cx));
}

#[gpui_kit::test]
fn the_folder_dialog_fills_the_folder_in(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    open(cx, 1);
    click_label(cx, "Copy");
    let folder = library.directory.path().canonicalize().expect("there");

    click_id(cx, "choose-folder");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![folder.clone()])
    });
    redraw(cx);

    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&folder.join("Album/One.flac")))
    );
}

#[gpui_kit::test]
fn a_folder_dialog_that_is_canceled_changes_nothing(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    open(cx, 1);
    click_label(cx, "Move");

    click_id(cx, "choose-folder");
    cx.simulate_path_prompt_response(|_| None);
    redraw(cx);

    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&library.path("Album/One.flac")))
    );
}

#[gpui_kit::test]
fn a_chosen_folder_that_is_not_text_is_refused_until_another_is_typed(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    open(cx, 1);
    click_label(cx, "Move");

    click_id(cx, "choose-folder");
    cx.simulate_path_prompt_response(|_| {
        Some(vec![PathBuf::from(OsString::from_vec(b"/m/\xff".to_vec()))])
    });
    redraw(cx);

    assert_eq!(
        example(cx).as_deref(),
        Some("cannot use a folder whose name is not UTF-8")
    );

    type_folder(cx, Path::new("/m"));

    assert_eq!(
        example(cx),
        Some(first_track(Path::new("/m/Album/One.flac")))
    );
}

#[gpui_kit::test]
fn a_rename_reaches_the_preview_with_its_files(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    open(cx, 2);

    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    for name in ["old/One.flac", "old/Two.flac"] {
        assert!(moves_to(&drawn, &library.path(name)), "{drawn:?}");
    }
    assert!(!drawn.contains(&"removed, left empty".to_owned()));
}

#[gpui_kit::test]
fn a_move_reaches_the_preview_with_its_files_and_the_folders_to_be_removed(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    open(cx, 2);
    click_label(cx, "Move");

    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    for name in ["Album/One.flac", "Album/Two.flac"] {
        assert!(moves_to(&drawn, &library.path(name)), "{drawn:?}");
    }
    let removed = [
        library.path("old").display().to_string(),
        "removed, left empty".to_owned(),
    ];
    assert!(drawn.windows(2).any(|rows| rows == removed), "{drawn:?}");
}

#[gpui_kit::test]
fn a_copy_reaches_the_preview_with_its_files_and_removes_no_folder(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    open(cx, 2);
    click_label(cx, "Copy");
    let folder = library.directory.path().canonicalize().expect("there");
    type_folder(cx, &folder);

    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    for name in ["Album/One.flac", "Album/Two.flac"] {
        assert!(moves_to(&drawn, &folder.join(name)), "{drawn:?}");
    }
    assert!(!drawn.contains(&"removed, left empty".to_owned()));
}

#[gpui_kit::test]
fn a_file_the_check_refuses_reaches_the_preview_with_why(app: &TestAppContext) {
    let same: [File<'_>; 2] = [
        ("a.flac", &[("TITLE", "Same")]),
        ("b.flac", &[("TITLE", "Same")]),
    ];
    let (_library, cx) = harness(app, &same);
    open(cx, 2);

    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    assert!(
        drawn.contains(&"2 files cannot be renamed".to_owned()),
        "{drawn:?}"
    );
}

/// Previews the chosen kind of the two tracks, and checks what the preview calls it before and
/// after it is accepted.
fn preview_calls_it(cx: &mut VisualTestContext, title: &str, accept: &str, result: &str) {
    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    assert!(drawn.contains(&title.to_owned()), "{drawn:?}");
    assert_eq!(button(cx, "accept-preview").as_deref(), Some(accept));

    click_id(cx, "accept-preview");

    let drawn = labels(cx);
    assert!(drawn.contains(&result.to_owned()), "{drawn:?}");
}

#[gpui_kit::test]
fn the_preview_of_a_rename_says_rename(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    open(cx, 2);

    preview_calls_it(
        cx,
        "Preview rename of 2 files",
        "Rename 2 files",
        "2 files renamed",
    );
}

#[gpui_kit::test]
fn the_preview_of_a_move_says_move(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ALBUM);
    open(cx, 2);
    click_label(cx, "Move");

    preview_calls_it(
        cx,
        "Preview move of 2 files",
        "Move 2 files",
        "2 files moved",
    );
}

#[gpui_kit::test]
fn the_preview_of_a_copy_says_copy(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    open(cx, 2);
    click_label(cx, "Copy");
    let folder = library.directory.path().canonicalize().expect("there");
    type_folder(cx, &folder);

    preview_calls_it(
        cx,
        "Preview copy of 2 files",
        "Copy 2 files",
        "2 files copied",
    );
}

/// Two tracks, the second of which has no title to be named by.
const ONE_UNTITLED: [File<'static>; 2] = [
    ("a.flac", &[("TITLE", "One"), ("ALBUM", "Album")]),
    ("b.flac", &[("ALBUM", "Album")]),
];

#[gpui_kit::test]
fn a_file_with_no_destination_is_shown_with_why_and_blocks_until_left_out(app: &TestAppContext) {
    let (library, cx) = harness(app, &ONE_UNTITLED);
    open(cx, 2);

    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    let why = [
        library.path("b.flac").display().to_string(),
        "the format gives an empty file name; fill in the missing tags, or change the format"
            .to_owned(),
    ];
    assert!(drawn.windows(2).any(|rows| rows == why), "{drawn:?}");
    assert!(drawn.contains(&"1 file cannot be renamed".to_owned()));
    click_id(cx, "accept-preview");
    assert!(library.path("a.flac").exists());
    // Neither does Enter, which accepts a preview that nothing blocks.
    cx.simulate_keystrokes("enter");
    redraw(cx);
    assert!(library.path("a.flac").exists());

    click_id(cx, "leave-out");
    click_id(cx, "accept-preview");

    assert!(library.path("One.flac").exists());
    assert!(library.path("b.flac").exists());
}

#[gpui_kit::test]
fn with_no_destination_for_any_file_there_is_nothing_to_leave_out(app: &TestAppContext) {
    let (_library, cx) = harness(app, &ONE_UNTITLED[1..]);
    open(cx, 1);
    let shown = example(cx).expect("why");
    assert!(
        shown.starts_with("First track: the format gives"),
        "{shown}"
    );

    click_id(cx, "preview-relocate");
    let drawn = labels(cx);
    assert!(
        drawn.contains(&"No destination for 1 file".to_owned()),
        "{drawn:?}"
    );
    click_id(cx, "leave-out");

    assert!(labels(cx).contains(&"1 file cannot be renamed".to_owned()));
}

#[gpui_kit::test]
fn nothing_is_written_before_accepting_and_the_playlist_keeps_its_entries(app: &TestAppContext) {
    let (library, cx) = harness(app, &ALBUM);
    let before = entries(&library);
    open(cx, 2);
    click_label(cx, "Move");
    click_id(cx, "preview-relocate");

    assert!(library.path("old/a.flac").exists() && library.path("old/b.flac").exists());
    assert!(!library.path("Album").exists());
    assert_eq!(entries(&library), before);

    click_id(cx, "accept-preview");

    assert!(!library.path("old").exists());
    let after = entries(&library);
    let kept: Vec<_> = after.iter().map(|&(id, _)| id).collect();
    assert_eq!(kept, [before[0].0, before[1].0]);
    let paths: Vec<_> = after.into_iter().map(|(_, path)| path).collect();
    assert_eq!(
        paths,
        [
            library.path("Album/One.flac"),
            library.path("Album/Two.flac")
        ]
    );
}

#[gpui_kit::test]
fn with_every_file_already_in_place_there_is_nothing_to_preview(app: &TestAppContext) {
    let (library, cx) = harness(app, &[("One.flac", &[("TITLE", "One")])]);
    open(cx, 1);

    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&library.path("One.flac")))
    );
    assert!(labels(cx).contains(&"Every file is already there".to_owned()));
    click_id(cx, "preview-relocate");
    assert!(!previewing(cx));
}

#[gpui_kit::test]
fn a_track_the_library_lacks_is_named_and_blocks_the_preview(app: &TestAppContext) {
    let library = library(&ALBUM);
    let mut rig = rig_over(app, &library);
    app.update(|cx| {
        let none = crate::testing::snapshot(Vec::new());
        rig.library
            .update(cx, |library, _| *library = Arc::new(none));
    });
    rig.models.commands = rig.models.commands.clone().moving_files(&library.player);
    let cx = window_over(app, &rig);

    open(cx, 1);

    let drawn = labels(cx);
    let path = library.path("old/a.flac").display().to_string();
    assert!(drawn.iter().any(|text| text.contains(&path)), "{drawn:?}");
    click_id(cx, "preview-relocate");
    assert!(!previewing(cx));
}

/// The plan of a move of `from` to `to`.
fn plan_of(library: &Library, to: &str) -> FilePlan {
    let snapshot = library.player.library().borrow().clone();
    let format = Format::parse(to, &Fallbacks::default()).expect("a format");
    crate::testing::block_on(library.player.plan_files(
        snapshot,
        vec![library.path("old/a.flac")],
        aeri_player::FileAction::Rename,
        format,
    ))
    .expect("planned")
}

#[gpui_kit::test]
fn what_is_typed_while_a_plan_is_made_is_planned_after_it(app: &TestAppContext) {
    let library = library(&ALBUM);
    let mut rig = rig_over(app, &library);
    let (first, first_answer) = oneshot::channel();
    let (second, second_answer) = oneshot::channel();
    let asked = Rc::new(RefCell::new(Vec::new()));
    rig.models.commands = rig
        .models
        .commands
        .clone()
        .planning_when_told([first_answer, second_answer], Rc::clone(&asked));
    let cx = window_over(app, &rig);
    open(cx, 1);

    retype(cx, "xy");
    assert_eq!(asked.borrow().len(), 1);
    assert_eq!(example(cx), None);

    first.send(plan_of(&library, "stale")).expect("awaited");
    redraw(cx);
    assert_eq!(example(cx), None);
    second.send(plan_of(&library, "xy")).expect("awaited");
    redraw(cx);

    let wanted = Format::parse("xy", &Fallbacks::default()).expect("a format");
    assert_eq!(asked.borrow().len(), 2);
    assert_eq!(asked.borrow()[1], wanted);
    assert_eq!(
        example(cx).as_deref(),
        Some(&*first_track(&library.path("old/xy.flac")))
    );
}

#[gpui_kit::test]
fn a_player_that_is_gone_is_said(app: &TestAppContext) {
    let library = library(&ALBUM);
    // Its commands answer nothing, as a released player does.
    let rig = rig_over(app, &library);
    let cx = window_over(app, &rig);

    open(cx, 1);

    assert!(
        labels(cx).contains(&aeri_player::PlayerError::Stopped.to_string()),
        "{:?}",
        labels(cx)
    );
}

fn stamp() -> FileStamp {
    FileStamp {
        size: 1,
        modified: std::time::SystemTime::UNIX_EPOCH,
    }
}

fn folder_name(from: &str, to: &str) -> FileChange {
    FileChange::folder_name(from.into(), stamp(), to.into(), [PathBuf::from("/m/x")])
        .expect("another name")
}

#[test]
fn a_file_goes_along_with_the_new_name_of_the_deepest_folder_it_is_in() {
    let changes = ChangeSet::new([
        folder_name("/m/a", "/m/A"),
        folder_name("/m/a/b", "/m/A/B"),
        folder_name("/m/other", "/m/Other"),
    ])
    .expect("each path once");
    assert!(matches!(
        changes.files()[0].change(),
        Change::FolderName { .. }
    ));

    assert_eq!(
        destination(&changes, Path::new("/m/a/b/c.flac")),
        Path::new("/m/A/B/c.flac")
    );
    assert_eq!(
        destination(&changes, Path::new("/m/c.flac")),
        Path::new("/m/c.flac")
    );
}

#[test]
fn a_files_own_move_is_where_it_goes() {
    let moved =
        FileChange::moved("/m/a/c.flac".into(), stamp(), "/m/d.flac".into()).expect("another path");
    let changes = ChangeSet::new([folder_name("/m/a", "/m/A"), moved]).expect("each path once");

    assert_eq!(
        destination(&changes, Path::new("/m/a/c.flac")),
        Path::new("/m/d.flac")
    );
}

#[gpui_kit::test]
fn the_dialog_starts_with_the_format_saved_a_moment_ago(app: &TestAppContext) {
    // The player's threads answer, which the test scheduler does not run.
    app.executor().allow_parking();
    app.update(gpui_kit::init);
    let library = library(&ALBUM);
    let models = app.update(|cx| Models::new(library.player.clone(), cx));
    let cx = window_over_models(app, &models);
    let change = SettingsChange::FilesFormat("{title} of {album}".to_owned());

    // What the settings window does.
    cx.update(|_, cx| models.commands.change_setting(change, cx).detach());
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.read(|cx| models.settings.read(cx).running.files_format != "{title} of {album}") {
        cx.run_until_parked();
        assert!(Instant::now() < deadline, "the format never arrived");
        std::thread::yield_now();
    }
    redraw(cx);
    open(cx, 2);

    let shown = app.read(|cx| dialog().read(cx).format.read(cx).value().to_string());
    assert_eq!(shown, "{title} of {album}");
    models.commands.release();
}
