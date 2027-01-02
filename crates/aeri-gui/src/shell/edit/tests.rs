use aeri_layout::Layout;
use aeri_script::{Fallbacks, Query};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{EntityId, Pixels, Point, TestAppContext, VisualTestContext};

use crate::actions::EditLayout;
use crate::browse::Part;
use crate::commands::Command;
use crate::shell::tests::{Open, PANELS, ROW, drag_divider, open};
use crate::testing::{click, names, redraw, settle, tap, tree, walk};
use crate::widgets::REGISTRY;

/// Where each item stands in the menu of a pane, of a pane that is a tab's page, and of a stack.
const SPLIT_RIGHT: usize = 1;
const SPLIT_BELOW: usize = 3;
const REPLACE: usize = 4;
const ADD_TAB: usize = 5;
pub(in crate::shell) const SETTINGS: usize = 6;
const REMOVE: usize = 7;
const STACK_RENAME: usize = 5;
/// A stack's menu has no `Settings…`.
const STACK_REMOVE: usize = 6;

/// Where a widget stands in a submenu.
fn widget(id: &str) -> usize {
    REGISTRY
        .iter()
        .position(|entry| entry.id == id)
        .expect("a widget")
}

pub(in crate::shell) fn edit_mode(open: &mut Open) {
    open.cx.dispatch_action(EditLayout);
    redraw(open.cx);
    redraw(open.cx);
}

/// The middle of the element `id`.
pub(in crate::shell) fn middle(cx: &mut VisualTestContext, id: &'static str) -> Point<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    })
}

