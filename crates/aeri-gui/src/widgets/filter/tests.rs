use std::sync::Arc;

use aeri_core::Track;
use aeri_script::{Fallbacks, Query};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, point, px,
};

use super::{Filter, is_chosen};
use crate::commands::Command;
use crate::testing::{
    Rig, add_to_playlist, browse_rig, pick_from_menu, playlists, press, queue_and_one_put_ahead,
    redraw,
};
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

/// The titles of the catalog by artist, album and number, which is not the order the library
/// holds them in.
const IN_ORDER: [&str; 6] = ["Believe", "Love", "Hate", "Say \"hi\"", "Wild", "Love"];

fn titles(tracks: &[Arc<Track>]) -> Vec<&str> {
    tracks
        .iter()
        .map(|track| track.tags.title().unwrap_or_default())
        .collect()
}

/// The middle of the first row.
fn all_row() -> Point<Pixels> {
    point(px(100.0), tokens::ROW_HEIGHT * 0.5)
}

fn pick_add_to_queue(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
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
    rig.browse.update(cx, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(search), cx);
    });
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
fn a_double_click_on_all_sends_the_library_and_plays_it(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);

    press(cx, all_row(), Modifiers::none(), 2);
    redraw(cx);

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Library");
    assert_eq!(titles(tracks), IN_ORDER);
    assert_eq!(*play, Some(0));
    assert_eq!(chosen_len(cx, &rig), 0, "nothing is chosen");
}

#[gpui_kit::test]
fn all_gives_what_the_other_parts_choose(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let search = Query::parse("title:love", &Fallbacks::default()).expect("a query");
    rig.browse.update(cx, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(search), cx);
    });

    view.update(cx, |view, cx| view.clicked(None, 2, cx));
    cx.run_until_parked();

    let sent = rig.sent();
    let [Command::SendToNewPlaylist { tracks, .. }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(tracks.len(), 2);
}

#[gpui_kit::test]
fn the_menu_of_all_adds_the_library_to_the_playlist_picked(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);
    let (state, other) = playlists();
    rig.session.update(cx, |session, _| *session = state);
    redraw(cx);
    let viewed = cx.read_entity(&rig.viewed, |viewed, _| *viewed);

    add_to_playlist(cx, all_row(), 2);

    let sent = rig.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    assert_eq!(*playlist, other);
    assert_eq!(titles(tracks), IN_ORDER);
    assert_eq!(chosen_len(cx, &rig), 0, "nothing is chosen");
    assert_eq!(cx.read_entity(&rig.viewed, |viewed, _| *viewed), viewed);
}

#[gpui_kit::test]
fn the_menu_of_all_queues_the_library(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);
    let viewed = cx.read_entity(&rig.viewed, |viewed, _| *viewed);

    pick_add_to_queue(cx, all_row());

    let sent = rig.sent();
    let [Command::EnqueueTracks { tracks, .. }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!(titles(tracks), IN_ORDER);
    assert_eq!(chosen_len(cx, &rig), 0, "nothing is chosen");
    assert_eq!(cx.read_entity(&rig.viewed, |viewed, _| *viewed), viewed);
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
    pick_add_to_queue(cx, point(px(100.0), tokens::ROW_HEIGHT * 3.5));

    let sent = rig.sent();
    let [Command::EnqueueTracks { tracks, .. }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!(tracks.len(), 2);
}

#[gpui_kit::test]
fn play_next_puts_a_values_tracks_ahead_of_the_queue_each_time(app: &mut TestAppContext) {
    let (rig, _view, cx) = harness(app);
    let [one, two] = queue_and_one_put_ahead();

    for queue in [&one, &two] {
        rig.session
            .update(cx, |session, _| session.queue = Arc::clone(queue));
        redraw(cx);
        pick_from_menu(cx, point(px(100.0), tokens::ROW_HEIGHT * 3.5), 2);
    }

    let sent = rig.sent();
    let places: Vec<_> = sent
        .iter()
        .map(|command| match command {
            Command::EnqueueTracks { tracks, before } => (tracks.len(), *before),
            other => panic!("tracks are queued, got {other:?}"),
        })
        .collect();
    assert_eq!(places, [(2, Some(one[0].id)), (2, Some(two[0].id))]);
}
