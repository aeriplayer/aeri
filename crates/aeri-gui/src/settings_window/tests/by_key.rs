//! Each page of the settings window walked by Tab, and its settings changed with keys alone.

use aeri_player::Settings;
use gpui_kit::{TestAppContext, VisualTestContext};

use super::{Aeri, Key};
use crate::testing::{redraw, reported_focus, tab_to, tap, tree, walk_allowing};

fn press(cx: &mut VisualTestContext, keys: &[&str]) {
    for key in keys {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
}

/// The walk of the settings window. The library's list of pages is a tree that it gives no way
/// to name.
pub(super) fn walk_settings(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    walk_allowing(cx, &["Tree"])
}

/// Tabs to the list of pages and chooses `page` in it.
pub(super) fn choose_page(cx: &mut VisualTestContext, page: &str) {
    const PAGES: [&str; 4] = ["Playback", "Files", "Fallbacks", "Library"];
    // The list is one stop, on the page that is shown.
    for _ in 0..80 {
        press(cx, &["tab"]);
        if reported_focus(&tree(cx))["role"] == "TreeItem" {
            break;
        }
    }
    let at = |name: &str| PAGES.iter().position(|page| *page == name).expect("a page");
    let shown = at(reported_focus(&tree(cx))["label"].as_str().expect("named"));
    let wanted = at(page);
    for _ in shown..wanted {
        press(cx, &["down"]);
    }
    for _ in wanted..shown {
        press(cx, &["up"]);
    }
    press(cx, &["enter"]);
}

/// Replaces what the focused box holds with `text`.
fn retype(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_keystrokes(&crate::keys::spelled("secondary-a"));
    cx.simulate_input(text);
    redraw(cx);
}

fn names(stops: &[(String, String)]) -> Vec<&str> {
    stops.iter().map(|(_, name)| name.as_str()).collect()
}

/// A file in which nothing is at its default, so that every button that puts one back is on.
const CHANGED: &str = "[files]\nformat = \"{title}\"\n\
    [playback]\nfade_ms = 10\ncrossfade_seconds = 3\n\
    [fallbacks]\nartist = [\"composer\"]\nalbum = [\"venue\"]\n";

#[gpui_kit::test]
fn the_playback_page_is_walked_by_tab(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CHANGED));
    let cx = aeri.open();

    let stops = walk_settings(cx);

    for name in [
        "Fade length",
        "Put back Fade length to the default",
        "Crossfade",
        "Put back Crossfade to the default",
    ] {
        assert!(names(&stops).contains(&name), "{name:?} in {stops:?}");
    }
}

#[gpui_kit::test]
fn the_files_page_is_walked_by_tab(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CHANGED));
    let cx = aeri.open();
    choose_page(cx, "Files");

    let stops = walk_settings(cx);

    for name in [
        "Format for file names",
        "Put back Format for file names to the default",
    ] {
        assert!(names(&stops).contains(&name), "{name:?} in {stops:?}");
    }
}

#[gpui_kit::test]
fn the_fallbacks_page_is_walked_by_tab(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CHANGED));
    let cx = aeri.open();
    choose_page(cx, "Fallbacks");

    let stops = walk_settings(cx);

    for name in [
        "Name of fallback 1",
        "Fields of fallback 1",
        "Remove fallback 1",
        "Remove fallback 2",
        "Add a name",
        "Put back to the defaults",
    ] {
        assert!(names(&stops).contains(&name), "{name:?} in {stops:?}");
    }
}

#[gpui_kit::test]
fn what_is_wrong_in_a_box_is_part_of_its_name(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    tab_to(cx, "TextInput", "Crossfade");
    retype(cx, "99");

    assert_eq!(
        reported_focus(&tree(cx))["label"],
        "Crossfade: A whole number from 0 to 12"
    );

    choose_page(cx, "Files");
    tab_to(cx, "TextInput", "Format for file names");
    retype(cx, "{album");

    let named = reported_focus(&tree(cx))["label"].clone();
    let mistake = aeri.mistake(Key::FilesFormat).expect("a mistake");
    assert_eq!(named, format!("Format for file names: {mistake}"));

    choose_page(cx, "Fallbacks");
    tab_to(cx, "Button", "Add a name");
    tap(cx, "space");
    redraw(cx);
    cx.simulate_input("who");
    press(cx, &["tab"]);
    cx.simulate_input("a,,b");
    redraw(cx);

    assert_eq!(
        reported_focus(&tree(cx))["label"],
        "Fields of fallback 5: A field in the list is empty"
    );
    // A name's mistake is in the name of the box of the name, and not of its fields.
    retype(cx, "a");
    press(cx, &["shift-tab"]);
    retype(cx, "artist");

    assert_eq!(
        reported_focus(&tree(cx))["label"],
        "Name of fallback 5: This name is used twice"
    );
    press(cx, &["tab"]);
    assert_eq!(reported_focus(&tree(cx))["label"], "Fields of fallback 5");
}

#[gpui_kit::test]
fn the_playback_settings_are_changed_with_keys_alone(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    tab_to(cx, "TextInput", "Fade length");
    retype(cx, "90");
    aeri.until_file_has("fade_ms = 90");
    tab_to(cx, "TextInput", "Crossfade");
    press(cx, &["up", "up"]);
    aeri.until_file_has("crossfade_seconds = 2");
    tab_to(cx, "Button", "Put back Fade length to the default");
    tap(cx, "space");
    aeri.until_file_has("fade_ms = 120");
    tab_to(cx, "Button", "Put back Crossfade to the default");
    tap(cx, "enter");

    aeri.until_file_has("crossfade_seconds = 0");
}

#[gpui_kit::test]
fn the_files_setting_is_changed_with_keys_alone(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    choose_page(cx, "Files");

    tab_to(cx, "TextInput", "Format for file names");
    retype(cx, "{album}/{title}");
    press(cx, &["enter"]);
    aeri.until_file_has("{album}/{title}");
    tab_to(
        cx,
        "Button",
        "Put back Format for file names to the default",
    );
    tap(cx, "space");

    aeri.until_file_has(&Settings::default().files_format);
}

#[gpui_kit::test]
fn the_fallbacks_are_changed_with_keys_alone(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CHANGED));
    let cx = aeri.open();
    choose_page(cx, "Fallbacks");

    tab_to(cx, "Button", "Add a name");
    tap(cx, "space");
    redraw(cx);
    cx.simulate_input("who");
    press(cx, &["tab"]);
    cx.simulate_input("artist");
    press(cx, &["enter"]);
    aeri.until_file_has("who = [\"artist\"]");
    tab_to(cx, "TextInput", "Fields of fallback 1");
    retype(cx, "date");
    press(cx, &["enter"]);
    aeri.until_file_has("album = [\"date\"]");
    tab_to(cx, "Button", "Remove fallback 1");
    tap(cx, "space");
    aeri.until("the row is gone", || !aeri.file().contains("album = "));
    redraw(cx);
    tab_to(cx, "Button", "Put back to the defaults");
    tap(cx, "space");

    aeri.until("the defaults are back", || !aeri.file().contains("who = "));
}
