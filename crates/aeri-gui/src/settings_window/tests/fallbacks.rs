//! The page that edits the fallback table.

use aeri_player::{FakeSink, Fallbacks, Player, Settings};
use gpui_kit::{ElementId, Focusable as _, TestAppContext, VisualTestContext};
use std::num::NonZeroUsize;

use super::{Aeri, click_label, shows};
use crate::testing::{click, redraw};

/// A file with comments, spellings and an order of its own, to see that they stay.
const CONFIG: &str = "\
[fallbacks]
# who made it
Artist = [\"AlbumArtist\", 'composer'] # mine
album = [\"venue\"]
";

fn open_page<'a>(aeri: &Aeri<'a>) -> &'a mut VisualTestContext {
    let cx = aeri.open();
    click_label(cx, "Fallbacks");
    cx
}

/// Which box of a row.
#[derive(Clone, Copy)]
enum Cell {
    Name,
    Chain,
}

/// The rows, as the name and the fields each shows.
fn rows(aeri: &Aeri<'_>) -> Vec<(String, String)> {
    let view = aeri.view().expect("the settings are open");
    aeri.app.update(|cx| view.read(cx).rows_shown(cx))
}

/// The row that shows `name`.
fn row(aeri: &Aeri<'_>, name: &str) -> usize {
    let at = rows(aeri).iter().position(|(shown, _)| shown == name);
    at.unwrap_or_else(|| panic!("no row shows {name:?}: {:?}", rows(aeri)))
}

/// Replaces what a box holds with `text`, by typing.
fn type_cell(aeri: &Aeri<'_>, cx: &mut VisualTestContext, at: usize, cell: Cell, text: &str) {
    let view = aeri.view().expect("the settings are open");
    cx.update(|window, cx| {
        let (name, chain) = view.read(cx).row_inputs(at).expect("a row with boxes");
        let input = match cell {
            Cell::Name => name,
            Cell::Chain => chain,
        };
        input.focus_handle(cx).focus(window, cx);
    });
    redraw(cx);
    cx.simulate_keystrokes(&crate::keys::spelled("secondary-a"));
    if text.is_empty() {
        cx.simulate_keystrokes("backspace");
    } else {
        cx.simulate_input(text);
    }
    redraw(cx);
}

fn enter(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("enter");
    redraw(cx);
}

fn click_element(cx: &mut VisualTestContext, id: impl Into<ElementId>) {
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    });
    click(cx, at);
    redraw(cx);
}

fn defaults() -> std::collections::BTreeMap<String, Vec<String>> {
    Fallbacks::defaults().entries().collect()
}

#[gpui_kit::test]
fn an_entry_is_added_changed_and_removed_and_the_others_stay_as_written(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);

    click_element(cx, "add-fallback");
    let new = rows(&aeri).len() - 1;
    type_cell(&aeri, cx, new, Cell::Name, "title");
    type_cell(&aeri, cx, new, Cell::Chain, "filename");
    enter(cx);
    aeri.until_file_has("title = [\"filename\"]");

    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "venue, label");
    enter(cx);
    aeri.until_file_has("album = [\"venue\", \"label\"]");

    click_element(cx, ("remove-fallback", row(&aeri, "album")));
    aeri.until("the entry is gone", || !aeri.file().contains("album ="));
    let file = aeri.file();
    assert!(
        file.starts_with(
            "[fallbacks]\n# who made it\nArtist = [\"AlbumArtist\", 'composer'] # mine\n"
        ),
        "{file}"
    );
}

#[gpui_kit::test]
fn each_mistake_is_shown_and_leaves_the_file_as_it_was(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    let album = row(&aeri, "album");

    for (cell, typed, said) in [
        (Cell::Name, "", "A fallback needs a name"),
        (Cell::Name, "ARTIST", "This name is used twice"),
        (Cell::Chain, "venue,, label", "A field in the list is empty"),
        (Cell::Chain, "venue,", "A field in the list is empty"),
    ] {
        type_cell(&aeri, cx, album, cell, typed);
        enter(cx);
        assert!(shows(cx, said), "{typed:?}: {said}");
        assert_eq!(aeri.file(), CONFIG, "{typed:?}");
        type_cell(&aeri, cx, album, Cell::Name, "album");
        type_cell(&aeri, cx, album, Cell::Chain, "venue");
        enter(cx);
    }
}

#[gpui_kit::test]
fn a_row_with_a_mistake_does_not_hold_back_the_others(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);

    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Name, "");
    type_cell(&aeri, cx, row(&aeri, "Artist"), Cell::Chain, "composer");
    enter(cx);

    aeri.until_file_has("Artist = ['composer'] # mine");
    assert!(aeri.file().contains("album = [\"venue\"]"), "as it was");
}

