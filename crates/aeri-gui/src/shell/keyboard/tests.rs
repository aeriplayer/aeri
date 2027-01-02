//! Edit mode with the keys alone.

use gpui_kit::TestAppContext;

use crate::shell::drag::tests::{THREE, edge, formats, move_to};
use crate::shell::edit::tests::{edit_mode, saved, widget, widgets};
use crate::shell::tests::{Open, open};
use crate::testing::{redraw, reported_focus, settle, tab_round, tap, tree};
use aeri_layout::Side;

/// Where each item stands in the menu of a pane whose widget has settings.
const SPLIT_RIGHT: usize = 1;
const REPLACE: usize = 4;
const ADD_TAB: usize = 5;
const MOVE: usize = 7;
const REMOVE: usize = 8;
/// The same, of a pane that is a tab's page.
const PAGE_MOVE: usize = MOVE - 1;
const PAGE_REMOVE: usize = REMOVE - 1;
const STACK_RENAME: usize = 5;

/// The sides in the order a held pane's targets offer them.
const SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Above, Side::Below];

/// A search box, a transport, and a stack of two pages.
const MIXED: &str = r#"[window]
width = 900
height = 600

[root]
kind = "split"
axis = "row"
sizes = [1, 1, 1]
children = [
    { kind = "widget", widget = "search" },
    { kind = "widget", widget = "playlist-tabs" },
    { kind = "tabs", titles = ["Words", "Art"], children = [
        { kind = "widget", widget = "text", settings = { format = "{title}" } },
        { kind = "widget", widget = "cover" },
    ] },
]
"#;

fn press(open: &mut Open, key: &'static str, times: usize) {
    for _ in 0..times {
        open.cx.simulate_keystrokes(key);
        redraw(open.cx);
    }
}

