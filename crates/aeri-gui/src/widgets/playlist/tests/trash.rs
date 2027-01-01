//! `Move to Trash…` from the playlist view, over a real player and real files, whose Trash is a
//! folder beside the test's library.

use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::{PlaybackState, Source};
use aeri_layout::Keymap;
use aeri_player::EntryId;
use aeri_script::Fallbacks;
use gpui_kit::component::WindowExt;
use gpui_kit::{
    AppContext as _, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    WindowOptions, point, px,
};

use super::super::PlaylistView;
use crate::testing::{
    Library, Rig, Rooted, bind_default_keys, button, click, click_id, labels, pick_from_menu,
    press, redraw, rig_with_library,
};
use crate::widget::Widget as _;

const SETTINGS: &str = r#"columns = [{ title = "Title", format = "{title}" }]"#;

const ROW: f32 = 22.0;

/// How many presses of the arrow reach `Move to Trash…` in the menu of a row.
const IN_MENU: usize = 7;

/// An album in a folder of its own, and a folder whose other file is not in the playlist.
const FILES: [&str; 4] = [
    "album/a.flac",
    "album/b.flac",
    "mixed/c.flac",
    "mixed/d.flac",
];

/// A library of [`FILES`], all but the last of them in a playlist.
fn library() -> Library {
    let copies = FILES.map(|name| (name, "no-tags.flac"));
    let library = Library::new(&copies);
    library.hold(&FILES[..3]);
    library
}

/// The playlist view over the playlist of `library`, whose player plans, checks and writes.
fn window_over<'a>(
    app: &'a TestAppContext,
    library: &Library,
    keys: &str,
) -> (Rig, &'a mut VisualTestContext) {
    let state = library.player.subscribe().borrow().clone();
    let mut rig = rig_with_library(app, state, PlaybackState::Stopped, Vec::new());
    let snapshot = library.player.library().borrow().clone();
    app.update(|cx| {
        rig.library.update(cx, |library, _| *library = snapshot);
    });
    rig.models.commands = rig.models.commands.clone().moving_files(&library.player);
    bind_default_keys(app);
    if !keys.is_empty() {
        let keymap = Keymap::parse(keys, &crate::actions::ids(), &crate::keys::CONTEXTS)
            .expect("the keys parse");
        app.update(|cx| crate::keys::bind(&keymap, cx).expect("spelled right"));
    }
    let table: toml::Table = SETTINGS.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = rig.models.clone();
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| PlaylistView::new(settings, &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    (rig, cx)
}

/// The middle of the row of the entry at `position`, under the column headers.
fn row(position: u8) -> Point<Pixels> {
    point(px(100.0), px(ROW * (f32::from(position) + 1.5)))
}

/// Selects the rows from `first` to `last`.
fn select(cx: &mut VisualTestContext, first: u8, last: u8) {
    click(cx, row(first));
    if last != first {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        press(cx, row(last), shift, 1);
    }
}

/// Selects the rows and picks `Move to Trash…` from the menu of the last.
fn move_to_trash(cx: &mut VisualTestContext, first: u8, last: u8) {
    select(cx, first, last);
    pick_from_menu(cx, row(last), IN_MENU);
}

fn shown(library: &Library, name: &str) -> String {
    library.path(name).display().to_string()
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

fn all_there(library: &Library) -> bool {
    FILES.iter().all(|name| library.path(name).exists())
}

fn previewing(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

#[gpui_kit::test]
fn the_menu_previews_the_selected_files_folders_and_what_is_refused(app: &TestAppContext) {
    let library = library();
    library.make_read_only("mixed/c.flac");
    let (_rig, cx) = window_over(app, &library, "");

    move_to_trash(cx, 0, 2);

    let drawn = labels(cx);
    assert_eq!(
        drawn[0], "Preview move of 1 file and 1 folder to the Trash",
        "{drawn:?}"
    );
    for text in [
        &shown(&library, "album"),
        "Trash, with everything in it",
        "a.flac",
        "b.flac",
        &shown(&library, "mixed/c.flac"),
        "Trash",
        "its other files stay",
        "1 file cannot be moved to the Trash",
    ] {
        assert!(drawn.iter().any(|drawn| drawn == text), "{text}: {drawn:?}");
    }
    assert!(
        drawn.iter().any(|text| text.contains("read-only")),
        "{drawn:?}"
    );
    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Move 1 file and 1 folder to the Trash")
    );
    click_id(cx, "accept-preview");
    assert!(all_there(&library));
}

#[gpui_kit::test]
fn nothing_moves_before_accepting_and_canceling_moves_nothing(app: &TestAppContext) {
    let library = library();
    let (_rig, cx) = window_over(app, &library, "");

    move_to_trash(cx, 2, 2);

    assert_eq!(labels(cx)[0], "Preview move of 1 file to the Trash");
    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Move 1 file to the Trash")
    );
    assert!(all_there(&library));
    click_id(cx, "cancel-preview");
    assert!(!previewing(cx));
    assert!(all_there(&library));
}

#[gpui_kit::test]
fn accepting_moves_a_whole_folder_and_the_playlist_keeps_its_entries(app: &TestAppContext) {
    let library = library();
    let (_rig, cx) = window_over(app, &library, "");
    let before = entries(&library);

    move_to_trash(cx, 0, 1);

    assert_eq!(labels(cx)[0], "Preview move of 1 folder to the Trash");
    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Move 1 folder to the Trash")
    );
    click_id(cx, "accept-preview");
    let drawn = labels(cx);
    assert!(
        drawn.contains(&"1 folder moved to the Trash".to_owned()),
        "{drawn:?}"
    );
    assert!(!library.path("album").exists());
    assert!(
        library
            .directory
            .path()
            .join("library.db.trash/album/a.flac")
            .exists()
    );
    assert_eq!(entries(&library), before);
}

#[gpui_kit::test]
fn a_key_bound_to_the_action_previews_the_selection(app: &TestAppContext) {
    let library = library();
    let keys = "[[binding]]\nkey = \"f8\"\naction = \"move-to-trash\"\ncontext = \"playlist\"\n";
    let (_rig, cx) = window_over(app, &library, keys);
    select(cx, 2, 2);

    cx.simulate_keystrokes("f8");
    redraw(cx);

    assert_eq!(labels(cx)[0], "Preview move of 1 file to the Trash");
    assert!(all_there(&library));
}

#[gpui_kit::test]
fn a_track_the_library_lacks_is_said_and_nothing_is_previewed(app: &TestAppContext) {
    let library = library();
    let (rig, cx) = window_over(app, &library, "");
    cx.update(|_, cx| {
        let none = crate::testing::snapshot(Vec::new());
        rig.library
            .update(cx, |library, _| *library = Arc::new(none));
    });

    move_to_trash(cx, 2, 2);

    assert!(!previewing(cx));
    let error = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert!(
        error
            .as_ref()
            .is_some_and(|error| error.contains(&shown(&library, "mixed/c.flac"))),
        "{error:?}"
    );
}

#[gpui_kit::test]
fn nothing_selected_previews_nothing(app: &TestAppContext) {
    let library = library();
    let (_rig, cx) = window_over(app, &library, "");
    let below = row(6);
    cx.simulate_mouse_down(below, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::none());

    cx.dispatch_action(crate::actions::MoveToTrash);
    redraw(cx);

    assert!(!previewing(cx));
}