pub(in crate::shell) fn is_drawn(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

pub(in crate::shell) fn press_keys(cx: &mut VisualTestContext, key: &'static str, times: usize) {
    for _ in 0..times {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
}

pub(in crate::shell) fn click_button(open: &mut Open, id: &'static str) {
    let at = middle(open.cx, id);
    click(open.cx, at);
    redraw(open.cx);
    redraw(open.cx);
}

/// Opens the menu of `button` and picks the item at `item`.
pub(in crate::shell) fn pick(open: &mut Open, button: &'static str, item: usize) {
    click_button(open, button);
    press_keys(open.cx, "down", item + 1);
    press_keys(open.cx, "enter", 1);
    redraw(open.cx);
}

/// Opens the menu of `button`, the submenu at `item`, and picks the widget `id` there.
fn pick_widget(open: &mut Open, button: &'static str, item: usize, id: &str) {
    click_button(open, button);
    press_keys(open.cx, "down", item + 1);
    // A submenu opens away from the window's edge, which a stack's button is near.
    let into = if button.starts_with("stack") {
        "left"
    } else {
        "right"
    };
    press_keys(open.cx, into, 1);
    press_keys(open.cx, "down", widget(id));
    press_keys(open.cx, "enter", 1);
    redraw(open.cx);
}

/// The layout in the file, which loads.
pub(in crate::shell) fn saved(open: &Open) -> toml::Table {
    let ids: Vec<&str> = REGISTRY.iter().map(|entry| entry.id).collect();
    let text = open.text();
    Layout::parse(&text, &ids).unwrap_or_else(|error| panic!("{error}\n{text}"));
    toml::from_str(&text).expect("TOML")
}

/// The widgets of the file, in its order.
fn widgets(open: &Open) -> Vec<String> {
    fn held(node: &toml::Value, ids: &mut Vec<String>) {
        if let Some(id) = node.get("widget").and_then(toml::Value::as_str) {
            ids.push(id.to_owned());
        }
        for child in node
            .get("children")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
        {
            held(child, ids);
        }
    }
    let mut ids = Vec::new();
    held(&saved(open)["root"], &mut ids);
    ids
}

fn shown_page(open: &Open, stack: &[usize]) -> Option<usize> {
    open.shell
        .read_with(open.cx, |shell, _| shell.pages.get(stack).copied())
}

#[gpui_kit::test]
fn frames_and_the_bar_are_there_in_edit_mode_alone(app: &TestAppContext) {
    let mut open = open(app, ROW);
    assert!(!is_drawn(open.cx, "pane root/0"));
    assert!(!is_drawn(open.cx, "done-layout"));

    edit_mode(&mut open);
    assert!(is_drawn(open.cx, "pane root/0"));

    click_button(&mut open, "done-layout");

    assert!(!is_drawn(open.cx, "pane root/0"));
    assert!(!is_drawn(open.cx, "done-layout"));
}

#[gpui_kit::test]
fn a_split_shows_in_the_window_and_in_the_file(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();
    edit_mode(&mut open);

    pick_widget(&mut open, "pane root/0", SPLIT_RIGHT, "search");

    assert_eq!(widgets(&open), ["text", "search", "text"]);
    let after = open.views();
    assert_eq!([after[0], after[2]], [before[0], before[1]]);
    assert!(is_drawn(open.cx, "pane root/2"));

    pick_widget(&mut open, "pane root/0", SPLIT_BELOW, "cover");

    assert_eq!(widgets(&open), ["text", "cover", "search", "text"]);
    assert!(is_drawn(open.cx, "pane root/0/1"));
}

#[gpui_kit::test]
fn a_replaced_widget_starts_with_its_default_settings(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();
    edit_mode(&mut open);

    pick_widget(&mut open, "pane root/1", REPLACE, "filter");

    assert_eq!(widgets(&open), ["text", "filter"]);
    assert_eq!(
        saved(&open)["root"]["children"][1]["settings"]["key"].as_str(),
        Some("{genre}")
    );
    assert_eq!(open.views()[0], before[0]);
    assert_ne!(open.views()[1], before[1]);
}

#[gpui_kit::test]
fn a_widget_replaced_by_one_like_another_gets_a_view_of_its_own(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    pick_widget(&mut open, "pane root/1", REPLACE, "filter");
    let before = open.views();

    // The first is replaced by what the second now is.
    pick_widget(&mut open, "pane root/0", REPLACE, "filter");

    let after = open.views();
    assert_eq!(after[1], before[1]);
    assert!(!before.contains(&after[0]), "{after:?}");
}

#[gpui_kit::test]
fn a_tab_added_is_shown_and_can_be_renamed(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);

    pick_widget(&mut open, "pane root/1", ADD_TAB, "search");

    assert_eq!(widgets(&open), ["text", "text", "search"]);
    let stack = &saved(&open)["root"]["children"][1];
    assert_eq!(stack["titles"][0].as_str(), Some("Text"));
    assert_eq!(stack["titles"][1].as_str(), Some("Search"));
    assert_eq!(shown_page(&open, &[1]), Some(1));

    pick(&mut open, "stack root/1", STACK_RENAME);
    settle(open.cx);
    open.cx.simulate_input("Find");
    redraw(open.cx);
    redraw(open.cx);
    tap(open.cx, "enter");
    redraw(open.cx);
    redraw(open.cx);

    assert_eq!(
        saved(&open)["root"]["children"][1]["titles"][1].as_str(),
        Some("Find")
    );
    assert!(
        tree(open.cx).to_string().contains("\"Find\""),
        "the tab says it"
    );
}

#[gpui_kit::test]
fn a_removed_pane_is_gone_from_the_window_and_the_file(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();
    edit_mode(&mut open);

    pick(&mut open, "pane root/0", REMOVE);

    assert_eq!(widgets(&open), ["text"]);
    assert_eq!(open.views(), [before[1]]);
}

#[gpui_kit::test]
fn the_last_widget_cannot_be_removed(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    pick(&mut open, "pane root/0", REMOVE);
    let text = open.text();

    // The menu of the one pane left, which is the root.
    pick(&mut open, "pane root", REMOVE);

    assert_eq!(widgets(&open), ["text"]);
    assert_eq!(open.text(), text);
}

#[gpui_kit::test]
fn undo_steps_back_to_the_text_from_before_edit_mode(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);

    drag_divider(&mut open, 300.0);
    let dragged = open.text();
    pick_widget(&mut open, "pane root/0", SPLIT_RIGHT, "search");
    pick_widget(&mut open, "pane root/1", ADD_TAB, "cover");
    pick(&mut open, "pane root/0", REMOVE);
    assert_ne!(open.text(), ROW);

    for _ in 0..3 {
        click_button(&mut open, "undo-layout");
    }
    assert_eq!(open.text(), dragged);
    click_button(&mut open, "undo-layout");

    assert_eq!(open.text(), ROW);
    assert_eq!(widgets(&open), ["text", "text"]);
    assert!(is_drawn(open.cx, "done-layout"), "still editing");
    // Nothing is left to undo.
    click_button(&mut open, "undo-layout");
    assert_eq!(open.text(), ROW);
    assert_eq!(open.error(), None);
}