/// What a screen reader calls what has the focus, which is nothing on the bare window.
fn focused(open: &mut Open) -> String {
    let tree = tree(open.cx);
    if tree["active_descendant_focus"].is_null() && tree["gpui_focus"].is_null() {
        return String::new();
    }
    reported_focus(&tree)["label"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Presses Tab until the stop called `name` has the focus.
fn tab_to(open: &mut Open, name: &str) {
    for _ in 0..30 {
        if focused(open) == name {
            return;
        }
        press(open, "tab", 1);
    }
    panic!("Tab never stops at {name:?}");
}

/// Presses `key` on what has the focus and lets what it does show.
fn hit(open: &mut Open, key: &'static str) {
    tap(open.cx, key);
    redraw(open.cx);
    redraw(open.cx);
}

/// Opens the menu of what has the focus and picks the item at `item`.
fn pick(open: &mut Open, item: usize) {
    hit(open, "enter");
    press(open, "down", item + 1);
    press(open, "enter", 1);
    redraw(open.cx);
    redraw(open.cx);
}

/// As [`pick`], for the widget `id` in the submenu at `item`.
fn pick_widget(open: &mut Open, item: usize, id: &str) {
    hit(open, "enter");
    press(open, "down", item + 1);
    press(open, "right", 1);
    press(open, "down", widget(id));
    press(open, "enter", 1);
    redraw(open.cx);
    redraw(open.cx);
}

/// The names of the stops, from the one after what has the focus round to it.
fn stops(open: &mut Open) -> Vec<String> {
    tab_round(open.cx)
        .into_iter()
        .map(|(role, name)| {
            assert!(!role.is_empty() && !name.is_empty(), "{role:?} {name:?}");
            name
        })
        .collect()
}

#[gpui_kit::test]
fn each_pane_is_one_named_stop_and_the_widgets_in_it_are_none(app: &TestAppContext) {
    let mut open = open(app, MIXED);
    edit_mode(&mut open);

    assert_eq!(
        stops(&mut open),
        [
            "Done",
            "Search pane",
            "Playlist tabs pane",
            "Words",
            "Tab stack, Words tab",
            "Text pane, Words tab",
        ]
    );
    // Backwards too, and onto `Undo` once there is a change.
    press(&mut open, "shift-tab", 1);
    assert_eq!(focused(&mut open), "Text pane, Words tab");
    pick_widget(&mut open, 4, "cover");
    assert!(stops(&mut open).contains(&"Undo".to_owned()));
}

#[gpui_kit::test]
fn no_key_takes_the_focus_into_a_widget_in_edit_mode(app: &TestAppContext) {
    let mut open = open(app, MIXED);
    edit_mode(&mut open);
    let sent = open.rig.sent();

    press(&mut open, "secondary-f", 1);
    open.cx.simulate_input("cher");
    press(&mut open, "secondary-t", 1);
    redraw(open.cx);

    assert_eq!(open.rig.sent(), sent);
    assert!(
        open.rig
            .browse
            .read_with(open.cx, |browse, _| browse.chosen().is_none())
    );
    assert!(!tree(open.cx).to_string().contains("cher"));

    // Outside edit mode the same keys do reach it.
    tab_to(&mut open, "Done");
    hit(&mut open, "enter");
    press(&mut open, "secondary-f", 1);
    redraw(open.cx);
    assert_eq!(focused(&mut open), "Search the library");
}

#[gpui_kit::test]
fn enter_space_and_the_menu_keys_open_the_menu_of_a_pane_and_of_a_stack(app: &TestAppContext) {
    let mut keys = vec!["enter", "space", "menu", "shift-f10"];
    if cfg!(target_os = "macos") {
        keys.push("ctrl-enter");
    }
    for key in keys {
        for stop in ["Search pane", "Tab stack, Words tab"] {
            let mut open = open(app, MIXED);
            edit_mode(&mut open);
            tab_to(&mut open, stop);

            hit(&mut open, key);

            let items = crate::testing::names(&tree(open.cx), "MenuItem");
            assert!(items.contains(&"Remove".to_owned()), "{key} on {stop}");
            press(&mut open, "escape", 1);
            redraw(open.cx);
            assert_eq!(focused(&mut open), stop, "{key}");
        }
    }
}

#[gpui_kit::test]
fn a_pane_is_split_replaced_put_in_a_tab_renamed_removed_and_undone(app: &TestAppContext) {
    let source = "[window]\nwidth = 900\nheight = 600\n\n[root]\nkind = \"widget\"\n\
                  widget = \"text\"\nsettings = { format = \"{title}\" }\n";
    let mut open = open(app, source);
    edit_mode(&mut open);

    tab_to(&mut open, "Text pane");
    pick_widget(&mut open, SPLIT_RIGHT, "search");
    assert_eq!(widgets(&open), ["text", "search"]);
    assert_eq!(focused(&mut open), "Search pane");

    pick_widget(&mut open, REPLACE, "cover");
    assert_eq!(widgets(&open), ["text", "cover"]);
    assert_eq!(focused(&mut open), "Cover art pane");

    // A cover has no settings, whose item the keys pass over.
    pick_widget(&mut open, ADD_TAB, "volume");
    assert_eq!(widgets(&open), ["text", "cover", "volume"]);
    assert_eq!(focused(&mut open), "Volume pane, Volume tab");

    tab_to(&mut open, "Tab stack, Volume tab");
    pick(&mut open, STACK_RENAME);
    settle(open.cx);
    open.cx.simulate_input("Loud");
    redraw(open.cx);
    hit(&mut open, "enter");
    settle(open.cx);
    assert_eq!(
        saved(&open)["root"]["children"][1]["titles"][1].as_str(),
        Some("Loud")
    );
    assert_eq!(focused(&mut open), "Tab stack, Loud tab");
    let renamed = open.text();

    tab_to(&mut open, "Volume pane, Loud tab");
    // A page's menu has no `Add a tab`, and volume has no settings.
    pick(&mut open, PAGE_REMOVE - 1);
    assert_eq!(widgets(&open), ["text", "cover"]);
    assert_eq!(focused(&mut open), "Cover art pane, Cover art tab");

    tab_to(&mut open, "Undo");
    hit(&mut open, "enter");
    assert_eq!(open.text(), renamed);
    // There is more to undo, so the key can be pressed again.
    assert_eq!(focused(&mut open), "Undo");
    for _ in 0..4 {
        hit(&mut open, "enter");
    }
    assert_eq!(open.text(), source);
    // Nothing is left: the focus goes to what was changed.
    assert_eq!(focused(&mut open), "Text pane");
}

#[gpui_kit::test]
fn removing_a_pane_gives_the_focus_to_the_one_in_its_place(app: &TestAppContext) {
    let mut open = open(app, THREE);
    edit_mode(&mut open);
    tab_to(&mut open, "Done");
    press(&mut open, "tab", 1);

    pick(&mut open, REMOVE);

    assert_eq!(widgets(&open), ["text", "text"]);
    assert_eq!(focused(&mut open), "Text pane");
}

/// Tabs from the held pane to its `at`th target.
fn aim(open: &mut Open, at: usize) {
    press(open, "tab", at);
}

#[gpui_kit::test]
fn a_pane_moved_by_keys_is_written_as_one_dragged_and_undone_at_once(app: &TestAppContext) {
    for (side, at) in SIDES.into_iter().zip(0..) {
        // The second pane and the page of the stack, which is the third target.
        for (target, frame, tabs) in [(1, "frame root/1", 0), (3, "frame root/2/0", 1)] {
            let mut dragged = open(app, THREE);
            edit_mode(&mut dragged);
            let to = edge(dragged.cx, frame, side);
            move_to(&mut dragged, "frame root/0", to);
            assert_ne!(dragged.text(), THREE);

            let mut keyed = open(app, THREE);
            edit_mode(&mut keyed);
            let before = keyed.views();
            press(&mut keyed, "tab", 2);
            pick(&mut keyed, MOVE);
            aim(&mut keyed, target);
            pick(&mut keyed, at);

            assert_eq!(keyed.text(), dragged.text(), "{side:?} {tabs}");
            assert!(focused(&mut keyed).starts_with("Text pane"), "{side:?}");
            assert!(keyed.views().contains(&before[0]), "it keeps its view");

            tab_to(&mut keyed, "Undo");
            hit(&mut keyed, "enter");
            assert_eq!(keyed.text(), THREE);
            assert_eq!(keyed.views(), before);
        }
    }
}

#[gpui_kit::test]
fn a_pane_moved_onto_a_stack_by_keys_is_written_as_one_dragged(app: &TestAppContext) {
    let mut dragged = open(app, THREE);
    edit_mode(&mut dragged);
    let to = crate::shell::drag::tests::on_tabs(&mut dragged);
    move_to(&mut dragged, "frame root/0", to);

    let mut keyed = open(app, THREE);
    edit_mode(&mut keyed);
    press(&mut keyed, "tab", 2);
    pick(&mut keyed, MOVE);
    aim(&mut keyed, 2);
    assert_eq!(focused(&mut keyed), "Tab stack, Album tab, move Text here");
    pick(&mut keyed, 0);

    assert_eq!(keyed.text(), dragged.text());
    assert_eq!(formats(&keyed), ["{artist}", "{album}", "{title}"]);
    assert_eq!(focused(&mut keyed), "Text pane, Text tab");
    tab_to(&mut keyed, "Undo");
    hit(&mut keyed, "enter");
    assert_eq!(keyed.text(), THREE);
}

#[gpui_kit::test]
fn a_held_pane_and_its_targets_show_and_say_it_and_escape_puts_it_back(app: &TestAppContext) {
    let mut open = open(app, THREE);
    edit_mode(&mut open);
    press(&mut open, "tab", 2);
    pick(&mut open, MOVE);

    assert_eq!(focused(&mut open), "Text pane, held");
    assert!(open.cx.debug_bounds("held").is_some());
    assert!(open.cx.debug_bounds("aimed").is_none());
    // Only what it can go to is a stop.
    press(&mut open, "tab", 1);
    assert_eq!(focused(&mut open), "Text pane, move Text here");
    assert!(open.cx.debug_bounds("aimed").is_some());
    press(&mut open, "tab", 2);
    assert_eq!(focused(&mut open), "Text pane, Album tab, move Text here");
    press(&mut open, "tab", 1);
    assert_eq!(focused(&mut open), "Text pane, move Text here");

    // The first Escape closes the menu of a target, the next puts the pane back.
    hit(&mut open, "enter");
    press(&mut open, "escape", 1);
    redraw(open.cx);
    assert!(open.cx.debug_bounds("held").is_some());
    press(&mut open, "escape", 1);
    redraw(open.cx);

    assert_eq!(open.text(), THREE);
    assert!(open.cx.debug_bounds("held").is_none());
    assert_eq!(focused(&mut open), "Text pane");
    assert!(stops(&mut open).contains(&"Done".to_owned()));
}

#[gpui_kit::test]
fn escape_puts_a_page_back_and_enter_on_the_held_pane_does_too(app: &TestAppContext) {
    let mut open = open(app, MIXED);
    edit_mode(&mut open);
    let text = open.text();
    for key in ["escape", "enter"] {
        tab_to(&mut open, "Text pane, Words tab");
        pick(&mut open, PAGE_MOVE);
        assert_eq!(focused(&mut open), "Text pane, Words tab, held");

        hit(&mut open, key);

        assert_eq!(focused(&mut open), "Text pane, Words tab", "{key}");
        assert_eq!(open.text(), text);
    }
}

#[gpui_kit::test]
fn escape_on_the_bare_window_puts_a_held_pane_back(app: &TestAppContext) {
    let mut open = open(app, THREE);
    edit_mode(&mut open);
    press(&mut open, "tab", 2);
    pick(&mut open, MOVE);
    open.cx.update(|window, cx| {
        let shell = open.shell.read(cx).focus.clone();
        window.focus(&shell, cx);
    });
    redraw(open.cx);

    press(&mut open, "escape", 1);

    assert!(open.cx.debug_bounds("held").is_none());
}

#[gpui_kit::test]
fn the_one_widget_cannot_be_picked_up(app: &TestAppContext) {
    let mut open = open(app, "[root]\nkind = \"widget\"\nwidget = \"search\"\n");
    edit_mode(&mut open);
    tab_to(&mut open, "Search pane");

    // `Move…` and `Remove` are passed over, which leaves `Add a tab` last.
    hit(&mut open, "enter");
    press(&mut open, "up", 1);
    press(&mut open, "right", 1);
    press(&mut open, "enter", 1);
    redraw(open.cx);

    assert_eq!(widgets(&open), ["search", "text"]);
}

#[gpui_kit::test]
fn the_focus_goes_back_to_where_it_was_when_edit_mode_ends(app: &TestAppContext) {
    let mut open = open(app, MIXED);
    press(&mut open, "secondary-f", 1);
    assert_eq!(focused(&mut open), "Search the library");

    edit_mode(&mut open);
    tab_to(&mut open, "Done");
    hit(&mut open, "enter");

    assert_eq!(focused(&mut open), "Search the library");

    // A widget that is gone takes nothing back.
    edit_mode(&mut open);
    tab_to(&mut open, "Search pane");
    pick(&mut open, REMOVE - 1);
    tab_to(&mut open, "Done");
    hit(&mut open, "enter");

    assert_eq!(focused(&mut open), "");
    press(&mut open, "tab", 1);
    assert_eq!(focused(&mut open), "list, plays next");
}

#[gpui_kit::test]
fn a_move_that_changes_nothing_leaves_the_focus_on_the_pane(app: &TestAppContext) {
    let mut open = open(app, crate::shell::tests::ROW);
    edit_mode(&mut open);
    let text = open.text();
    press(&mut open, "tab", 2);
    pick(&mut open, MOVE);
    press(&mut open, "tab", 1);

    // Left of the pane it is already left of.
    pick(&mut open, 0);

    assert_eq!(open.text(), text);
    // The two have the same name, and `Done` is before the first alone.
    press(&mut open, "shift-tab", 1);
    assert_eq!(focused(&mut open), "Done");
}

#[gpui_kit::test]
fn the_stack_of_a_held_page_is_no_target_and_keeps_its_own_menu(app: &TestAppContext) {
    let mut open = open(app, MIXED);
    edit_mode(&mut open);
    tab_to(&mut open, "Text pane, Words tab");
    pick(&mut open, PAGE_MOVE);

    let buttons = crate::testing::names(&tree(open.cx), "Button");
    assert!(
        buttons.contains(&"Tab stack, Words tab".to_owned()),
        "{buttons:?}"
    );
    // The pointer still opens it, as it does while nothing is held.
    crate::testing::click_id(open.cx, "stack root/2");
    redraw(open.cx);
    let items = crate::testing::names(&tree(open.cx), "MenuItem");
    assert!(items.contains(&"Rename tab…".to_owned()), "{items:?}");
    assert!(!items.contains(&"As a tab".to_owned()), "{items:?}");
}
