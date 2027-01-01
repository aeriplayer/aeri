//! The queue in a headless window: clicks and keys in, commands out.

use std::sync::Arc;
use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::{PlayerState, PlaylistId, QueueId, Queued, Seek};
use aeri_script::Fallbacks;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    WindowOptions, point, px,
};

use super::QueueView;

use crate::commands::Command;
use crate::testing::{
    Library, Rig, Rooted, Seed, add_playlists, add_to_playlist, block_on, catalog, click, drag,
    labels, pick_from_menu, press, redraw, rig, rig_with_library, seed, track,
};
use crate::widget::Widget as _;

/// The view in a window, over a rig that records what it sends.
fn harness<'a>(
    app: &'a mut TestAppContext,
    state: PlayerState,
    settings: &str,
) -> (Rig, &'a mut VisualTestContext) {
    let rig = rig(app, state, PlaybackState::Stopped);
    crate::testing::bind_default_keys(app);
    let table: toml::Table = settings.parse().expect("the settings are TOML");
    let settings = QueueView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = rig.models.clone();
    let (_, cx) = app.add_window_view(|window, cx| QueueView::new(settings, &models, window, cx));
    redraw(cx);
    (rig, cx)
}

/// Publishes `change` of the state, as the player would.
fn publish(harness: &Rig, cx: &mut VisualTestContext, change: impl FnOnce(&mut PlayerState)) {
    harness.session.update(cx, |session, cx| {
        change(session);
        cx.notify();
    });
    redraw(cx);
}

fn state_of(seed: &Seed) -> PlayerState {
    seed.player.subscribe().borrow().clone()
}

/// The seed's playlist `c a b e d`, with its entries `c` and `a` queued, then a track on its
/// own, `z`.
fn queued() -> PlayerState {
    let seed = seed();
    queue_on(&seed);
    state_of(&seed)
}

/// Queues what [`queued`] does.
fn queue_on(seed: &Seed) {
    block_on(async {
        let entries = vec![seed.entries[0], seed.entries[1]];
        seed.player.enqueue(seed.playlist, entries, None).await?;
        seed.player
            .enqueue_tracks(vec![track("z", "Z", "1")], None)
            .await
    })
    .expect("queued");
}

/// Takes the front of the queue away, as playing it does.
fn play_front(state: &mut PlayerState) {
    state.queue = state
        .queue
        .iter()
        .skip(1)
        .cloned()
        .collect::<Arc<[Queued]>>();
}

const ROW: f32 = 22.0;

/// The middle of the row at `index` under the column headers.
fn row(index: u8) -> Point<Pixels> {
    point(px(100.0), px(ROW * (f32::from(index) + 1.5)))
}

/// The titles of the tracks a command queues.
fn queued_titles(command: &Command) -> Vec<String> {
    let Command::EnqueueTracks { tracks, .. } = command else {
        panic!("tracks are queued, got {command:?}");
    };
    tracks
        .iter()
        .map(|track| track.tags.title().expect("a title").to_owned())
        .collect()
}

/// The titles of the rows, found by selecting every row and queuing the selection.
fn titles(harness: &Rig, cx: &mut VisualTestContext) -> Vec<String> {
    click(cx, row(0));
    cx.simulate_keystrokes("secondary-a q");
    selected_by(harness)
}

/// The titles the last command queued.
fn selected_by(harness: &Rig) -> Vec<String> {
    queued_titles(harness.sent().last().expect("a command"))
}

/// The titles of the selected rows.
fn selected(harness: &Rig, cx: &mut VisualTestContext) -> Vec<String> {
    cx.simulate_keystrokes("q");
    selected_by(harness)
}

#[gpui_kit::test]
fn the_rows_are_what_is_queued_and_follow_the_queue_as_it_changes(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    assert_eq!(titles(&harness, cx), ["c", "a", "z"]);

    publish(&harness, cx, play_front);

    assert_eq!(titles(&harness, cx), ["a", "z"]);
}

#[gpui_kit::test]
fn the_selection_stays_on_its_places_when_the_front_one_plays(app: &mut TestAppContext) {
    let seed = seed();
    let (first, second) = (seed.entries[0], seed.entries[1]);
    block_on(
        seed.player
            .enqueue(seed.playlist, vec![first, second, first], None),
    )
    .expect("queued");
    let (harness, cx) = harness(app, state_of(&seed), "");
    click(cx, row(2));

    publish(&harness, cx, play_front);

    assert_eq!(selected(&harness, cx), ["c"]);
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&harness, cx), ["a"], "it was the second `c`");
}