#[gpui_kit::test]
fn done_forgets_what_could_be_undone(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    pick_widget(&mut open, "pane root/0", SPLIT_RIGHT, "search");
    let text = open.text();
    click_button(&mut open, "done-layout");

    edit_mode(&mut open);
    click_button(&mut open, "undo-layout");

    assert_eq!(open.text(), text);
}

#[gpui_kit::test]
fn a_file_found_changed_outside_ends_edit_mode(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    pick_widget(&mut open, "pane root/0", SPLIT_RIGHT, "search");
    let outside = ROW.replace("{artist}", "{album}");
    open.write(&outside);

    click_button(&mut open, "undo-layout");

    assert_eq!(open.text(), outside);
    assert!(!is_drawn(open.cx, "done-layout"));
    let error = open.error().expect("it says so");
    assert!(error.contains("changed outside aeri"), "{error}");
}

#[gpui_kit::test]
fn an_undo_that_cannot_read_the_file_again_keeps_its_step(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    pick_widget(&mut open, "pane root/0", SPLIT_RIGHT, "search");
    let first = open.text();
    pick_widget(&mut open, "pane root/0", SPLIT_RIGHT, "cover");
    let second = open.text();
    // Not UTF-8: found to differ, and then not read again.
    fs_err::write(&open.path, [0xff]).expect("the layout is written");
    click_button(&mut open, "undo-layout");
    let error = open.error().expect("it says so");
    assert!(error.contains("the layout was not saved"), "{error}");
    open.write(&second);

    click_button(&mut open, "undo-layout");

    assert_eq!(open.text(), first);
}

/// Chooses `query` as the filter whose view is `view` does.
fn choose(open: &mut Open, view: EntityId, query: &str) {
    let query = Query::parse(query, &Fallbacks::default()).expect("a query");
    open.rig.browse.update(open.cx, |browse, cx| {
        browse.set(Part::Filter(view), Some(query), cx);
    });
    redraw(open.cx);
}

#[gpui_kit::test]
fn removing_the_first_of_two_identical_filters_leaves_the_seconds_view_and_choice(
    app: &TestAppContext,
) {
    let twins = PANELS.replace(
        "{ kind = \"widget\", widget = \"search\" }",
        "{ kind = \"widget\", widget = \"filter\", settings = { key = \"{genre}\" } }",
    );
    let mut open = open(app, &twins);
    let before = open.views();
    choose(&mut open, before[1], "genre:pop");
    let chosen = |open: &Open| {
        open.rig
            .browse
            .read_with(open.cx, |browse, _| browse.chosen().is_some())
    };
    assert!(chosen(&open));
    edit_mode(&mut open);

    pick(&mut open, "pane root/0", REMOVE);

    assert_eq!(open.views()[0], before[1]);
    assert!(chosen(&open), "the second filter's choice stays");

    click_button(&mut open, "undo-layout");

    let after = open.views();
    assert_eq!(after[1], before[1], "the one that stayed keeps its view");
    assert_ne!(after[0], before[0]);
    assert!(chosen(&open));
}

#[gpui_kit::test]
fn clicks_in_edit_mode_do_not_reach_the_widget(app: &TestAppContext) {
    let mut open = open(app, "[root]\nkind = \"widget\"\nwidget = \"transport\"\n");
    click_button(&mut open, "next");
    assert_eq!(open.rig.sent(), [Command::Next], "the click reaches it");
    edit_mode(&mut open);

    click_button(&mut open, "next");

    assert_eq!(open.rig.sent(), [Command::Next]);
}

