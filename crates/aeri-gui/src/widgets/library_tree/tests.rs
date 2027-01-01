use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use aeri_script::Fallbacks;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, WindowOptions, point, px,
};
use serde_json::Value;

use super::{LibraryTree, arrow};
use crate::browse::Part;
use crate::commands::Command;
use crate::testing::{
    Rig, add_to_playlist, browse_rig, click, opened, pick_from_menu, playlists,
    queue_and_one_put_ahead, redraw,
};
use crate::tokens;
use crate::widget::Widget as _;
use crate::widgets::add_to::Destination;
use crate::widgets::list::tests::{
    Between, SPARSE_KEYS, button_focused, keys, marked_row, of_role, reported_focus, tree,
};

fn harness(app: &mut TestAppContext) -> (Rig, Entity<LibraryTree>, &mut VisualTestContext) {
    let rig = browse_rig(app);
    let models = rig.models.clone();
    let table: toml::Table = "levels = ['{albumartist}', '{album}']"
        .parse()
        .expect("TOML");
    let levels = LibraryTree::settings(&table, &Fallbacks::default()).expect("settings read");
    let (view, cx) =
        app.add_window_view(|window, cx| LibraryTree::new(levels, &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn shown(cx: &VisualTestContext, view: &Entity<LibraryTree>) -> Vec<(Vec<String>, usize)> {
    cx.read_entity(view, |view, _| {
        aeri_layout::visible(&view.roots, view.levels.len(), &view.below, &view.open)
            .into_iter()
            .map(|node| {
                (
                    node.path.iter().map(ToString::to_string).collect(),
                    node.count,
                )
            })
            .collect()
    })
}

fn path(values: &[&str]) -> Vec<Arc<str>> {
    values.iter().map(|value| (*value).into()).collect()
}

#[gpui_kit::test]
fn the_first_level_is_listed_with_counts_and_nothing_below_it(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);

    assert_eq!(
        shown(cx, &view),
        [
            (vec!["Cher".to_owned()], 3),
            (vec!["Mötley Crüe".to_owned()], 2),
            (vec!["Nails".to_owned()], 1),
        ]
    );
}

#[gpui_kit::test]
fn opening_a_node_counts_the_level_below_it_among_its_tracks(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);

    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();

    let nodes = shown(cx, &view);
    assert_eq!(nodes[1], (vec!["Cher".to_owned(), "Believe".to_owned()], 2));
    assert_eq!(nodes[2], (vec!["Cher".to_owned(), "Closer".to_owned()], 1));
    assert_eq!(nodes.len(), 5, "the other roots are still there");

    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    assert_eq!(shown(cx, &view).len(), 3, "closing hides them again");
}

#[gpui_kit::test]
fn only_the_nodes_opened_are_counted(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);

    view.update(cx, |view, cx| view.toggle(&path(&["Nails"]), cx));
    cx.run_until_parked();

    let counted = cx.read_entity(&view, |view, _| view.below.len());
    assert_eq!(counted, 1);
}

#[gpui_kit::test]
fn choosing_a_node_chooses_its_tracks_and_a_branch_chooses_all_of_it(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let chosen = |cx: &VisualTestContext| {
        cx.read_entity(&rig.browse, |browse, _| {
            browse.chosen().map_or(0, |t| t.len())
        })
    };

    view.update(cx, |view, cx| view.choose(Some(path(&["Cher"])), cx));
    cx.run_until_parked();
    assert_eq!(chosen(cx), 3);

    view.update(cx, |view, cx| {
        view.choose(Some(path(&["Cher", "Believe"])), cx);
    });
    cx.run_until_parked();
    assert_eq!(chosen(cx), 2);

    view.update(cx, |view, cx| view.choose(None, cx));
    cx.run_until_parked();
    assert_eq!(chosen(cx), 0);
}

#[gpui_kit::test]
fn a_node_with_quotes_and_non_ascii_letters_is_chosen_exactly(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    view.update(cx, |view, cx| {
        view.choose(Some(path(&["Mötley Crüe", "Don't Stop"])), cx);
    });
    cx.run_until_parked();

    let titles: Vec<String> = cx.read_entity(&rig.browse, |browse, _| {
        browse.chosen().map_or_else(Vec::new, |tracks| {
            tracks
                .iter()
                .map(|t| t.tags.title().unwrap_or_default().to_owned())
                .collect()
        })
    });
    assert_eq!(titles, ["Say \"hi\"", "Wild"]);
}