#[gpui_kit::test]
fn an_empty_queue_says_so(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    // Texts of earlier frames are remembered, so the queue that has something comes first.
    assert!(!labels(cx).contains(&"The queue is empty.".to_owned()));

    publish(&harness, cx, |state| state.queue = Arc::from([]));

    assert!(labels(cx).contains(&"The queue is empty.".to_owned()));
}

#[gpui_kit::test]
fn add_to_queue_queues_a_selection_of_both_kinds_once_more_in_order(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    click(cx, row(2));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(1), secondary, 1);

    cx.simulate_keystrokes("q");

    let sent = harness.sent();
    let [command] = sent.as_slice() else {
        panic!("one command, got {sent:?}");
    };
    assert_eq!(queued_titles(command), ["a", "z"]);
}

#[gpui_kit::test]
fn the_menu_of_a_row_queues_it(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    let at = row(2);

    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }

    assert_eq!(selected_by(&harness), ["z"]);
}

/// The queue of [`queued`], with its second row and third selected, and the playlists `list`,
/// one filled by a query, and `other`, in that tab order; and the id of `other`.
fn queued_beside_playlists(app: &mut TestAppContext) -> (Rig, &mut VisualTestContext, PlaylistId) {
    let seed = seed();
    queue_on(&seed);
    let other = add_playlists(&seed);
    let (harness, cx) = harness(app, state_of(&seed), "");
    click(cx, row(1));
    press(cx, row(2), Modifiers::shift(), 1);
    (harness, cx, other)
}

#[gpui_kit::test]
fn the_menu_adds_the_selected_rows_to_the_playlist_picked(app: &mut TestAppContext) {
    let (harness, cx, other) = queued_beside_playlists(app);

    add_to_playlist(cx, row(2), 2);

    let sent = harness.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    assert_eq!(*playlist, other, "the autoplaylist is not offered");
    let titles: Vec<_> = tracks.iter().filter_map(|t| t.tags.title()).collect();
    assert_eq!(titles, ["a", "z"]);
}

#[gpui_kit::test]
fn the_menu_makes_a_new_playlist_of_the_selected_rows(app: &mut TestAppContext) {
    let (harness, cx, _) = queued_beside_playlists(app);

    add_to_playlist(cx, row(2), 0);

    let sent = harness.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Selection");
    let titles: Vec<_> = tracks.iter().filter_map(|t| t.tags.title()).collect();
    assert_eq!(titles, ["a", "z"]);
    assert_eq!(*play, None);
}

#[gpui_kit::test]
fn the_arrows_seek(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    click(cx, row(0));

    cx.simulate_keystrokes("right left");

    assert_eq!(
        harness.sent(),
        [
            Command::Seek(Seek::Forward(Duration::from_secs(5))),
            Command::Seek(Seek::Back(Duration::from_secs(5))),
        ]
    );
}

/// The places of `state`'s queue.
fn places(state: &PlayerState) -> Vec<QueueId> {
    state.queue.iter().map(|queued| queued.id).collect()
}

#[gpui_kit::test]
fn delete_removes_the_selected_places(app: &mut TestAppContext) {
    let state = queued();
    let places = places(&state);
    let (harness, cx) = harness(app, state, "");
    click(cx, row(2));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(0), secondary, 1);

    cx.simulate_keystrokes("delete");

    let places = vec![places[0], places[2]];
    assert_eq!(harness.sent(), [Command::RemoveQueued { places }]);
}

#[gpui_kit::test]
fn delete_with_nothing_selected_sends_nothing(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    click(cx, row(0));
    publish(&harness, cx, play_front);

    cx.simulate_keystrokes("delete");

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn enter_plays_the_current_row_when_nothing_is_selected(app: &mut TestAppContext) {
    let state = queued();
    let next = places(&state)[1];
    let (harness, cx) = harness(app, state, "");
    click(cx, row(0));
    publish(&harness, cx, play_front);

    cx.simulate_keystrokes("enter");

    assert_eq!(harness.sent(), [Command::PlayQueued { place: next }]);
}

#[gpui_kit::test]
fn an_empty_row_follows_the_last_to_drop_on(app: &mut TestAppContext) {
    let (_, cx) = harness(app, queued(), "");

    let top = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("queue-end").bounds().top()
    });

    assert_eq!(top, px(ROW * 4.0), "under the titles and three rows");
}

