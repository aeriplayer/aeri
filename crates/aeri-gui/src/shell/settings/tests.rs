use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};

use super::{dialog_width, form_height};
use crate::shell::edit::tests::{
    SETTINGS, click_button, edit_mode, is_drawn, pick, press_keys, saved,
};
use crate::shell::tests::{Open, ROW, open};
use crate::testing::{names, redraw, settle, tab_round, tap, tree, walk};
use crate::widgets::REGISTRY;

/// A layout of the one widget `id` with `settings`, which is left out when empty.
fn one(id: &str, settings: &str) -> String {
    let settings = if settings.is_empty() {
        String::new()
    } else {
        format!("settings = {settings}\n")
    };
    format!("[root]\nkind = \"widget\"\nwidget = \"{id}\"\n{settings}")
}

const COLUMNS: &str = "{ group = \"{album}\", columns = [\n    \
    { title = \"Title\", format = \"{title}\" }, # first\n    \
    { title = \"Artist\", format = \"{artist}\", align = \"left\" },\n    \
    { title = \"Length\", format = \"{length}\", width = 64 },\n] }";

/// Turns edit mode on and opens the settings of the pane `pane`.
fn settings_of(open: &mut Open, pane: &'static str) {
    edit_mode(open);
    pick(open, pane, SETTINGS);
    settle(open.cx);
}

/// Types `text` in place of what the box that has the focus holds.
fn retype(cx: &mut VisualTestContext, text: &str) {
    press_keys(cx, "secondary-a", 1);
    if text.is_empty() {
        press_keys(cx, "backspace", 1);
    } else {
        cx.simulate_input(text);
    }
    redraw(cx);
}

/// Saves by Enter, and lets the dialog slide away.
fn enter(cx: &mut VisualTestContext) {
    tap(cx, "enter");
    settle(cx);
    redraw(cx);
}

fn save(open: &mut Open) {
    click_button(open, "save-settings");
    settle(open.cx);
    redraw(open.cx);
}

fn asks(open: &mut Open) -> bool {
    is_drawn(open.cx, "save-settings")
}

/// What the window says is wrong, and the names of the boxes.
fn mistake(open: &mut Open) -> (String, Vec<String>) {
    let said = open.cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("mistake").label().expect("a label").to_string()
    });
    (said, names(&tree(open.cx), "TextInput"))
}

/// The settings of the widget that is the root of the file.
fn held(open: &Open) -> toml::Value {
    saved(open)["root"]
        .get("settings")
        .cloned()
        .unwrap_or_else(|| toml::Table::new().into())
}

fn expect(source: &str) -> toml::Value {
    source.parse::<toml::Table>().expect("TOML").into()
}

#[gpui_kit::test]
fn a_format_changed_is_in_the_file_and_only_that_widget_is_built_anew(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();

    settings_of(&mut open, "pane root/0");
    retype(open.cx, "{album}");
    enter(open.cx);

    assert!(!asks(&mut open));
    assert_eq!(open.text(), ROW.replace("{title}", "{album}"));
    let after = open.views();
    assert_ne!(after[0], before[0]);
    assert_eq!(after[1], before[1]);

    click_button(&mut open, "undo-layout");
    assert_eq!(open.text(), ROW);
}

#[gpui_kit::test]
fn a_widget_set_to_what_another_says_still_gets_a_view_of_its_own(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();

    settings_of(&mut open, "pane root/0");
    retype(open.cx, "{artist}");
    enter(open.cx);

    let after = open.views();
    assert!(!before.contains(&after[0]), "{after:?}");
    assert_eq!(after[1], before[1]);
}

#[gpui_kit::test]
fn a_status_and_a_filter_take_what_is_typed(app: &TestAppContext) {
    for (id, before, key, typed) in [
        ("status", "{ format = \"{codec}\" }", "format", "{length}"),
        ("filter", "{ key = \"{genre}\" }", "key", "{album}"),
    ] {
        let mut open = open(app, &one(id, before));

        settings_of(&mut open, "pane root");
        retype(open.cx, typed);
        save(&mut open);

        assert_eq!(held(&open)[key].as_str(), Some(typed), "{id}");
    }
}