#[gpui_kit::test]
fn the_keyboard_opens_a_panes_menu_and_edits(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);

    // Undo is not a stop while there is nothing to undo: Done, then the first pane's button.
    press_keys(open.cx, "tab", 2);
    tap(open.cx, "space");
    redraw(open.cx);
    press_keys(open.cx, "down", REMOVE + 1);
    press_keys(open.cx, "enter", 1);
    redraw(open.cx);

    assert_eq!(widgets(&open), ["text"]);
}

#[gpui_kit::test]
fn a_tab_stack_is_split_grown_and_removed_by_its_own_menu(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    let before = open.views();
    edit_mode(&mut open);

    pick_widget(&mut open, "stack root/2", ADD_TAB - 1, "cover");

    assert_eq!(
        widgets(&open),
        ["search", "filter", "text", "text", "cover"]
    );
    assert_eq!(shown_page(&open, &[2]), Some(2));

    pick_widget(&mut open, "stack root/2", SPLIT_BELOW, "volume");

    assert_eq!(
        widgets(&open),
        ["search", "filter", "text", "text", "cover", "volume"]
    );

    // A page's own menu has no `Add a tab`, so `Remove` stands one higher in it.
    // Its `Settings…` is passed over too, as a cover has none.
    pick(&mut open, "pane root/2/0/2", REMOVE - 2);
    assert_eq!(
        widgets(&open),
        ["search", "filter", "text", "text", "volume"]
    );

    pick(&mut open, "stack root/2/0", STACK_REMOVE);
    assert_eq!(widgets(&open), ["search", "filter", "volume"]);
    assert_eq!(open.views()[..2], before[..2]);
}

#[gpui_kit::test]
fn a_tab_is_not_left_without_a_name(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    edit_mode(&mut open);
    let text = open.text();

    pick(&mut open, "stack root/2", STACK_RENAME);
    settle(open.cx);
    press_keys(open.cx, "backspace", 1);
    tap(open.cx, "enter");
    redraw(open.cx);

    assert_eq!(open.text(), text);
    assert!(
        tree(open.cx).to_string().contains("Name of the tab"),
        "it still asks"
    );
}

#[gpui_kit::test]
fn the_rename_dialogs_buttons_answer_to_enter(app: &TestAppContext) {
    for (button, expected) in [("Rename", "New"), ("Cancel", "One")] {
        let mut open = open(app, PANELS);
        edit_mode(&mut open);
        pick(&mut open, "stack root/2", STACK_RENAME);
        settle(open.cx);
        open.cx.simulate_input("New");
        redraw(open.cx);
        for _ in 0..8 {
            if crate::testing::reported_focus(&tree(open.cx))["label"] == button {
                break;
            }
            press_keys(open.cx, "tab", 1);
        }
        assert_eq!(
            crate::testing::reported_focus(&tree(open.cx))["label"],
            button
        );

        tap(open.cx, "enter");
        // A dialog slides away.
        settle(open.cx);

        assert_eq!(
            saved(&open)["root"]["children"][2]["titles"][0].as_str(),
            Some(expected)
        );
        assert!(
            !tree(open.cx).to_string().contains("Name of the tab"),
            "{button}"
        );
    }
}

#[gpui_kit::test]
fn a_panes_menu_names_what_it_does(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);

    click_button(&mut open, "pane root/0");

    let tree = tree(open.cx);
    let items = names(&tree, "MenuItem");
    for item in [
        "Add a tab",
        "Remove",
        "Replace with",
        "Split above",
        "Split below",
        "Split left",
        "Split right",
    ] {
        assert!(items.iter().any(|name| name == item), "{item}: {items:?}");
    }
}

/// Opens the menu of `button` and picks the last item that can be picked.
fn pick_last(open: &mut Open, button: &'static str) {
    click_button(open, button);
    press_keys(open.cx, "up", 1);
    press_keys(open.cx, "enter", 1);
    redraw(open.cx);
}