#[gpui_kit::test]
fn a_changed_library_counts_what_was_open_again(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();

    let mut fewer = crate::testing::catalog();
    fewer.truncate(2);
    rig.library.update(cx, |library, cx| {
        *library = Arc::new(aeri_player::Snapshot::from_tracks(fewer));
        cx.notify();
    });
    cx.run_until_parked();

    let nodes = shown(cx, &view);
    assert_eq!(nodes[0], (vec!["Cher".to_owned()], 2));
    assert_eq!(nodes[1], (vec!["Cher".to_owned(), "Believe".to_owned()], 2));
}

#[test]
fn settings_that_are_wrong_are_refused() {
    let read = |source: &str| {
        let table: toml::Table = source.parse().expect("TOML");
        LibraryTree::settings(&table, &Fallbacks::default()).err()
    };

    assert!(read("levels = []").is_some(), "a tree needs a level");
    assert!(read("levels = ['{album']").is_some());
    assert!(read("levels = ['album']\nsize = 2").is_some());
    assert!(read("").is_some());
    assert!(read("levels = ['album']").is_none());
}

fn node(openable: bool, open: bool) -> aeri_layout::TreeNode {
    aeri_layout::TreeNode {
        path: path(&["Cher"]),
        count: 3,
        depth: 0,
        openable,
        open,
    }
}

#[test]
fn the_arrow_says_whether_a_node_can_be_opened_and_is() {
    assert_eq!(arrow(&node(false, false)), "");
    assert_eq!(arrow(&node(true, false)), "▸");
    assert_eq!(arrow(&node(true, true)), "▾");
}

#[gpui_kit::test]
fn one_click_chooses_a_node_and_two_send_it_to_a_new_playlist(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let cher = node(true, false);

    view.update(cx, |view, cx| view.clicked(&cher, 1, cx));
    cx.run_until_parked();
    assert!(cx.read_entity(&view, |view, _| view.is_chosen(&cher.path)));
    assert_eq!(rig.sent(), []);

    view.update(cx, |view, cx| view.clicked(&cher, 2, cx));
    cx.run_until_parked();
    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Cher");
    assert_eq!(tracks.len(), 3);
    assert_eq!(*play, Some(0));
}

#[gpui_kit::test]
fn a_double_click_on_a_node_that_is_not_chosen_sends_its_own_tracks(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.choose(Some(path(&["Cher"])), cx));
    cx.run_until_parked();
    let nails = aeri_layout::TreeNode {
        path: path(&["Nails"]),
        ..node(true, false)
    };

    view.update(cx, |view, cx| view.clicked(&nails, 2, cx));
    cx.run_until_parked();

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { tracks, .. }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(tracks.len(), 1);
}

/// The middle of the node at `index`.
fn row(index: u8) -> Point<Pixels> {
    point(px(100.0), tokens::ROW_HEIGHT * (f32::from(index) + 0.5))
}

#[gpui_kit::test]
fn the_menu_adds_a_node_to_the_playlist_picked_and_chooses_nothing(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let (state, other) = playlists();
    rig.session.update(cx, |session, _| *session = state);
    view.update(cx, |view, cx| view.choose(Some(path(&["Cher"])), cx));
    redraw(cx);

    add_to_playlist(cx, row(2), 2);

    let sent = rig.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    assert_eq!(*playlist, other, "the autoplaylist is not offered");
    assert_eq!(tracks.len(), 1, "Nails holds one track");
    assert!(cx.read_entity(&view, |view, _| view.is_chosen(&path(&["Cher"]))));
    assert_eq!(
        cx.read_entity(&rig.browse, |b, _| b.chosen().map(|t| t.len())),
        Some(3)
    );
}

#[gpui_kit::test]
fn the_menu_sends_a_node_to_a_new_playlist_named_after_its_path(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    redraw(cx);

    add_to_playlist(cx, row(2), 0);

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Cher — Closer");
    assert_eq!(tracks.len(), 1);
    assert_eq!(*play, None);
}

#[gpui_kit::test]
fn a_node_holds_only_what_the_search_and_the_filters_leave_it(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let search = aeri_script::Query::parse("title:love", &Fallbacks::default()).expect("a query");
    rig.browse
        .update(cx, |browse, cx| browse.set(Part::Search, Some(search), cx));
    cx.run_until_parked();

    view.update(cx, |view, cx| {
        view.add(&path(&["Cher"]), Destination::New, cx);
    });
    cx.run_until_parked();

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { tracks, .. }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(tracks.len(), 1);
}