#[gpui_kit::test]
fn levels_are_added_moved_and_removed(app: &TestAppContext) {
    let mut open = open(app, &one("library-tree", "{ levels = [\"{artist}\"] }"));

    settings_of(&mut open, "pane root");
    let buttons = names(&tree(open.cx), "Button");
    assert!(
        buttons.iter().any(|name| name == "Add level"),
        "{buttons:?}"
    );
    retype(open.cx, "{genre}");
    click_button(&mut open, "add-levels");
    retype(open.cx, "{album}");
    click_button(&mut open, "add-levels");
    retype(open.cx, "{date}");
    // The new level goes up past `{album}`, and the first is taken out.
    click_button(&mut open, "up-2");
    click_button(&mut open, "remove-0");
    save(&mut open);

    assert_eq!(held(&open), expect("levels = ['{date}', '{album}']"));
}

#[gpui_kit::test]
fn columns_are_changed_added_moved_and_removed(app: &TestAppContext) {
    let mut open = open(app, &one("playlist", COLUMNS));

    settings_of(&mut open, "pane root");
    // The group header is emptied, which leaves it out.
    retype(open.cx, "");
    // Title, format, width, alignment and sort of the first column.
    press_keys(open.cx, "tab", 1);
    retype(open.cx, "Name");
    press_keys(open.cx, "tab", 1);
    retype(open.cx, "{filename}");
    press_keys(open.cx, "tab", 1);
    retype(open.cx, "200");
    press_keys(open.cx, "tab", 1);
    tap(open.cx, "space");
    redraw(open.cx);
    press_keys(open.cx, "tab", 1);
    retype(open.cx, "{title}");
    click_button(&mut open, "down-1");
    click_button(&mut open, "remove-3");
    click_button(&mut open, "add-columns");
    retype(open.cx, "Year");
    press_keys(open.cx, "tab", 1);
    retype(open.cx, "{date}");
    save(&mut open);

    assert_eq!(
        held(&open),
        expect(
            "columns = [
                { title = 'Artist', format = '{artist}', align = 'left' },
                { title = 'Name', format = '{filename}', width = 200, align = 'center', \
                  sort = '{title}' },
                { title = 'Year', format = '{date}' },
            ]"
        )
    );
}

#[gpui_kit::test]
fn a_queue_shows_the_columns_it_has_unsaid_and_writes_them_once_changed(app: &TestAppContext) {
    let source = one("queue", "");
    let mut open = open(app, &source);

    settings_of(&mut open, "pane root");
    assert!(
        names(&tree(open.cx), "TextInput")
            .iter()
            .any(|name| name == "Title of column 2")
    );
    assert!(
        !names(&tree(open.cx), "TextInput")
            .iter()
            .any(|name| name.starts_with("Sort")),
        "a queue sorts by nothing"
    );
    save(&mut open);
    assert_eq!(open.text(), source);

    pick(&mut open, "pane root", SETTINGS);
    settle(open.cx);
    click_button(&mut open, "remove-1");
    save(&mut open);

    assert_eq!(
        held(&open),
        expect("columns = [{ title = 'Title', format = '{title}' }]")
    );
}

#[gpui_kit::test]
fn a_format_that_does_not_parse_is_named_at_its_box_and_not_saved(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();

    settings_of(&mut open, "pane root/0");
    retype(open.cx, "{title");
    enter(open.cx);

    assert!(asks(&mut open), "the dialog stays");
    assert_eq!(open.text(), ROW);
    assert_eq!(open.views(), before);
    let (said, boxes) = mistake(&mut open);
    assert!(said.starts_with("`format` does not parse"), "{said}");
    assert_eq!(boxes, [format!("Format: {said}")]);

    retype(open.cx, "{album}");
    enter(open.cx);
    assert!(!asks(&mut open));
    assert_eq!(open.text(), ROW.replace("{title}", "{album}"));
}