#[gpui_kit::test]
fn a_new_row_with_nothing_in_it_is_not_a_mistake(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);

    click_element(cx, "add-fallback");

    assert!(!shows(cx, "A fallback needs a name"));
}

#[gpui_kit::test]
fn putting_back_the_defaults_gives_the_default_table(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);

    click_element(cx, "default-fallbacks");

    let settings = &aeri.models.settings;
    aeri.until("the file has the defaults", || {
        app.read(|cx| settings.read(cx).saved.fallbacks == defaults())
    });
    assert_eq!(rows(&aeri).len(), defaults().len());
    assert_eq!(Settings::default().fallbacks, defaults());
}

#[gpui_kit::test]
fn removing_every_row_turns_every_fallback_off(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);

    click_element(cx, ("remove-fallback", 0_usize));
    click_element(cx, ("remove-fallback", 0_usize));

    aeri.until("no entry is left", || {
        aeri.file().trim_end() == "[fallbacks]"
    });
    assert_eq!(rows(&aeri).len(), 0);
}

#[gpui_kit::test]
fn a_change_waits_for_a_restart_which_a_new_player_makes(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    assert!(shows(cx, "take effect the next time aeri starts"));
    assert!(!shows(cx, "waiting"));
    let before = aeri.models.fallbacks.clone();

    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "label");
    enter(cx);
    aeri.until("the page says a change waits", || {
        redraw(cx);
        shows(cx, "Changes are waiting")
    });

    let settings = &aeri.models.settings;
    app.read(|cx| {
        let state = settings.read(cx);
        assert_eq!(state.running.fallbacks["album"], ["venue"]);
    });
    assert_eq!(
        aeri.models.fallbacks, before,
        "what columns are parsed with"
    );
    let other = tempfile::tempdir().expect("a directory");
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let player = Player::with_fake_sink_and_settings(
        sink,
        7,
        &other.path().join("library.db"),
        &aeri.settings,
    )
    .expect("the player opens");
    let mut wanted = Fallbacks::default();
    wanted.insert("artist", &["albumartist", "composer"]);
    wanted.insert("album", &["label"]);
    assert_eq!(player.fallbacks(), wanted);
}

#[gpui_kit::test]
fn a_row_that_cannot_be_written_back_is_shown_and_cannot_be_edited(app: &TestAppContext) {
    let config =
        "[fallbacks]\n\"a,b\" = [\"c\"]\nd = [\"e,f\"]\ng = [\" h \"]\nalbum = [\"venue\"]\n";
    let aeri = Aeri::over(app, Some(config));
    let cx = open_page(&aeri);
    let view = aeri.view().expect("open");
    let locked = |name: &str| {
        let at = row(&aeri, name);
        app.read(|cx| view.read(cx).row_inputs(at).is_none())
    };

    assert!(locked("d"));
    assert!(locked("g"));
    assert!(!locked("a,b"), "a comma in a name splits nothing");
    assert!(shows(cx, "e,f"));
    assert!(shows(cx, "edit it in config.toml"));

    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "label");
    enter(cx);
    aeri.until_file_has("album = [\"label\"]");
    assert_eq!(aeri.file(), config.replace("venue", "label"));
}

#[gpui_kit::test]
fn closing_the_window_saves_the_row_being_typed(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "label");

    assert!(cx.simulate_close());

    aeri.until_file_has("album = [\"label\"]");
}

#[gpui_kit::test]
fn an_outside_edit_of_the_table_shows_and_is_not_saved_over(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    // Saved first, so that the reload made on opening is over.
    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "label");
    enter(cx);
    aeri.until_file_has("album = [\"label\"]");
    let edited = aeri.file().replace("label", "outside");
    fs_err::write(&aeri.settings, &edited).expect("written");

    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "mine");
    enter(cx);

    aeri.until("the file's rows show", || {
        redraw(cx);
        rows(&aeri)[row(&aeri, "album")].1 == "outside"
    });
    assert_eq!(aeri.file(), edited);
    let notice = aeri.notice().expect("it says so");
    assert!(notice.contains("changed outside aeri"), "{notice}");
}

#[gpui_kit::test]
fn a_removal_that_fails_to_save_puts_the_row_back(app: &TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    let directory = aeri.settings.parent().expect("a directory");
    let allow = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        fs_err::set_permissions(directory, permissions).expect("set");
    };
    allow(0o500);

    click_element(cx, ("remove-fallback", row(&aeri, "album")));

    aeri.until("the row is back", || {
        redraw(cx);
        aeri.notice().is_some() && rows(&aeri).len() == 2
    });
    allow(0o700);
    assert_eq!(aeri.file(), CONFIG);
}