/// Publishes `tracks` as the library, without letting anything be counted.
fn publish(cx: &mut VisualTestContext, rig: &Rig, tracks: Vec<Arc<aeri_core::Track>>) {
    rig.library.update(cx, |library, cx| {
        *library = Arc::new(aeri_player::Snapshot::from_tracks(tracks));
        cx.notify();
    });
}

#[gpui_kit::test]
fn open_nodes_keep_their_children_until_the_new_counts_arrive(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();
    let before = shown(cx, &view);

    publish(cx, &rig, crate::testing::catalog().split_off(1));

    assert_eq!(shown(cx, &view), before);
    cx.run_until_parked();
    assert_eq!(
        shown(cx, &view)[1],
        (vec!["Cher".to_owned(), "Believe".to_owned()], 1)
    );
}

#[gpui_kit::test]
fn a_changed_library_leaves_the_tree_scrolled_where_it_was(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();
    // Room for two rows of the five.
    cx.simulate_resize(gpui_kit::size(px(300.0), tokens::ROW_HEIGHT * 2.0));
    redraw(cx);
    let offset = |cx: &VisualTestContext| {
        cx.read_entity(&view, |view, _| {
            view.scroll.0.borrow().base_handle.offset().y
        })
    };
    view.update(cx, |view, cx| {
        view.scroll
            .scroll_to_item(4, gpui_kit::ScrollStrategy::Bottom);
        cx.notify();
    });
    redraw(cx);
    let scrolled = offset(cx);
    assert!(scrolled < px(0.0), "scrolled down, got {scrolled:?}");

    publish(cx, &rig, crate::testing::catalog());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(offset(cx), scrolled, "while the counts are found");

    redraw(cx);
    assert_eq!(offset(cx), scrolled, "when they have arrived");
}

#[gpui_kit::test]
fn a_node_closed_while_the_library_changes_is_counted_again_when_opened(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();

    publish(cx, &rig, crate::testing::catalog().split_off(1));
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();

    assert_eq!(
        shown(cx, &view)[1],
        (vec!["Cher".to_owned(), "Believe".to_owned()], 1)
    );
}

#[gpui_kit::test]
fn the_menu_queues_a_nodes_tracks(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);
    redraw(cx);
    let at = row(2);

    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }

    let sent = rig.sent();
    let [Command::EnqueueTracks { tracks, .. }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!(tracks.len(), 1);
}

#[gpui_kit::test]
fn play_next_puts_a_nodes_tracks_ahead_of_the_queue_each_time(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);
    let [one, two] = queue_and_one_put_ahead();

    for queue in [&one, &two] {
        rig.session
            .update(cx, |session, _| session.queue = Arc::clone(queue));
        redraw(cx);
        pick_from_menu(cx, row(2), 2);
    }

    let sent = rig.sent();
    let places: Vec<_> = sent
        .iter()
        .map(|command| match command {
            Command::EnqueueTracks { tracks, before } => (tracks.len(), *before),
            other => panic!("tracks are queued, got {other:?}"),
        })
        .collect();
    assert_eq!(places, [(1, Some(one[0].id)), (1, Some(two[0].id))]);
}

/// The tree between two buttons, with a `keys.toml` that names none of its keys, and a session
/// with playlists.
fn keyboard(app: &TestAppContext) -> (Rig, Entity<LibraryTree>, &mut VisualTestContext) {
    keyboard_as_high_as(app, 8.0)
}

/// [`keyboard`], with the tree `rows` rows high.
fn keyboard_as_high_as(
    app: &TestAppContext,
    rows: f32,
) -> (Rig, Entity<LibraryTree>, &mut VisualTestContext) {
    let rig = browse_rig(app);
    let (state, _) = playlists();
    app.update(|cx| rig.session.update(cx, |session, _| *session = state));
    let keymap =
        aeri_layout::Keymap::parse(SPARSE_KEYS, &crate::actions::ids(), &crate::keys::CONTEXTS)
            .expect("the keys parse");
    app.update(|cx| crate::keys::bind(&keymap, cx).expect("they are spelled right"));
    let view = Rc::new(RefCell::new(None));
    let (held, models) = (Rc::clone(&view), rig.models.clone());
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let table: toml::Table = "levels = ['{albumartist}', '{album}']"
            .parse()
            .expect("TOML");
        let levels = LibraryTree::settings(&table, &Fallbacks::default()).expect("settings read");
        let view = cx.new(|cx| LibraryTree::new(levels, &models, window, cx));
        *held.borrow_mut() = Some(view.clone());
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Between {
                view,
                focus,
                height: Rc::new(Cell::new(rows)),
            }
        })
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    let view = view.borrow().clone().expect("built");
    (rig, view, cx)
}

