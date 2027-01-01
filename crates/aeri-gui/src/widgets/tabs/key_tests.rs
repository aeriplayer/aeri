//! The tabs in a headless window, by keys alone, and what a screen reader is told of them.

use aeri_core::PlaybackState;
use aeri_player::{PlayerState, PlaylistId};
use aeri_script::Query;
use gpui_kit::component::button::Button;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window,
    WindowOptions, div, point, px,
};
use serde_json::Value;

use super::PlaylistTabs;
use crate::commands::Command;
use crate::testing::{Rig, Seed, bind_default_keys, block_on, opened, redraw, rig, seed, tap};
use crate::widget::Widget as _;

/// The tabs between two buttons, which Tab comes from and goes to.
struct Between {
    view: Entity<PlaylistTabs>,
    focus: gpui_kit::FocusHandle,
}

impl Render for Between {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("window")
            .size_full()
            .key_context(crate::keys::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .child(Button::new("before").label("Before"))
            .child(div().h(crate::tokens::ROW_HEIGHT).child(self.view.clone()))
            .child(Button::new("after").label("After"))
    }
}

/// A player with the seeded playlist and what is made after it, whose state the view is given
/// as the player would after each command it was sent.
struct Harness {
    seed: Seed,
    rig: Rig,
}

impl Harness {
    fn state(&self) -> PlayerState {
        self.seed.player.subscribe().borrow().clone()
    }

    fn ids(&self) -> Vec<PlaylistId> {
        self.state()
            .playlists
            .iter()
            .map(|list| list.id())
            .collect()
    }

    fn publish(&self, cx: &mut VisualTestContext) {
        let state = self.state();
        self.rig.session.update(cx, |session, cx| {
            *session = state;
            cx.notify();
        });
        redraw(cx);
    }
}

/// The tabs of the seeded playlist and then `names`, with the default keys and focus on none.
fn open<'a>(app: &'a TestAppContext, names: &[&str]) -> (Harness, &'a mut VisualTestContext) {
    let seed = seed();
    for name in names {
        block_on(seed.player.create_playlist((*name).to_owned())).expect("made");
    }
    open_seed(app, seed)
}

fn open_seed(app: &TestAppContext, seed: Seed) -> (Harness, &mut VisualTestContext) {
    let state = seed.player.subscribe().borrow().clone();
    let rig = rig(app, state, PlaybackState::Stopped);
    bind_default_keys(app);
    let models = rig.models.clone();
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| PlaylistTabs::new((), &models, window, cx));
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Between { view, focus }
        })
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    (Harness { seed, rig }, cx)
}

/// Presses and releases each key: a button is pressed as Space or Enter comes up.
fn keys(cx: &mut VisualTestContext, strokes: &'static str) {
    for stroke in strokes.split(' ') {
        match stroke {
            "enter" | "space" => tap(cx, stroke),
            _ => {
                cx.simulate_keystrokes(stroke);
                redraw(cx);
            }
        }
    }
}

/// The accessibility tree of the window's last frame.
fn tree(cx: &mut VisualTestContext) -> Value {
    cx.simulate_accessibility_activation();
    redraw(cx);
    cx.update(|window, _| window.refresh());
    redraw(cx);
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree");
    serde_json::from_str(&json).expect("the tree is JSON")
}

fn of_role<'a>(tree: &'a Value, role: &str) -> Vec<&'a Value> {
    tree["nodes"]
        .as_object()
        .expect("nodes")
        .values()
        .map(|node| &node["aria"])
        .filter(|aria| aria["role"] == role)
        .collect()
}

fn named<'a>(tree: &'a Value, role: &str, name: &str) -> &'a Value {
    of_role(tree, role)
        .into_iter()
        .find(|aria| aria["label"] == name)
        .unwrap_or_else(|| panic!("no {role} called {name:?} in {tree:#}"))
}

/// The facts of the node a screen reader is told has the focus.
fn focused(cx: &mut VisualTestContext) -> Value {
    let tree = tree(cx);
    let id = tree["active_descendant_focus"]
        .as_str()
        .or_else(|| tree["gpui_focus"].as_str())
        .expect("something has the focus");
    tree["nodes"][id]["aria"].clone()
}

/// The role and name of what has the focus.
fn on(cx: &mut VisualTestContext) -> (String, String) {
    let aria = focused(cx);
    let text = |field: &str| aria[field].as_str().unwrap_or_default().to_owned();
    (text("role"), text("label"))
}