#[gpui_kit::test]
fn a_mistake_in_a_column_is_named_at_that_columns_box(app: &TestAppContext) {
    let source = one("playlist", COLUMNS);
    for (box_name, back, typed, starts) in [
        (
            "Format of column 2",
            1,
            "{artist",
            "`format` does not parse",
        ),
        ("Width of column 2", 1, "wide", "`width` is a whole number"),
        ("Sort of column 2", 2, "{artist", "`sort` does not parse"),
    ] {
        let mut open = open(app, &source);
        settings_of(&mut open, "pane root");
        // From the group header to the box.
        for _ in 0..20 {
            let focused = crate::testing::reported_focus(&tree(open.cx))["label"].clone();
            if focused == box_name {
                break;
            }
            press_keys(open.cx, "tab", 1);
        }
        retype(open.cx, typed);
        // Enter saves from any box: this one is not the one that is wrong.
        press_keys(open.cx, "shift-tab", back);
        enter(open.cx);

        let (said, boxes) = mistake(&mut open);
        assert!(said.starts_with(starts), "{box_name}: {said}");
        assert!(boxes.contains(&format!("{box_name}: {said}")), "{boxes:?}");
        // The keys are in the box that is wrong.
        assert_eq!(
            crate::testing::reported_focus(&tree(open.cx))["label"],
            format!("{box_name}: {said}")
        );
        assert_eq!(boxes.iter().filter(|name| name.contains(&said)).count(), 1);
        assert_eq!(open.text(), source);
    }
}

#[gpui_kit::test]
fn a_tree_left_with_no_level_is_not_saved(app: &TestAppContext) {
    let source = one("library-tree", "{ levels = [\"{artist}\"] }");
    let mut open = open(app, &source);

    settings_of(&mut open, "pane root");
    click_button(&mut open, "remove-0");
    save(&mut open);

    assert!(asks(&mut open));
    assert_eq!(mistake(&mut open).0, "`levels` needs at least one level");
    assert_eq!(open.text(), source);
}

#[gpui_kit::test]
fn cancel_saves_nothing(app: &TestAppContext) {
    let mut open = open(app, ROW);

    settings_of(&mut open, "pane root/0");
    retype(open.cx, "{album}");
    click_button(&mut open, "cancel-settings");
    settle(open.cx);

    assert!(!asks(&mut open));
    assert_eq!(open.text(), ROW);
}

#[gpui_kit::test]
fn the_keyboard_reaches_every_box_and_button(app: &TestAppContext) {
    let mut open = open(app, &one("playlist", COLUMNS));

    settings_of(&mut open, "pane root");
    let stops: Vec<String> = tab_round(open.cx)
        .into_iter()
        .map(|(_, name)| name)
        .collect();

    for expected in [
        "Group header",
        "Title of column 3",
        "Format of column 3",
        "Width of column 3",
        "Alignment of column 3: Left",
        "Sort of column 3",
        "Move column 2 up",
        "Remove column 1",
        "Remove column 3",
        "Move column 2 down",
        "Remove column 2",
        "Add column",
        "Cancel",
        "Save",
    ] {
        assert!(
            stops.iter().any(|name| name == expected),
            "{expected}: {stops:?}"
        );
    }
}