/// Presses `strokes`, letting what each one starts finish.
fn press(cx: &mut VisualTestContext, strokes: &str) {
    keys(cx, strokes);
    cx.run_until_parked();
    redraw(cx);
}

fn current(cx: &VisualTestContext, view: &Entity<LibraryTree>) -> Vec<String> {
    cx.read_entity(view, |view, _| {
        view.current_node().map_or_else(Vec::new, |node| {
            node.path.iter().map(ToString::to_string).collect()
        })
    })
}

fn chosen(cx: &VisualTestContext, view: &Entity<LibraryTree>) -> Option<Vec<String>> {
    cx.read_entity(view, |view, _| {
        view.chosen
            .as_ref()
            .map(|path| path.iter().map(ToString::to_string).collect())
    })
}

fn chosen_tracks(cx: &VisualTestContext, rig: &Rig) -> Option<usize> {
    cx.read_entity(&rig.browse, |browse, _| browse.chosen().map(|t| t.len()))
}

#[gpui_kit::test]
fn tab_reaches_the_tree_once_and_the_first_arrow_chooses(app: &TestAppContext) {
    let (rig, view, cx) = keyboard(app);

    press(cx, "tab tab");
    assert!(marked_row(cx).is_some(), "the current node shows");
    assert_eq!(current(cx, &view), ["Cher"]);
    assert_eq!(chosen(cx, &view), None);
    assert_eq!(chosen_tracks(cx, &rig), None);
    press(cx, "tab");
    assert!(button_focused(cx, "after"), "one stop for all its nodes");
    press(cx, "shift-tab");
    assert_eq!(chosen(cx, &view), None);

    press(cx, "down");
    assert_eq!(chosen(cx, &view).expect("one"), ["Mötley Crüe"]);
    assert_eq!(chosen_tracks(cx, &rig), Some(2));
    press(cx, "up");
    assert_eq!(chosen(cx, &view).expect("one"), ["Cher"]);
    press(cx, "end");
    assert_eq!(chosen(cx, &view).expect("one"), ["Nails"]);
    press(cx, "home");
    assert_eq!(chosen(cx, &view).expect("one"), ["Cher"]);
    press(cx, "pagedown");
    assert_eq!(chosen(cx, &view).expect("one"), ["Nails"]);
    press(cx, "pageup");
    assert_eq!(chosen(cx, &view).expect("one"), ["Cher"]);
    assert_eq!(rig.sent(), [], "moving plays nothing");
}

#[gpui_kit::test]
fn the_frame_is_on_the_current_node_and_the_tree_scrolls_to_it(app: &TestAppContext) {
    let (_, view, cx) = keyboard_as_high_as(app, 2.0);
    // A list under a button, so its first row is where column titles would be.
    let (first, second) = (Some(-1.0), Some(0.0));

    press(cx, "tab tab");
    assert_eq!(marked_row(cx), first);
    press(cx, "down");
    assert_eq!(marked_row(cx), second);
    press(cx, "end");
    assert_eq!(current(cx, &view), ["Nails"]);
    assert_eq!(marked_row(cx), second, "scrolled down to it");
    press(cx, "home");
    assert_eq!(marked_row(cx), first, "and back up");
}

#[gpui_kit::test]
fn right_opens_and_left_closes_and_then_goes_to_the_parent(app: &TestAppContext) {
    let (_, view, cx) = keyboard(app);
    press(cx, "tab tab");

    press(cx, "left");
    assert_eq!(current(cx, &view), ["Cher"], "a root has no parent");
    press(cx, "right");
    assert_eq!(shown(cx, &view).len(), 5);
    assert_eq!(chosen(cx, &view), None, "opening chooses nothing");
    press(cx, "right");
    assert_eq!(current(cx, &view), ["Cher"]);

    press(cx, "down down");
    assert_eq!(current(cx, &view), ["Cher", "Closer"]);
    press(cx, "right");
    assert_eq!(shown(cx, &view).len(), 5, "the last level does not open");
    press(cx, "left");
    assert_eq!(current(cx, &view), ["Cher"]);
    assert_eq!(chosen(cx, &view).expect("one"), ["Cher"]);
    press(cx, "left");
    assert_eq!(shown(cx, &view).len(), 3);
    assert_eq!(current(cx, &view), ["Cher"]);
}