/// The seeded playlist is the one that plays next.
const FIRST: &str = "list, plays next";

fn tab(name: &str) -> (String, String) {
    ("Tab".to_owned(), name.to_owned())
}

#[gpui_kit::test]
fn tab_reaches_the_tabs_once_and_the_plus_after_them(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second", "third"]);

    keys(cx, "tab tab");
    assert_eq!(on(cx), tab(FIRST));
    keys(cx, "tab");
    assert_eq!(on(cx), ("Button".to_owned(), "Add playlist".to_owned()));
    keys(cx, "tab");
    assert_eq!(on(cx), ("Button".to_owned(), "After".to_owned()));
    keys(cx, "shift-tab shift-tab");
    assert_eq!(on(cx), tab(FIRST));
    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn left_and_right_show_each_playlist(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second", "third"]);
    keys(cx, "tab tab");
    let viewed = |cx: &VisualTestContext| {
        cx.read_entity(&harness.rig.viewed, |viewed, _| match viewed {
            crate::models::Viewed::Playlist(chosen) => *chosen,
            crate::models::Viewed::Selection => None,
        })
    };

    keys(cx, "right");
    assert_eq!(viewed(cx), Some(harness.ids()[1]));
    assert_eq!(on(cx), tab("second"));
    keys(cx, "right right");
    assert_eq!(on(cx), tab("third"), "no further than the last");
    keys(cx, "left");
    assert_eq!(on(cx), tab("second"));
    keys(cx, "home");
    assert_eq!(on(cx), tab(FIRST));
    keys(cx, "end");
    assert_eq!(on(cx), tab("third"));
    keys(cx, "pageup");
    assert_eq!(on(cx), tab(FIRST));
    keys(cx, "pagedown");
    assert_eq!(on(cx), tab("third"));
    keys(cx, "up down");
    assert_eq!(on(cx), tab("third"), "only Left and Right step");
    assert_eq!(harness.rig.sent(), [], "the active playlist is not changed");
}

#[gpui_kit::test]
fn a_tab_says_its_place_its_state_and_its_kind(app: &TestAppContext) {
    let seed = seed();
    let query = Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    let auto = block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let (harness, cx) = open_seed(app, seed);
    let first = harness.ids()[0];
    harness.rig.session.update(cx, |session, cx| {
        session.active = Some(auto);
        cx.notify();
    });
    redraw(cx);
    assert_ne!(first, auto);

    let tree = tree(cx);

    assert_eq!(
        named(&tree, "TabList", "Playlists")["orientation"],
        "Horizontal"
    );
    let list = named(&tree, "Tab", "list");
    assert_eq!(list["selected"], false);
    assert_eq!(list["position_in_set"], 1);
    assert_eq!(list["size_of_set"], 2);
    let other = named(&tree, "Tab", "auto, autoplaylist, plays next");
    assert_eq!(
        other["selected"], true,
        "the one that plays next is shown first"
    );
}

#[gpui_kit::test]
fn a_playlist_is_made_and_named_by_keys_and_the_focus_ends_in_the_tabs(app: &TestAppContext) {
    let (harness, cx) = open(app, &[]);
    keys(cx, "tab tab tab enter down enter");
    assert_eq!(
        harness.rig.sent(),
        [Command::CreatePlaylist {
            name: "New playlist".to_owned()
        }]
    );
    let made = block_on(
        harness
            .seed
            .player
            .create_playlist("New playlist".to_owned()),
    )
    .expect("made");
    harness.publish(cx);
    harness.rig.made.update(cx, |it, cx| {
        *it = Some(made);
        cx.notify();
    });
    harness.rig.viewed.update(cx, |viewed, cx| {
        *viewed = crate::models::Viewed::Playlist(Some(made));
        cx.notify();
    });
    redraw(cx);
    assert_eq!(on(cx), ("TextInput".to_owned(), "Playlist name".to_owned()));

    cx.simulate_input("mine");
    keys(cx, "enter");

    assert_eq!(
        harness.rig.sent().last(),
        Some(&Command::RenamePlaylist {
            playlist: made,
            name: "mine".to_owned()
        })
    );
    assert_eq!(on(cx), tab("New playlist"));
}

#[gpui_kit::test]
fn enter_renames_and_both_ends_of_a_rename_give_the_focus_back(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second"]);
    keys(cx, "tab tab right enter");
    assert_eq!(on(cx), ("TextInput".to_owned(), "Playlist name".to_owned()));

    cx.simulate_input("gone");
    keys(cx, "escape");
    assert_eq!(harness.rig.sent(), []);
    assert_eq!(on(cx), tab("second"));

    keys(cx, "enter");
    cx.simulate_input("kept");
    keys(cx, "enter");
    assert_eq!(
        harness.rig.sent(),
        [Command::RenamePlaylist {
            playlist: harness.ids()[1],
            name: "kept".to_owned()
        }]
    );
    assert_eq!(on(cx), tab("second"));
}

/// Opens the current tab's menu and picks its item `down` presses of the arrow from the top.
fn choose(cx: &mut VisualTestContext, menu_key: &'static str, down: usize) {
    keys(cx, menu_key);
    for _ in 0..down {
        keys(cx, "down");
    }
    keys(cx, "enter");
}

const RENAME: usize = 1;
const DELETE: usize = 2;
const MOVE_LEFT: usize = 3;
const MOVE_RIGHT: usize = 4;

#[gpui_kit::test]
fn a_menu_renames_and_moves_a_playlist_and_the_focus_stays(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second", "third"]);
    let ids = harness.ids();
    keys(cx, "tab tab right");

    choose(cx, "shift-f10", RENAME);
    assert_eq!(on(cx), ("TextInput".to_owned(), "Playlist name".to_owned()));
    keys(cx, "escape");
    assert_eq!(on(cx), tab("second"));

    choose(cx, "menu", MOVE_LEFT);
    assert_eq!(
        harness.rig.sent(),
        [Command::MovePlaylistBefore {
            playlist: ids[1],
            before: Some(ids[0])
        }]
    );
    assert_eq!(on(cx), tab("second"));

    choose(cx, "shift-f10", MOVE_RIGHT);
    assert_eq!(
        harness.rig.sent().last(),
        Some(&Command::MovePlaylistBefore {
            playlist: ids[1],
            before: None
        })
    );
    assert_eq!(on(cx), tab("second"));
}

// The menu passes over an item that cannot be chosen, and wraps, which is what tells them apart.
#[gpui_kit::test]
fn the_first_tab_cannot_move_left_and_the_last_cannot_move_right(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second"]);
    let ids = harness.ids();
    keys(cx, "tab tab");

    // Third down from the top is `Move left`, where it can be chosen.
    choose(cx, "shift-f10", MOVE_LEFT);
    assert_eq!(
        harness.rig.sent(),
        [Command::MovePlaylistBefore {
            playlist: ids[0],
            before: None
        }],
        "the first went right"
    );

    // Second up from the bottom is `Move right`, where it can be chosen.
    keys(cx, "right shift-f10 up up enter");
    assert_eq!(
        harness.rig.sent().last(),
        Some(&Command::MovePlaylistBefore {
            playlist: ids[1],
            before: Some(ids[0])
        }),
        "the last went left"
    );
}

#[gpui_kit::test]
fn a_delete_is_asked_and_answered_by_keys(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second"]);
    let ids = harness.ids();
    keys(cx, "tab tab right");
    let delete = || ("Button".to_owned(), "Delete “second”".to_owned());
    let keep = || ("Button".to_owned(), "Keep “second”".to_owned());

    // Escape from the tabs, then from a button.
    for reach in ["escape", "tab tab escape"] {
        choose(cx, "shift-f10", DELETE);
        keys(cx, reach);
        assert_eq!(on(cx), tab("second"), "{reach}");
    }
    choose(cx, "shift-f10", DELETE);
    let asked = tree(cx);
    assert!(
        of_role(&asked, "Label")
            .iter()
            .any(|aria| aria["value"] == "Delete “second”?"),
        "{asked:#}"
    );
    keys(cx, "tab");
    assert_eq!(on(cx), delete());
    keys(cx, "tab");
    assert_eq!(on(cx), keep());
    keys(cx, "enter");
    assert_eq!(on(cx), tab("second"));
    assert_eq!(harness.rig.sent(), [], "kept");

    for press in ["enter", "space"] {
        choose(cx, "shift-f10", DELETE);
        keys(cx, "tab");
        assert_eq!(on(cx), delete());
        keys(cx, press);
        assert_eq!(
            harness.rig.sent().last(),
            Some(&Command::DeletePlaylist { playlist: ids[1] }),
            "{press}"
        );
        assert_eq!(on(cx), tab("second"), "until the player has deleted it");
    }
    block_on(harness.seed.player.delete_playlist(ids[1])).expect("deleted");
    harness.publish(cx);
    assert_eq!(on(cx), tab(FIRST));
}

#[gpui_kit::test]
fn a_query_that_does_not_parse_is_reported_with_its_box(app: &TestAppContext) {
    let (harness, cx) = open(app, &[]);
    keys(cx, "tab tab tab enter down down enter");
    assert_eq!(
        on(cx),
        (
            "TextInput".to_owned(),
            "Query of the new autoplaylist".to_owned()
        )
    );

    cx.simulate_input("title:(");
    keys(cx, "enter");

    let tree = tree(cx);
    let errors = of_role(&tree, "Alert");
    assert_eq!(errors.len(), 1, "{tree:#}");
    let error = errors[0]["label"].as_str().expect("its text");
    assert_ne!(error, "");
    assert_eq!(
        on(cx),
        (
            "TextInput".to_owned(),
            format!("Query of the new autoplaylist: {error}")
        )
    );
    assert_eq!(harness.rig.sent(), []);

    keys(cx, "escape");
    assert_eq!(on(cx), tab(FIRST));
}

#[gpui_kit::test]
fn nothing_a_tab_says_takes_the_list_keys_from_its_box(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second"]);
    keys(cx, "tab tab enter");
    cx.simulate_input("ab");

    keys(cx, "home shift-f10 up down escape");

    assert_eq!(on(cx), tab(FIRST), "nothing moved from under the box");
    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn a_playlist_deleted_elsewhere_while_it_is_renamed_leaves_the_focus_in_the_tabs(
    app: &TestAppContext,
) {
    let (harness, cx) = open(app, &["second"]);
    keys(cx, "tab tab right enter");

    block_on(harness.seed.player.delete_playlist(harness.ids()[1])).expect("deleted");
    harness.publish(cx);

    assert_eq!(on(cx), tab(FIRST));
}

#[gpui_kit::test]
fn opening_a_name_box_answers_the_delete_question_with_keeping(app: &TestAppContext) {
    let (_harness, cx) = open(app, &["second"]);
    keys(cx, "tab tab right");

    choose(cx, "shift-f10", DELETE);
    keys(cx, "enter enter");

    let tree = tree(cx);
    assert!(
        of_role(&tree, "Button")
            .iter()
            .all(|aria| aria["label"] != "Keep “second”"),
        "{tree:#}"
    );
}

#[gpui_kit::test]
fn a_change_elsewhere_leaves_the_box_and_the_menu_their_focus(app: &TestAppContext) {
    let (harness, cx) = open(app, &["second"]);
    keys(cx, "tab tab enter");

    harness.publish(cx);
    assert_eq!(on(cx).0, "TextInput");

    keys(cx, "escape shift-f10 down");
    harness.publish(cx);
    keys(cx, "enter");
    assert_eq!(on(cx).0, "TextInput", "the menu was still there to rename");
}

#[gpui_kit::test]
fn a_playlist_deleted_while_it_is_asked_about_takes_the_focus_from_nothing_else(
    app: &TestAppContext,
) {
    let (harness, cx) = open(app, &["second"]);
    keys(cx, "tab tab right");
    choose(cx, "shift-f10", DELETE);
    keys(cx, "shift-tab");
    assert_eq!(on(cx), ("Button".to_owned(), "Before".to_owned()));

    block_on(harness.seed.player.delete_playlist(harness.ids()[1])).expect("deleted");
    harness.publish(cx);

    assert_eq!(on(cx), ("Button".to_owned(), "Before".to_owned()));
}

/// More playlists than fit the window: the seeded one and 40 after it.
fn open_many(app: &TestAppContext) -> (Harness, &mut VisualTestContext) {
    let names: Vec<_> = (1..=40)
        .map(|number| format!("playlist {number}"))
        .collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    open(app, &names)
}

const FIRST_TAB: &str = "tab-0";
const LAST_TAB: &str = "tab-40";

/// Whether all of what `selector` names is within the strip of tabs.
fn in_view(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    let strip = cx.debug_bounds("tab-strip").expect("the strip is drawn");
    let bounds = cx.debug_bounds(selector).expect("drawn");
    let window = cx.update(|window, _| window.viewport_size());
    bounds.left() >= strip.left() && bounds.right() <= strip.right().min(window.width)
}

/// Turns the wheel of a mouse, which has no sideways, over the strip.
fn wheel(cx: &mut VisualTestContext, pixels: f32) {
    let position = cx
        .debug_bounds("tab-strip")
        .expect("the strip is drawn")
        .center();
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(pixels))),
        ..ScrollEvent::default()
    });
    redraw(cx);
}

