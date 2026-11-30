use aeri_script::Fallbacks;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::LibraryTree;
use crate::commands::Command;
use crate::testing::{Rig, browse_rig, redraw};
use crate::widget::Widget as _;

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

fn path(values: &[&str]) -> Vec<std::sync::Arc<str>> {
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
fn the_chosen_node_is_sent_named_after_its_path(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| {
        view.choose(Some(path(&["Cher", "Closer"])), cx);
    });
    cx.run_until_parked();

    view.update(cx, |view, cx| {
        view.send(&super::node_name(&path(&["Cher", "Closer"])), true, cx);
    });

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Cher — Closer");
    assert_eq!(tracks.len(), 1);
    assert_eq!(*play, Some(0));
}

#[gpui_kit::test]
fn a_changed_library_counts_what_was_open_again(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.toggle(&path(&["Cher"]), cx));
    cx.run_until_parked();

    let mut fewer = crate::testing::catalogue();
    fewer.truncate(2);
    rig.library.update(cx, |library, cx| {
        *library = std::sync::Arc::new(aeri_player::Snapshot::from_tracks(fewer));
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