#[gpui_kit::test]
fn enter_plays_the_current_nodes_own_tracks(app: &TestAppContext) {
    let (rig, _, cx) = keyboard(app);

    press(cx, "tab tab end enter");

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Nails");
    assert_eq!(tracks.len(), 1);
    assert_eq!(*play, Some(0));
}

#[gpui_kit::test]
fn every_item_of_a_nodes_menu_is_reached_and_picked_by_keys(app: &TestAppContext) {
    let (rig, view, cx) = keyboard(app);
    // Something is queued, so that `Play next` and `Add to queue` differ.
    let [queue, _] = queue_and_one_put_ahead();
    rig.session
        .update(cx, |session, _| session.queue = Arc::clone(&queue));
    press(cx, "tab tab end");

    press(cx, "shift-f10 down right enter");
    press(cx, "shift-f10 down right down enter");
    press(cx, "menu down down enter");
    press(cx, "shift-f10 down down down enter");

    let sent = rig.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [
                Command::SendToNewPlaylist { play: None, .. },
                Command::Append { .. },
                Command::EnqueueTracks {
                    before: Some(_),
                    ..
                },
                Command::EnqueueTracks { before: None, .. },
            ]
        ),
        "{sent:?}"
    );
    press(cx, "up");
    assert_eq!(current(cx, &view), ["Mötley Crüe"], "the focus came back");
}

#[gpui_kit::test]
fn a_click_makes_a_node_current_and_the_keys_go_on_from_it(app: &TestAppContext) {
    let (_, view, cx) = keyboard(app);
    // The second node, under the button.
    let second = cx.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
        window.find("before").bounds().bottom()
    }) + tokens::ROW_HEIGHT * 1.5;

    click(cx, point(px(100.0), second));
    press(cx, "down");

    assert_eq!(current(cx, &view), ["Nails"]);
}

#[gpui_kit::test]
fn the_current_node_stays_current_when_the_library_changes(app: &TestAppContext) {
    let (rig, view, cx) = keyboard(app);
    press(cx, "tab tab right down down");
    assert_eq!(current(cx, &view), ["Cher", "Closer"]);

    // Without the first track the nodes are counted again.
    publish(cx, &rig, crate::testing::catalog().split_off(1));
    cx.run_until_parked();
    assert_eq!(current(cx, &view), ["Cher", "Closer"]);

    let mut without = crate::testing::catalog();
    without.retain(|track| track.tags.album() != Some("Closer"));
    publish(cx, &rig, without);
    cx.run_until_parked();
    assert_eq!(current(cx, &view), ["Cher"], "its parent, when it is gone");
}

#[gpui_kit::test]
fn closing_a_node_above_the_current_one_makes_it_current(app: &TestAppContext) {
    let (_, view, cx) = keyboard(app);
    press(cx, "tab tab right down");

    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));

    assert_eq!(current(cx, &view), ["Cher"]);
}

/// The facts of the tree node called `name`.
fn node_named<'a>(tree: &'a Value, name: &str) -> &'a Value {
    of_role(tree, "TreeItem")
        .into_iter()
        .find(|aria| aria["label"] == name)
        .unwrap_or_else(|| panic!("no node called {name:?} in {tree:#}"))
}

#[gpui_kit::test]
fn the_tree_and_its_nodes_have_roles_names_levels_and_states(app: &TestAppContext) {
    let (_, _, cx) = keyboard(app);
    press(cx, "tab tab right down");

    let tree = tree(cx);

    assert_eq!(of_role(&tree, "Tree")[0]["label"], "Library");
    let cher = node_named(&tree, "Cher, 3 tracks");
    assert_eq!(
        (&cher["level"], &cher["expanded"], &cher["selected"]),
        (&1.into(), &true.into(), &false.into())
    );
    let believe = node_named(&tree, "Believe, 2 tracks");
    assert_eq!(
        (&believe["level"], &believe["selected"]),
        (&2.into(), &true.into())
    );
    assert!(
        believe["expanded"].is_null(),
        "the last level does not open"
    );
    assert_eq!(node_named(&tree, "Nails, 1 track")["expanded"], false);
    assert_eq!(reported_focus(&tree)["label"], "Believe, 2 tracks");
}