#[gpui_kit::test]
fn going_to_a_tab_by_key_brings_it_into_view(app: &TestAppContext) {
    let (_harness, cx) = open_many(app);
    assert!(!in_view(cx, LAST_TAB), "the tabs do not all fit");
    keys(cx, "tab tab");

    keys(cx, "end");
    assert!(in_view(cx, LAST_TAB));
    assert!(!in_view(cx, FIRST_TAB));

    keys(cx, "home");
    assert!(in_view(cx, FIRST_TAB));

    for _ in 0..30 {
        keys(cx, "right");
    }
    assert!(in_view(cx, "tab-30"), "a step to the right");
    for _ in 0..28 {
        keys(cx, "left");
    }
    assert!(in_view(cx, "tab-2"), "a step to the left");
}

#[gpui_kit::test]
fn a_playlist_shown_or_moved_elsewhere_is_brought_into_view(app: &TestAppContext) {
    let (harness, cx) = open_many(app);
    let ids = harness.ids();
    let show = |cx: &mut VisualTestContext, playlist| {
        harness.rig.viewed.update(cx, |viewed, cx| {
            *viewed = crate::models::Viewed::Playlist(Some(playlist));
            cx.notify();
        });
        redraw(cx);
    };

    show(cx, ids[40]);
    assert!(in_view(cx, LAST_TAB));
    show(cx, ids[0]);
    assert!(in_view(cx, FIRST_TAB));

    block_on(harness.seed.player.move_playlist_before(ids[0], None)).expect("moved");
    harness.publish(cx);
    assert!(in_view(cx, LAST_TAB), "the shown one is now the last");
}

