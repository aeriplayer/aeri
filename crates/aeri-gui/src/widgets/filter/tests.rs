use std::sync::Arc;

use aeri_script::{Fallbacks, Query};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
};

use super::{Filter, is_chosen};
use crate::browse::Part;
use crate::commands::Command;
use crate::testing::{Rig, add_to_playlist, browse_rig, playlists, redraw};
use crate::tokens;
use crate::widget::Widget as _;
use crate::widgets::add_to::Destination;

fn harness(app: &mut TestAppContext) -> (Rig, Entity<Filter>, &mut VisualTestContext) {
    let rig = browse_rig(app);
    let models = rig.models.clone();
    let table: toml::Table = "key = '{genre}'".parse().expect("TOML");
    let key = Filter::settings(&table, &Fallbacks::default()).expect("settings read");
    let (view, cx) = app.add_window_view(|window, cx| Filter::new(key, &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn values(cx: &VisualTestContext, view: &Entity<Filter>) -> Vec<(String, usize)> {
    cx.read_entity(view, |view, _| {
        view.values
            .iter()
            .map(|(value, count)| (value.to_string(), *count))
            .collect()
    })
}

fn chosen_len(cx: &VisualTestContext, rig: &Rig) -> usize {
    cx.read_entity(&rig.browse, |browse, _| {
        browse.chosen().map_or(0, |tracks| tracks.len())
    })
}

#[gpui_kit::test]
fn the_values_of_the_key_are_listed_with_their_counts(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);

    assert_eq!(
        values(cx, &view),
        [("Metal".into(), 1), ("Pop".into(), 3), ("Rock".into(), 2)]
    );
}

#[gpui_kit::test]
fn choosing_a_value_chooses_its_tracks_and_choosing_it_again_lets_go(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    view.update(cx, |view, cx| view.choose(Some(Arc::from("Pop")), cx));
    cx.run_until_parked();
    assert_eq!(chosen_len(cx, &rig), 3);

    view.update(cx, |view, cx| view.choose(Some(Arc::from("Pop")), cx));
    cx.run_until_parked();
    assert_eq!(chosen_len(cx, &rig), 0);
}

#[gpui_kit::test]
fn what_the_other_parts_choose_narrows_the_counts_but_its_own_choice_does_not(
    app: &mut TestAppContext,
) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.choose(Some(Arc::from("Pop")), cx));
    cx.run_until_parked();
    assert_eq!(
        values(cx, &view).len(),
        3,
        "its own choice leaves the list whole"
    );

    let search = Query::parse("title:love", &Fallbacks::default()).expect("a query");
    rig.browse
        .update(cx, |browse, cx| browse.set(Part::Search, Some(search), cx));
    cx.run_until_parked();

    assert_eq!(values(cx, &view), [("Metal".into(), 1), ("Pop".into(), 1)]);
}

#[gpui_kit::test]
fn the_list_is_counted_again_only_when_what_it_counts_in_changes(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let counted = cx.read_entity(&view, |view, _| {
        view.counted_in.as_ref().map(|(_, scope)| scope.clone())
    });

    view.update(cx, |view, cx| view.choose(Some(Arc::from("Pop")), cx));
    cx.run_until_parked();

    let after = cx.read_entity(&view, |view, _| {
        view.counted_in.as_ref().map(|(_, scope)| scope.clone())
    });
    assert!(counted == after, "its own choice is not a change of scope");
    drop(rig);
}

#[test]
fn settings_that_are_wrong_are_refused() {
    let read = |source: &str| {
        let table: toml::Table = source.parse().expect("TOML");
        Filter::settings(&table, &Fallbacks::default()).err()
    };

    assert!(read("").is_some(), "a key is needed");
    assert!(read("key = '{genre'").is_some());
    assert!(read("key = 'genre'\nsize = 3").is_some());
    assert!(read("key = 'genre'").is_none());
}

#[test]
fn a_row_is_chosen_only_when_something_is_chosen_and_it_is_that() {
    let (pop, rock): (Arc<str>, Arc<str>) = (Arc::from("Pop"), Arc::from("Rock"));

    assert!(is_chosen(Some(&pop), Some(&pop)));
    assert!(!is_chosen(Some(&pop), Some(&rock)));
    assert!(!is_chosen(Some(&pop), None));
    assert!(!is_chosen(None, None), "nothing chosen leaves (all) plain");
    assert!(!is_chosen(None, Some(&pop)));
}

#[gpui_kit::test]
fn the_list_has_a_row_for_all_and_one_for_each_value(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);

    assert_eq!(cx.read_entity(&view, |view, _| view.rows()), 4);
}

#[gpui_kit::test]
fn one_click_chooses_a_value_and_two_send_it_to_a_new_playlist(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    view.update(cx, |view, cx| view.clicked(Some(Arc::from("Pop")), 1, cx));
    cx.run_until_parked();
    assert_eq!(chosen_len(cx, &rig), 3);
    assert_eq!(rig.sent(), []);

    view.update(cx, |view, cx| view.clicked(Some(Arc::from("Pop")), 2, cx));
    cx.run_until_parked();
    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Pop");
    assert_eq!(tracks.len(), 3);
    assert_eq!(*play, Some(0));
}

#[gpui_kit::test]
fn a_double_click_on_all_sends_what_the_other_parts_choose_as_library(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    view.update(cx, |view, cx| view.clicked(None, 2, cx));
    cx.run_until_parked();
    assert_eq!(rig.sent(), [], "nothing is chosen, so nothing is sent");

    let search = Query::parse("title:love", &Fallbacks::default()).expect("a query");
    rig.browse
        .update(cx, |browse, cx| browse.set(Part::Search, Some(search), cx));
    view.update(cx, |view, cx| view.clicked(None, 2, cx));
    cx.run_until_parked();

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, .. }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Library");
    assert_eq!(tracks.len(), 2);
}

#[gpui_kit::test]
fn a_value_that_is_not_chosen_sends_its_own_tracks(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    view.update(cx, |view, cx| view.choose(Some(Arc::from("Pop")), cx));
    cx.run_until_parked();

    view.update(cx, |view, cx| {
        view.add(Some("Rock"), Destination::New, cx);
    });
    cx.run_until_parked();

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Rock");
    assert_eq!(tracks.len(), 2);
    assert_eq!(*play, None);
    assert_eq!(chosen_len(cx, &rig), 3, "Pop stays chosen");
}

#[gpui_kit::test]
fn the_menu_adds_a_value_to_the_playlist_picked_and_chooses_nothing(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let (state, other) = playlists();
    rig.session.update(cx, |session, _| *session = state);
    view.update(cx, |view, cx| view.choose(Some(Arc::from("Pop")), cx));
    redraw(cx);

    // The third row is `Pop`, after `(all)` and `Metal`; the fourth is `Rock`.
    add_to_playlist(cx, point(px(100.0), tokens::ROW_HEIGHT * 3.5), 2);

    let sent = rig.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    assert_eq!(*playlist, other, "the autoplaylist is not offered");
    assert_eq!(tracks.len(), 2);
    assert_eq!(chosen_len(cx, &rig), 3, "Pop stays chosen");
}

#[gpui_kit::test]
fn the_menu_queues_a_values_tracks(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);
    redraw(cx);
    let at = point(px(100.0), tokens::ROW_HEIGHT * 3.5);

    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }

    let sent = rig.sent();
    let [Command::EnqueueTracks { tracks }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!(tracks.len(), 2);
}