#[gpui_kit::test]
fn the_menu_of_a_row_removes_it(app: &mut TestAppContext) {
    let state = queued();
    let places = vec![places(&state)[2]];
    let (harness, cx) = harness(app, state, "");
    let at = row(2);

    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    // The last item of the menu.
    for key in ["up", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }

    assert_eq!(harness.sent(), [Command::RemoveQueued { places }]);
}

#[gpui_kit::test]
fn a_row_dragged_onto_another_moves_before_it(app: &mut TestAppContext) {
    let state = queued();
    let places = places(&state);
    let (harness, cx) = harness(app, state, "");

    drag(cx, row(2), row(0));

    assert_eq!(
        harness.sent(),
        [Command::MoveQueued {
            places: vec![places[2]],
            before: Some(places[0]),
        }]
    );
}

#[gpui_kit::test]
fn selected_rows_dragged_move_together(app: &mut TestAppContext) {
    let state = queued();
    let places = places(&state);
    let (harness, cx) = harness(app, state, "");
    click(cx, row(2));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(0), secondary, 1);

    drag(cx, row(0), row(1));

    assert_eq!(
        harness.sent(),
        [Command::MoveQueued {
            places: vec![places[0], places[2]],
            before: Some(places[1]),
        }]
    );
}

#[gpui_kit::test]
fn rows_dragged_onto_themselves_move_nothing(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, queued(), "");
    click(cx, row(0));
    press(cx, row(1), Modifiers::shift(), 1);

    drag(cx, row(0), row(1));
    drag(cx, row(1), row(0));

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn a_row_dropped_below_the_last_moves_to_the_end(app: &mut TestAppContext) {
    let state = queued();
    let places = places(&state);
    let (harness, cx) = harness(app, state, "");

    drag(cx, row(0), row(3));

    assert_eq!(
        harness.sent(),
        [Command::MoveQueued {
            places: vec![places[0]],
            before: None,
        }]
    );
}

#[gpui_kit::test]
fn enter_plays_the_focused_place(app: &mut TestAppContext) {
    let state = queued();
    let place = places(&state)[1];
    let (harness, cx) = harness(app, state, "");
    click(cx, row(0));

    cx.simulate_keystrokes("down enter");

    assert_eq!(harness.sent(), [Command::PlayQueued { place }]);
}

#[gpui_kit::test]
fn a_double_click_plays_the_row(app: &mut TestAppContext) {
    let state = queued();
    let place = places(&state)[2];
    let (harness, cx) = harness(app, state, "");

    press(cx, row(2), Modifiers::none(), 1);
    press(cx, row(2), Modifiers::none(), 2);

    assert_eq!(harness.sent(), [Command::PlayQueued { place }]);
}