#[gpui_kit::test]
fn the_wheel_scrolls_the_strip_and_a_change_elsewhere_leaves_it_there(app: &TestAppContext) {
    let (harness, cx) = open_many(app);
    keys(cx, "tab tab");

    wheel(cx, -100_000.0);
    assert!(in_view(cx, LAST_TAB));
    harness.publish(cx);
    assert!(in_view(cx, LAST_TAB), "the shown tab does not pull it back");

    keys(cx, "home");
    assert!(
        in_view(cx, FIRST_TAB),
        "a key for the tab already shown does"
    );

    wheel(cx, -100_000.0);
    keys(cx, "shift-f10 escape");
    assert!(in_view(cx, FIRST_TAB), "so does its menu");
}

#[gpui_kit::test]
fn what_a_tab_asks_is_brought_into_view(app: &TestAppContext) {
    let (_harness, cx) = open_many(app);
    keys(cx, "tab tab end enter");
    assert!(in_view(cx, LAST_TAB), "the name box");

    keys(cx, "escape");
    choose(cx, "shift-f10", DELETE);
    assert!(in_view(cx, LAST_TAB), "the delete question");
}

#[gpui_kit::test]
fn the_plus_stays_in_view_however_many_tabs_there_are(app: &TestAppContext) {
    let (_harness, cx) = open_many(app);
    keys(cx, "tab tab end");

    let plus = cx.debug_bounds("add-menu").expect("the plus is drawn");
    let window = cx.update(|window, _| window.viewport_size());

    assert!(plus.size.width > px(0.0));
    assert!(plus.right() <= window.width, "{plus:?}");
}

#[gpui_kit::test]
fn the_shown_tab_stays_in_view_when_it_grows_in_place(app: &TestAppContext) {
    let (harness, cx) = open_many(app);
    let last = harness.ids()[40];
    keys(cx, "tab tab end");

    harness.rig.session.update(cx, |session, cx| {
        session.active = Some(last);
        cx.notify();
    });
    redraw(cx);
    assert!(in_view(cx, LAST_TAB), "with the mark of what plays next");

    let long = "a name much longer than the one it takes the place of".to_owned();
    block_on(harness.seed.player.rename_playlist(last, long)).expect("renamed");
    harness.publish(cx);
    assert!(in_view(cx, LAST_TAB), "with a longer name");
}