#[gpui_kit::test]
fn a_stack_that_holds_every_widget_cannot_pick_remove(app: &TestAppContext) {
    let mut open = open(
        app,
        "[root]\nkind = \"tabs\"\ntitles = [\"One\"]\n\
         children = [{ kind = \"widget\", widget = \"search\" }]\n",
    );
    edit_mode(&mut open);

    // `Remove` cannot be picked, which leaves `Rename tab…` last.
    pick_last(&mut open, "stack root");
    settle(open.cx);

    assert!(tree(open.cx).to_string().contains("Name of the tab"));
}

#[gpui_kit::test]
fn the_one_widget_cannot_pick_remove(app: &TestAppContext) {
    let mut open = open(app, "[root]\nkind = \"widget\"\nwidget = \"search\"\n");
    edit_mode(&mut open);

    // `Remove` cannot be picked, which leaves `Add a tab` last.
    click_button(&mut open, "pane root");
    press_keys(open.cx, "up", 1);
    press_keys(open.cx, "right", 1);
    press_keys(open.cx, "enter", 1);
    redraw(open.cx);

    assert_eq!(widgets(&open), ["search", "text"]);
}

/// Two tab stacks side by side: one of three pages, and one of two.
pub(in crate::shell) const STACKS: &str = r#"[window]
width = 900
height = 600

[root]
kind = "split"
axis = "row"
sizes = [1, 1]
children = [
    { kind = "tabs", titles = ["One", "Two", "Three"], children = [
        { kind = "widget", widget = "text", settings = { format = "{title}" } },
        { kind = "widget", widget = "text", settings = { format = "{artist}" } },
        { kind = "widget", widget = "text", settings = { format = "{album}" } },
    ] },
    { kind = "tabs", titles = ["Four", "Five"], children = [
        { kind = "widget", widget = "text", settings = { format = "{date}" } },
        { kind = "widget", widget = "text", settings = { format = "{genre}" } },
    ] },
]
"#;

/// Shows `page` of the stack at `stack`, as clicking its tab does.
pub(in crate::shell) fn show_page(open: &mut Open, stack: usize, page: usize) {
    open.shell.update(open.cx, |shell, cx| {
        shell.pages.insert(vec![stack], page);
        cx.notify();
    });
    redraw(open.cx);
}

#[gpui_kit::test]
fn undoing_a_removal_shows_the_removed_page_again(app: &TestAppContext) {
    let mut open = open(app, STACKS);
    edit_mode(&mut open);
    show_page(&mut open, 0, 2);
    // A page's menu has no `Add a tab`, so `Remove` stands one higher in it.
    pick(&mut open, "pane root/0/2", REMOVE - 1);
    assert_eq!(widgets(&open).len(), 4);
    // Picked since, in a stack that the removal did not touch.
    show_page(&mut open, 1, 1);

    click_button(&mut open, "undo-layout");

    assert_eq!(open.text(), STACKS);
    assert_eq!(shown_page(&open, &[0]), Some(2));
    assert_eq!(shown_page(&open, &[1]), Some(1));
}

#[gpui_kit::test]
fn a_change_that_writes_nothing_leaves_what_an_undo_shows(app: &TestAppContext) {
    let mut open = open(app, STACKS);
    edit_mode(&mut open);
    show_page(&mut open, 0, 2);
    pick(&mut open, "pane root/0/2", REMOVE - 1);
    show_page(&mut open, 0, 1);
    open.change(|_| {});

    click_button(&mut open, "undo-layout");

    assert_eq!(open.text(), STACKS);
    assert_eq!(shown_page(&open, &[0]), Some(2));
}

#[gpui_kit::test]
fn the_rename_dialog_is_walked_by_tab(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    edit_mode(&mut open);
    pick(&mut open, "stack root/2", STACK_RENAME);
    settle(open.cx);

    let stops = walk(open.cx);

    let names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
    assert_eq!(names, ["Cancel", "Rename", "Close", "Name of the tab"]);
}