#[gpui_kit::test]
fn edit_tags_opens_the_editor_on_the_selected_tracks(app: &TestAppContext) {
    let seed = seed();
    block_on(seed.player.enqueue_tracks(catalog(), None)).expect("queued");
    let rig = rig_with_library(app, state_of(&seed), PlaybackState::Stopped, catalog());
    crate::testing::bind_default_keys(app);
    let settings =
        QueueView::settings(&toml::Table::new(), &Fallbacks::default()).expect("they read");
    let models = rig.models.clone();
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| QueueView::new(settings, &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    click(cx, row(0));
    cx.simulate_keystrokes("shift-down");

    cx.simulate_keystrokes(&crate::keys::spelled("secondary-i"));
    redraw(cx);

    assert!(labels(cx).contains(&"Edit tags of 2 tracks".to_owned()));
    assert_eq!(rig.sent(), []);
}

/// The new title of every track of `state`'s queue, once the player has read them again.
fn retitled(state: &PlayerState) -> bool {
    state.queue.iter().all(|queued| {
        state
            .track(&queued.item)
            .is_some_and(|track| track.tags.title() == Some("New"))
    })
}

#[gpui_kit::test]
fn edited_tags_show_for_an_entry_and_for_a_track_on_its_own(app: &mut TestAppContext) {
    let library = Library::new(&[
        ("one.flac", "flac-picard-totals.flac"),
        ("two.flac", "flac-picard-totals.flac"),
    ]);
    library.hold(&["one.flac"]);
    let playlist = Arc::clone(&library.player.subscribe().borrow().playlists[0]);
    block_on(async {
        let entries = vec![playlist.entries()[0].id];
        library.player.enqueue(playlist.id(), entries, None).await?;
        library
            .player
            .enqueue_files(vec![library.path("two.flac")], None)
            .await
    })
    .expect("queued");
    let mut states = library.player.subscribe();
    let (harness, cx) = harness(app, states.borrow().clone(), "");

    library.apply(&library.retitle(&["one.flac", "two.flac"]));
    let edited = block_on(states.wait_for(retitled))
        .expect("the player runs")
        .clone();
    publish(&harness, cx, |state| *state = edited);

    assert_eq!(titles(&harness, cx), ["New", "New"]);
}

#[test]
fn a_column_cannot_be_sorted_by() {
    let table: toml::Table =
        r#"columns = [{ title = "Title", format = "{title}", sort = "title" }]"#
            .parse()
            .expect("TOML");

    let Err(error) = QueueView::settings(&table, &Fallbacks::default()) else {
        panic!("`sort` was accepted");
    };

    assert!(
        error.to_string().contains("unknown field `sort`"),
        "{error}"
    );
}

#[test]
fn the_default_columns_are_title_and_artist() {
    let settings =
        QueueView::settings(&toml::Table::new(), &Fallbacks::default()).expect("they read");

    let titles: Vec<&str> = settings.columns.iter().map(|c| c.title.as_ref()).collect();
    assert_eq!(titles, ["Title", "Artist"]);
}

#[gpui_kit::test]
fn an_arrow_scrolls_to_the_row_it_selects(app: &mut TestAppContext) {
    let seed = seed();
    let tracks = (0..200).map(|at| track(&format!("t{at:03}"), "A", "1"));
    block_on(seed.player.enqueue_tracks(tracks.collect(), None)).expect("queued");
    let (harness, cx) = harness(app, state_of(&seed), "");
    click(cx, row(0));
    cx.simulate_keystrokes("secondary-a down");
    redraw(cx);

    click(cx, row(0));

    let top = selected(&harness, cx);
    assert!(top[0].as_str() > "t100", "the top row is {top:?}");
}

#[gpui_kit::test]
fn play_next_queues_a_row_once_more_ahead_of_the_queue_each_time(app: &mut TestAppContext) {
    let state = queued();
    let mut again = state.clone();
    again.queue = state.queue.iter().rev().cloned().collect();
    let fronts = [state.queue[0].id, again.queue[0].id];
    let (harness, cx) = harness(app, state, "");

    pick_from_menu(cx, row(1), 2);
    publish(&harness, cx, |state| *state = again);
    pick_from_menu(cx, row(1), 2);

    let sent = harness.sent();
    let places: Vec<_> = sent
        .iter()
        .map(|command| match command {
            Command::EnqueueTracks { before, .. } => *before,
            other => panic!("tracks are queued, got {other:?}"),
        })
        .collect();
    assert_eq!(places, fronts.map(Some));
}

#[gpui_kit::test]
fn the_column_titles_have_a_role_and_a_name(app: &mut TestAppContext) {
    let columns = "columns = [{ title = 'Title', format = '{title}' }, \
                   { title = '', format = '{artist}' }]";
    let (_, cx) = harness(app, queued(), columns);

    let tree = crate::testing::tree(cx);

    assert_eq!(
        crate::testing::names(&tree, "ColumnHeader"),
        ["Column 2", "Title"]
    );
    assert!(crate::testing::names(&tree, "Row").contains(&"Column titles".to_owned()));
    let mut places: Vec<_> = crate::testing::of_role(&tree, "ColumnHeader")
        .into_iter()
        .map(|title| {
            (
                title["position_in_set"].as_u64(),
                title["size_of_set"].as_u64(),
            )
        })
        .collect();
    places.sort_unstable();
    assert_eq!(places, [(Some(1), Some(2)), (Some(2), Some(2))]);
}