#[gpui_kit::test]
fn a_line_the_keys_move_to_is_brought_into_view(app: &TestAppContext) {
    let columns: Vec<String> = (0..30)
        .map(|at| format!("{{ title = \"{at}\", format = \"{{title}}\" }}"))
        .collect();
    let settings = format!("{{ columns = [{}] }}", columns.join(", "));
    let mut open = open(app, &one("playlist", &settings));

    settings_of(&mut open, "pane root");
    // Backwards from the first box, to the end of the form.
    for _ in 0..6 {
        if crate::testing::reported_focus(&tree(open.cx))["label"] == "Add column" {
            break;
        }
        press_keys(open.cx, "shift-tab", 1);
    }
    assert_eq!(
        crate::testing::reported_focus(&tree(open.cx))["label"],
        "Add column"
    );
    redraw(open.cx);

    let (add, height) = open.cx.update(|window, cx| {
        window.render_frame(cx);
        (
            window.find("add-columns").bounds(),
            window.viewport_size().height,
        )
    });
    assert!(add.bottom() < height, "{add:?} in {height:?}");
}

#[gpui_kit::test]
fn a_line_moved_to_an_end_by_key_leaves_the_keys_in_the_dialog(app: &TestAppContext) {
    let mut open = open(app, &one("playlist", COLUMNS));
    settings_of(&mut open, "pane root");
    for _ in 0..30 {
        if crate::testing::reported_focus(&tree(open.cx))["label"] == "Move column 2 up" {
            break;
        }
        press_keys(open.cx, "tab", 1);
    }

    tap(open.cx, "space");
    redraw(open.cx);
    redraw(open.cx);

    let after = tree(open.cx);
    let focused = &crate::testing::reported_focus(&after)["label"];
    assert!(
        focused
            .as_str()
            .is_some_and(|name| name.contains("column 1")),
        "{focused}"
    );
    press_keys(open.cx, "tab", 1);
    assert!(asks(&mut open));
    let next = tree(open.cx);
    let focused = &crate::testing::reported_focus(&next)["label"];
    assert!(
        focused.as_str().is_some_and(|name| name.contains("column")),
        "{focused}"
    );
}

#[test]
fn the_dialog_keeps_inside_its_window() {
    assert_eq!(dialog_width(px(2000.0)), px(760.0));
    assert_eq!(dialog_width(px(600.0)), px(568.0));
    assert_eq!(form_height(px(900.0)), px(680.0));
    assert_eq!(form_height(px(100.0)), crate::tokens::ROW_HEIGHT * 4.);
}

#[gpui_kit::test]
fn the_wheel_scrolls_away_from_the_line_that_has_the_keys(app: &TestAppContext) {
    let columns: Vec<String> = (0..30)
        .map(|at| format!("{{ title = \"{at}\", format = \"{{title}}\" }}"))
        .collect();
    let settings = format!("{{ columns = [{}] }}", columns.join(", "));
    let mut open = open(app, &one("playlist", &settings));
    settings_of(&mut open, "pane root");
    let top = |open: &mut Open| {
        open.cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("add-columns").bounds().top()
        })
    };
    let before = top(&mut open);
    let size = open.cx.update(|window, _| window.viewport_size());

    open.cx.simulate_event(ScrollEvent {
        position: point(size.width / 2., size.height / 2.),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
        ..ScrollEvent::default()
    });
    redraw(open.cx);
    redraw(open.cx);
    redraw(open.cx);

    let after = top(&mut open);
    assert!(after < before - px(100.0), "{before:?} {after:?}");
}

#[gpui_kit::test]
fn each_widgets_settings_are_walked_by_tab(app: &TestAppContext) {
    let mut walked = 0;
    for entry in REGISTRY.iter().filter(|entry| !entry.fields.is_empty()) {
        // What the widget cannot be built without.
        let settings = match entry.id {
            "text" | "status" => "{ format = \"{codec}\" }",
            "filter" => "{ key = \"{genre}\" }",
            "library-tree" => "{ levels = [\"{artist}\", \"{album}\"] }",
            "playlist" => COLUMNS,
            _ => "",
        };
        let mut open = open(app, &one(entry.id, settings));
        settings_of(&mut open, "pane root");

        let stops = walk(open.cx);

        let save = ("Button".to_owned(), "Save".to_owned());
        assert!(stops.contains(&save), "{}: {stops:?}", entry.id);
        walked += 1;
    }
    assert!(walked >= 5, "{walked}");
}
