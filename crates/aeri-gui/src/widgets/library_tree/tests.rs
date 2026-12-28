use std::sync::Arc;

use aeri_script::Fallbacks;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, point, px,
};

use super::{LibraryTree, arrow};
use crate::browse::Part;
use crate::commands::Command;
use crate::testing::{
    Rig, add_to_playlist, browse_rig, pick_from_menu, playlists, queue_and_one_put_ahead, redraw,
};
use crate::tokens;
use crate::widget::Widget as _;
use crate::widgets::add_to::Destination;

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