#[gpui_kit::test]
fn a_new_name_is_typed_at_once_and_cannot_take_one_the_file_still_has(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    // Left empty, so the file still has `album`.
    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Name, "");

    click_element(cx, "add-fallback");
    cx.simulate_input("Album");
    enter(cx);

    assert!(shows(cx, "This name is used twice"));
    assert_eq!(aeri.file(), CONFIG);
}

#[gpui_kit::test]
fn a_change_that_fails_to_save_stays_and_is_saved_when_asked_again(app: &TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    let directory = aeri.settings.parent().expect("a directory");
    let allow = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        fs_err::set_permissions(directory, permissions).expect("set");
    };
    allow(0o500);
    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Chain, "label");
    enter(cx);
    aeri.until("the failure shows", || aeri.notice().is_some());
    redraw(cx);
    assert_eq!(rows(&aeri)[row(&aeri, "album")].1, "label");
    allow(0o700);

    enter(cx);

    aeri.until_file_has("album = [\"label\"]");
}

#[gpui_kit::test]
fn a_control_character_locks_its_row(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some("[fallbacks]\nd = [\"e\\tf\"]\n"));
    let cx = open_page(&aeri);

    assert!(shows(cx, "e\\tf"));
    let view = aeri.view().expect("open");
    assert!(app.read(|cx| view.read(cx).row_inputs(0).is_none()));
}

#[gpui_kit::test]
fn the_defaults_can_be_put_back_only_when_something_differs(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = open_page(&aeri);
    assert!(!super::enabled(cx, "default-fallbacks"));

    type_cell(&aeri, cx, row(&aeri, "title"), Cell::Name, "");

    assert!(super::enabled(cx, "default-fallbacks"));
}

#[gpui_kit::test]
fn a_file_that_is_not_valid_leaves_the_table_as_it_is(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    cx.deactivate_window();
    let broken = "[fallbacks]\n\"\" = []\n";
    fs_err::write(&aeri.settings, broken).expect("written");
    cx.update(|window, _| window.activate_window());
    aeri.until("the problem shows", || {
        redraw(cx);
        shows(cx, "config.toml:2:")
    });

    click_element(cx, "add-fallback");
    click_element(cx, ("remove-fallback", 0_usize));
    click_element(cx, "default-fallbacks");

    assert_eq!(rows(&aeri).len(), 2);
    assert_eq!(aeri.file(), broken);
}

#[gpui_kit::test]
fn the_table_is_found_by_a_name_in_it(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = aeri.open();

    click_label(cx, "Search...");
    cx.simulate_input("venue");
    redraw(cx);

    // The search turns to the page that matches; `find` fails when the button is not there.
    assert!(super::enabled(cx, "add-fallback"));
}

#[gpui_kit::test]
fn a_name_is_free_as_soon_as_its_row_is_renamed(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    let album = row(&aeri, "album");
    type_cell(&aeri, cx, album, Cell::Name, "");
    click_element(cx, "add-fallback");
    cx.simulate_input("album");

    type_cell(&aeri, cx, album, Cell::Name, "disc");
    enter(cx);

    aeri.until_file_has("disc = [\"venue\"]");
    aeri.until_file_has("album = []");
}

#[gpui_kit::test]
fn rows_that_were_never_filled_are_not_saved(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = aeri.open();
    let view = aeri.view().expect("open");

    // As before the first frame: the page has no rows yet, and takes the file to hold nothing.
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.table = crate::settings_window::fallbacks::Rows::default();
            view.commit(cx);
        });
    });
    // Changes are made in the order asked, so a save of the table would be in the file too.
    app.update(|cx| {
        let change = aeri_player::SettingsChange::FadeMs(90);
        aeri.models.commands.change_setting(change, cx).detach();
    });
    aeri.until_file_has("fade_ms = 90");

    assert!(aeri.file().starts_with(CONFIG), "{}", aeri.file());
}

#[gpui_kit::test]
fn a_row_held_back_for_its_name_still_holds_the_one_in_the_file(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some(CONFIG));
    let cx = open_page(&aeri);
    // Used twice, so the file keeps this row as `album`.
    type_cell(&aeri, cx, row(&aeri, "album"), Cell::Name, "artist");

    click_element(cx, "add-fallback");
    cx.simulate_input("album");
    enter(cx);

    // Both rows of `artist`, and the new one.
    let twice = super::texts(cx)
        .iter()
        .filter(|text| *text == "This name is used twice")
        .count();
    assert_eq!(twice, 3);
    assert_eq!(aeri.file(), CONFIG);
}
