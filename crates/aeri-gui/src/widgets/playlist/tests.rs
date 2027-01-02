//! The playlist view in a headless window: clicks, keys and drags in, commands out.
//!
//! GPUI's test scheduler cannot wait on the player, so the player only seeds a state, and what
//! the view asks of it is recorded instead of carried out.

use std::sync::Arc;

use aeri_core::PlaybackState;
use aeri_player::{PlayerState, Position};
use aeri_script::{Direction, Fallbacks, Key, SortKey};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, Point, TestAppContext, VisualTestContext,
    point, px,
};

use super::{PlaylistView, Source, can_sort, header_title, is_current, unchanged};
use crate::commands::Command;
use crate::file_drop::Onto;
use crate::models::Viewed;
use crate::testing::{
    Library, Rig, add_to_playlist, block_on, browse_rig, click, drop_files, pick_from_menu,
    playlists, press, queue_and_one_put_ahead, redraw, rig, seed, tap,
};
use crate::widget::Widget as _;
use crate::widgets::track_rows::drag_label;
use crate::widgets::track_rows::narrows_to_row;

mod trash;

const SETTINGS: &str = r#"
    group = "{album}"
    columns = [
        { title = "Title", format = "{title}" },
        { title = "Number", format = "{tracknumber}", width = 40, align = "right" },
        { title = "Both", format = "{tracknumber} {title}" },
    ]
"#;

/// The view in a window, and what it sent.
struct Harness {
    rig: Rig,
    view: Entity<PlaylistView>,
}

impl std::ops::Deref for Harness {
    type Target = Rig;

    fn deref(&self) -> &Rig {
        &self.rig
    }
}

fn harness<'a>(
    app: &'a mut TestAppContext,
    state: PlayerState,
    settings: &str,
) -> (Harness, &'a mut VisualTestContext) {
    let rig = rig(app, state, PlaybackState::Stopped);
    crate::testing::bind_default_keys(app);
    let table: toml::Table = settings.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = rig.models.clone();
    let (view, cx) =
        app.add_window_view(|window, cx| PlaylistView::new(settings, &models, window, cx));
    cx.run_until_parked();
    (Harness { rig, view }, cx)
}

impl Harness {
    fn selected(&self, cx: &VisualTestContext) -> Vec<usize> {
        cx.read_entity(&self.view, |view, _| view.selection.positions().collect())
    }
}

/// Two columns that are both keys, to sort by either.
const SORTABLE: &str = r#"
    group = "{album}"
    columns = [
        { title = "Title", format = "{title}" },
        { title = "Album", format = "{album}" },
    ]
"#;

const ROW: f32 = 22.0;

/// The middle of the row at `index` under the column headers, counting group headers.
fn row(index: u8) -> Point<gpui_kit::Pixels> {
    point(px(100.0), px(ROW * (f32::from(index) + 1.5)))
}

/// The row of the entry at `position` in [`seed`]'s playlist, which has two groups.
const fn entry_row(position: u8) -> u8 {
    if position < 3 {
        position + 1
    } else {
        position + 2
    }
}

#[gpui_kit::test]
fn a_click_selects_a_row_and_a_click_elsewhere_moves_the_selection(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);

    click(cx, row(entry_row(1)));
    assert_eq!(harness.selected(cx), [1]);

    click(cx, row(entry_row(3)));
    assert_eq!(harness.selected(cx), [3]);
    assert_eq!(harness.sent(), [], "selecting asks nothing of the player");
}

#[gpui_kit::test]
fn shift_extends_and_secondary_toggles(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::none()
    };
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

    click(cx, row(entry_row(0)));
    press(cx, row(entry_row(2)), shift, 1);
    assert_eq!(harness.selected(cx), [0, 1, 2]);

    press(cx, row(entry_row(4)), secondary, 1);
    assert_eq!(harness.selected(cx), [0, 1, 2, 4]);

    press(cx, row(entry_row(1)), secondary, 1);
    assert_eq!(harness.selected(cx), [0, 2, 4]);
}

#[gpui_kit::test]
fn a_plain_click_on_one_of_several_selected_rows_selects_it_alone(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    click(cx, row(entry_row(0)));
    press(
        cx,
        row(entry_row(2)),
        Modifiers {
            shift: true,
            ..Modifiers::none()
        },
        1,
    );

    click(cx, row(entry_row(1)));

    assert_eq!(harness.selected(cx), [1]);
}

#[gpui_kit::test]
fn a_double_click_plays_the_row(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);

    click(cx, row(entry_row(2)));
    press(cx, row(entry_row(2)), Modifiers::none(), 2);

    assert_eq!(
        harness.sent(),
        [Command::PlayEntry {
            playlist: seed.playlist,
            entry: seed.entries[2],
        }]
    );
}

#[gpui_kit::test]
fn return_plays_the_focused_row_and_delete_removes_the_selection(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    click(cx, row(entry_row(1)));

    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("shift-down");
    cx.simulate_keystrokes("delete");

    assert_eq!(
        harness.sent(),
        [
            Command::PlayEntry {
                playlist: seed.playlist,
                entry: seed.entries[1],
            },
            Command::Remove {
                playlist: seed.playlist,
                entries: vec![seed.entries[1], seed.entries[2]],
            },
        ]
    );
}

#[gpui_kit::test]
fn the_arrow_keys_move_the_selection_and_select_all_selects_everything(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    click(cx, row(entry_row(0)));

    cx.simulate_keystrokes("down down");
    assert_eq!(harness.selected(cx), [2]);
    cx.simulate_keystrokes("up");
    assert_eq!(harness.selected(cx), [1]);

    let all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    cx.simulate_keystrokes(all);
    assert_eq!(harness.selected(cx), [0, 1, 2, 3, 4]);
}

#[gpui_kit::test]
fn a_header_click_sorts_by_the_column_and_a_second_reverses_it(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let title = Key::parse("title", &Fallbacks::default()).expect("a key");
    let by = |direction| Command::Sort {
        playlist: seed.playlist,
        keys: vec![SortKey::new(title.clone(), direction)],
    };

    click(cx, point(px(20.0), px(ROW / 2.0)));
    click(cx, point(px(20.0), px(ROW / 2.0)));

    assert_eq!(
        harness.sent(),
        [by(Direction::Ascending), by(Direction::Descending)]
    );
}

#[gpui_kit::test]
fn a_column_whose_format_is_not_a_key_does_not_sort(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let width = cx.update(|window, _| window.viewport_size().width);

    click(cx, point(width - px(20.0), px(ROW / 2.0)));

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn dragging_a_row_onto_another_moves_the_selection_before_it(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let from = row(entry_row(0));
    let to = row(entry_row(3));

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x, from.y + px(6.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(
        harness.sent(),
        [Command::MoveEntriesBefore {
            playlist: seed.playlist,
            entries: vec![seed.entries[0]],
            before: Some(seed.entries[3]),
        }]
    );
}

#[gpui_kit::test]
fn dropping_on_a_group_header_goes_before_its_first_entry(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let from = row(entry_row(0));
    let to = row(4);

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x, from.y + px(6.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(
        harness.sent(),
        [Command::MoveEntriesBefore {
            playlist: seed.playlist,
            entries: vec![seed.entries[0]],
            before: Some(seed.entries[3]),
        }]
    );
}

#[gpui_kit::test]
fn dropping_below_the_last_row_moves_to_the_end(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let from = row(entry_row(0));
    let to = row(7);

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x, from.y + px(6.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(
        harness.sent(),
        [Command::MoveEntriesBefore {
            playlist: seed.playlist,
            entries: vec![seed.entries[0]],
            before: None,
        }]
    );
}

#[gpui_kit::test]
fn dropping_a_row_where_it_already_is_sends_nothing(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let from = row(entry_row(1));
    let to = row(entry_row(2));

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x, from.y + px(6.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn an_autoplaylist_moves_no_row_and_has_no_sort(app: &mut TestAppContext) {
    let seed = seed();
    let query = aeri_player::Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let auto = state.playlists.last().expect("the autoplaylist").id();
    let (harness, cx) = harness(app, state, SETTINGS);
    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(auto)));
    redraw(cx);
    let from = row(1);
    let to = row(2);

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x, from.y + px(6.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    click(cx, point(px(20.0), px(ROW / 2.0)));

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn the_view_shows_the_viewed_playlist_else_the_active_one_else_the_first(app: &mut TestAppContext) {
    let seed = seed();
    let other = block_on(seed.player.create_playlist("other".to_owned())).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let shown = |harness: &Harness, cx: &VisualTestContext| {
        cx.read_entity(&harness.view, |view, _| {
            view.shown
                .as_ref()
                .map(|shown| shown.playlist().expect("a playlist").id())
        })
    };
    let (harness, cx) = harness(app, state, SETTINGS);
    assert_eq!(shown(&harness, cx), Some(seed.playlist), "the first");

    harness
        .session
        .update(cx, |session, _| session.active = Some(other));
    redraw(cx);
    assert_eq!(shown(&harness, cx), Some(other), "the active one");

    harness.viewed.update(cx, |viewed, _| {
        *viewed = Viewed::Playlist(Some(seed.playlist));
    });
    redraw(cx);
    assert_eq!(shown(&harness, cx), Some(seed.playlist), "the one chosen");
}

#[gpui_kit::test]
fn the_selection_follows_its_entries_when_the_playlist_changes(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    click(cx, row(entry_row(2)));
    block_on(seed.player.remove(seed.playlist, vec![seed.entries[0]])).expect("removed");
    let changed = seed.player.subscribe().borrow().clone();

    harness.session.update(cx, |session, _| *session = changed);
    redraw(cx);

    assert_eq!(
        harness.selected(cx),
        [1],
        "the third entry is now the second"
    );
}

#[gpui_kit::test]
fn the_selection_is_dropped_when_another_playlist_is_shown(app: &mut TestAppContext) {
    let seed = seed();
    let other = block_on(seed.player.create_playlist("other".to_owned())).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state, SETTINGS);
    click(cx, row(entry_row(2)));

    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(other)));
    redraw(cx);

    assert_eq!(harness.selected(cx), Vec::<usize>::new());
}

#[test]
fn settings_that_are_wrong_say_what_and_where() {
    let read = |source: &str| {
        let table: toml::Table = source.parse().expect("TOML");
        PlaylistView::settings(&table, &Fallbacks::default())
            .err()
            .map(|error| error.to_string())
    };

    assert!(
        read("columns = [{ title = 'T', format = '{title}', shade = 3 }]")
            .expect("an error")
            .contains("shade")
    );
    assert!(
        read("columns = [{ title = 'T', format = '{title' }]")
            .expect("an error")
            .starts_with("`format` does not parse")
    );
    assert!(
        read("group = '{album'\ncolumns = []")
            .expect("an error")
            .starts_with("`group` does not parse")
    );
    assert!(
        read("columns = [{ title = 'T', format = '{title}', sort = '{title' }]")
            .expect("an error")
            .starts_with("`sort` does not parse")
    );
    assert!(read("group = '{album}'\ncolumns = []").is_none());
}

/// The view showing what the browser chose: Cher's three tracks, in two albums.
fn selection_harness(app: &mut TestAppContext) -> (Harness, &mut VisualTestContext) {
    let rig = browse_rig(app);
    crate::testing::bind_default_keys(app);
    let table: toml::Table = SETTINGS.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let cher = aeri_layout::path_query(
        &[Key::parse("albumartist", &Fallbacks::default()).expect("a key")],
        &["Cher".into()],
    );
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), cher, cx);
    });
    app.run_until_parked();
    let models = rig.models.clone();
    let (view, cx) =
        app.add_window_view(|window, cx| PlaylistView::new(settings, &models, window, cx));
    redraw(cx);
    (Harness { rig, view }, cx)
}

#[gpui_kit::test]
fn the_view_shows_what_the_browser_chose_grouped_like_a_playlist(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);

    let rows = cx.read_entity(&harness.view, |view, _| {
        view.shown
            .as_ref()
            .map(|shown| (shown.source.len(), shown.rows.len()))
    });

    assert_eq!(
        rows,
        Some((3, 5)),
        "three tracks and a header for each of two albums"
    );
}

#[gpui_kit::test]
fn playing_a_row_of_the_selection_sends_all_of_it_to_a_new_playlist_from_that_row(
    app: &mut TestAppContext,
) {
    let (harness, cx) = selection_harness(app);

    click(cx, row(4));
    press(cx, row(4), Modifiers::none(), 2);

    let sent = harness.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Selection");
    assert_eq!(tracks.len(), 3);
    assert_eq!(*play, Some(2));
}

#[gpui_kit::test]
fn the_menu_adds_the_selected_rows_to_the_playlist_picked(app: &mut TestAppContext) {
    let (state, other) = playlists();
    let (harness, cx) = harness(app, state, SETTINGS);
    click(cx, row(entry_row(0)));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(entry_row(3)), secondary, 1);

    add_to_playlist(cx, row(entry_row(3)), 2);

    let sent = harness.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    assert_eq!(*playlist, other, "the autoplaylist is not offered");
    let titles: Vec<_> = tracks.iter().filter_map(|t| t.tags.title()).collect();
    assert_eq!(titles, ["c", "e"]);
    assert_eq!(
        harness.rig.viewed.read_with(cx, |viewed, _| *viewed),
        Viewed::default()
    );
}

#[gpui_kit::test]
fn the_menu_and_the_key_queue_the_selected_entries(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, seed().state, SETTINGS);
    click(cx, row(entry_row(0)));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(entry_row(3)), secondary, 1);
    let at = row(entry_row(3));

    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
    cx.simulate_keystrokes("q");

    let sent = harness.sent();
    let [
        Command::Enqueue {
            playlist, entries, ..
        },
        Command::Enqueue {
            entries: by_key, ..
        },
    ] = sent.as_slice()
    else {
        panic!("two enqueues, got {sent:?}");
    };
    let shown = cx.read_entity(&harness.view, |view, _| {
        (view.entry_at(0), view.entry_at(3))
    });
    let (Some((list, first)), Some((_, second))) = shown else {
        panic!("the playlist is shown");
    };
    assert_eq!(*playlist, list);
    assert_eq!(*entries, [first, second]);
    assert_eq!(by_key, entries);
}

#[gpui_kit::test]
fn rows_of_the_library_are_queued_as_tracks(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);

    click(cx, row(entry_row(0)));
    cx.simulate_keystrokes("q");

    let sent = harness.sent();
    let [Command::EnqueueTracks { tracks, .. }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!(tracks.len(), 1);
}

#[gpui_kit::test]
fn the_menu_queues_a_row_of_the_library(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);
    let at = row(4);

    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }

    let sent = harness.sent();
    let [Command::EnqueueTracks { tracks, .. }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!(tracks.len(), 1);
}

#[gpui_kit::test]
fn the_menu_adds_rows_of_the_library_to_the_playlist_picked(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);
    let (state, other) = playlists();
    harness
        .rig
        .session
        .update(cx, |session, _| *session = state);

    add_to_playlist(cx, row(4), 2);

    let sent = harness.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    assert_eq!(*playlist, other);
    assert_eq!(tracks.len(), 1);
    assert_eq!(
        harness.rig.viewed.read_with(cx, |viewed, _| *viewed),
        Viewed::Selection
    );
}

#[gpui_kit::test]
fn the_menu_sends_the_row_under_the_pointer_to_a_new_playlist(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, seed().state, SETTINGS);
    click(cx, row(entry_row(0)));

    add_to_playlist(cx, row(entry_row(1)), 0);

    let sent = harness.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!(name, "Selection");
    assert_eq!(tracks.len(), 1);
    assert_eq!(*play, None);
}

#[gpui_kit::test]
fn the_selection_cannot_be_removed_from_dragged_or_sorted(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);
    let from = row(entry_row(0));
    let to = row(entry_row(2));

    click(cx, from);
    cx.simulate_keystrokes("delete");
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x, from.y + px(6.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    click(cx, point(px(20.0), px(ROW / 2.0)));

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn the_arrows_seek_five_seconds_in_the_playlist_and_space_still_pauses(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    let models = harness.models.clone();
    cx.update(|_, app| crate::keys::handle(&models, app));
    click(cx, row(entry_row(0)));

    cx.simulate_keystrokes("right left space");

    assert_eq!(
        harness.sent(),
        [
            Command::Seek(aeri_player::Seek::Forward(std::time::Duration::from_secs(
                5
            ))),
            Command::Seek(aeri_player::Seek::Back(std::time::Duration::from_secs(5))),
            Command::Play,
        ]
    );
}

fn the_playlist_of(state: &PlayerState, at: usize) -> Arc<aeri_player::Playlist> {
    Arc::clone(&state.playlists[at])
}

#[test]
fn a_source_is_the_same_only_as_itself() {
    let seed = seed();
    let other = block_on(seed.player.create_playlist("other".to_owned())).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let (first, second) = (the_playlist_of(&state, 0), the_playlist_of(&state, 1));
    assert_eq!(second.id(), other);
    let tracks: Arc<[_]> = vec![crate::testing::track("a", "A", "1")].into();
    let other_tracks: Arc<[_]> = vec![crate::testing::track("a", "A", "1")].into();

    let list = Source::Playlist(first);
    let selection = Source::Selection(tracks);

    assert!(list.same_as(&Source::Playlist(the_playlist_of(&state, 0))));
    assert!(!list.same_as(&Source::Playlist(second)));
    assert!(selection.same_as(&selection.clone()));
    assert!(!selection.same_as(&Source::Selection(other_tracks)));
    assert!(!list.same_as(&selection));
    assert!(!selection.same_as(&list));
}

#[test]
fn what_is_shown_is_unchanged_when_it_is_the_same_or_still_nothing() {
    let state = seed().state;
    let list = Source::Playlist(the_playlist_of(&state, 0));
    let tracks: Arc<[_]> = vec![crate::testing::track("a", "A", "1")].into();
    let selection = Source::Selection(tracks);

    assert!(unchanged(None, None));
    assert!(unchanged(Some(&list), Some(&list)));
    assert!(!unchanged(Some(&list), Some(&selection)));
    assert!(!unchanged(Some(&list), None));
    assert!(!unchanged(None, Some(&list)));
}

#[test]
fn only_a_playlist_that_is_not_filled_by_a_query_is_editable() {
    let seed = seed();
    let query = aeri_player::Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let tracks: Arc<[_]> = vec![crate::testing::track("a", "A", "1")].into();

    assert!(Source::Playlist(the_playlist_of(&state, 0)).is_editable());
    assert!(!Source::Playlist(the_playlist_of(&state, 1)).is_editable());
    assert!(!Source::Selection(tracks).is_editable());
}

#[test]
fn a_plain_click_narrows_the_selection_only_when_the_row_is_one_of_several() {
    assert!(narrows_to_row(2, true));
    assert!(!narrows_to_row(1, true));
    assert!(!narrows_to_row(2, false));
    assert!(!narrows_to_row(0, false));
}

#[test]
fn a_dragged_selection_is_labeled_by_how_many_tracks_it_holds() {
    assert_eq!(drag_label(1), "1 track");
    assert_eq!(drag_label(3), "3 tracks");
}

#[test]
fn a_column_shows_an_arrow_only_when_it_is_the_one_sorted() {
    use Direction::{Ascending, Descending};

    assert_eq!(header_title("Title", 0, None), "Title");
    assert_eq!(header_title("Title", 0, Some((0, Ascending))), "Title ▲");
    assert_eq!(header_title("Title", 0, Some((0, Descending))), "Title ▼");
    assert_eq!(header_title("Title", 1, Some((0, Ascending))), "Title");
    assert_eq!(header_title("Title", 1, Some((0, Descending))), "Title");
}

#[test]
fn a_title_sorts_only_when_the_playlist_can_and_the_column_is_a_key() {
    assert!(can_sort(true, true));
    assert!(!can_sort(true, false));
    assert!(!can_sort(false, true));
    assert!(!can_sort(false, false));
}

#[test]
fn the_playing_entry_is_marked_only_in_its_own_playlist() {
    let seed = seed();
    let other = block_on(seed.player.create_playlist("other".to_owned())).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let (list, elsewhere) = (the_playlist_of(&state, 0), the_playlist_of(&state, 1));
    let playing = Some(Position {
        playlist: seed.playlist,
        entry: seed.entries[1],
    });
    assert_eq!(elsewhere.id(), other);

    assert!(is_current(playing, Some(&list), 1));
    assert!(!is_current(playing, Some(&list), 0), "another entry");
    assert!(
        !is_current(playing, Some(&elsewhere), 1),
        "another playlist"
    );
    assert!(
        !is_current(playing, None, 1),
        "a selection has no playing entry"
    );
    assert!(!is_current(None, Some(&list), 1));
}

#[gpui_kit::test]
fn sorting_another_column_starts_ascending_and_a_new_playlist_forgets_the_sort(
    app: &mut TestAppContext,
) {
    let seed = seed();
    let other = block_on(seed.player.create_playlist("other".to_owned())).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state, SORTABLE);
    let album = Key::parse("album", &Fallbacks::default()).expect("a key");
    let width = cx.update(|window, _| window.viewport_size().width);

    click(cx, point(px(20.0), px(ROW / 2.0)));
    click(cx, point(width - px(20.0), px(ROW / 2.0)));

    assert_eq!(
        harness.sent().last(),
        Some(&Command::Sort {
            playlist: seed.playlist,
            keys: vec![SortKey::new(album, Direction::Ascending)],
        }),
        "a second column starts ascending, not reversed"
    );
    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(other)));
    redraw(cx);
    assert_eq!(
        cx.read_entity(&harness.view, |view, _| view.sorted),
        None,
        "another playlist is not sorted by it"
    );
}

#[gpui_kit::test]
fn shift_up_extends_the_selection_upward(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    click(cx, row(entry_row(2)));

    cx.simulate_keystrokes("shift-up");

    assert_eq!(harness.selected(cx), [1, 2]);
}

#[gpui_kit::test]
fn the_view_is_editable_only_while_it_shows_a_playlist_that_is_not_an_autoplaylist(
    app: &mut TestAppContext,
) {
    let seed = seed();
    let query = aeri_player::Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let auto = state.playlists.last().expect("the autoplaylist").id();
    let (harness, cx) = harness(app, state, SETTINGS);
    let editable = |cx: &VisualTestContext| cx.read_entity(&harness.view, |v, _| v.is_editable());
    redraw(cx);
    assert!(editable(cx), "the first playlist is a plain one");

    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(auto)));
    redraw(cx);

    assert!(!editable(cx));
}

/// Publishes `tracks` as the library and lets the view catch up.
fn publish(cx: &mut VisualTestContext, rig: &Rig, tracks: Vec<Arc<aeri_core::Track>>) {
    rig.library.update(cx, |library, cx| {
        *library = Arc::new(aeri_player::Snapshot::from_tracks(tracks));
        cx.notify();
    });
    redraw(cx);
}

/// Publishes the catalog's tracks as `change` leaves them, each with its id.
fn publish_with_ids(
    cx: &mut VisualTestContext,
    harness: &Harness,
    change: impl FnOnce(&mut Vec<(Arc<aeri_core::Track>, i64)>),
) {
    let mut tracks: Vec<_> = crate::testing::catalog().into_iter().zip(1..).collect();
    change(&mut tracks);
    let (tracks, ids) = tracks.into_iter().unzip();
    harness.rig.library.update(cx, |library, cx| {
        *library = Arc::new(aeri_player::Snapshot::from_tracks(tracks).with_ids(ids));
        cx.notify();
    });
    redraw(cx);
}

/// Where the track with `id` is among `tracks`.
fn at_id(tracks: &[(Arc<aeri_core::Track>, i64)], id: i64) -> usize {
    tracks
        .iter()
        .position(|&(_, held)| held == id)
        .expect("it is there")
}

fn move_to(track: &mut Arc<aeri_core::Track>, path: &str) {
    Arc::make_mut(track).source = aeri_core::Source::File(path.into());
}

/// The ids of Cher's Believe and Love in [`publish_with_ids`].
const BELIEVE: i64 = 1;
const LOVE: i64 = 2;

/// The harness over a library with ids, Love's row selected.
fn love_selected(app: &mut TestAppContext) -> (Harness, &mut VisualTestContext, Vec<usize>) {
    let (harness, cx) = selection_harness(app);
    publish_with_ids(cx, &harness, |_| {});
    click(cx, row(2));
    let selected = harness.selected(cx);
    assert_eq!(selected.len(), 1);
    (harness, cx, selected)
}

#[gpui_kit::test]
fn a_selected_row_of_the_library_follows_its_file_to_a_new_path(app: &mut TestAppContext) {
    let (harness, cx, selected) = love_selected(app);

    publish_with_ids(cx, &harness, |tracks| {
        let love = at_id(tracks, LOVE);
        move_to(&mut tracks[love].0, "/m/moved/Love.flac");
    });

    assert_eq!(harness.selected(cx), selected);
}

#[gpui_kit::test]
fn a_selected_row_follows_its_track_when_two_files_swap_names(app: &mut TestAppContext) {
    let (harness, cx, selected) = love_selected(app);

    publish_with_ids(cx, &harness, |tracks| {
        let (believe, love) = (at_id(tracks, BELIEVE), at_id(tracks, LOVE));
        let other = tracks[believe].0.source.clone();
        let mine = tracks[love].0.source.clone();
        Arc::make_mut(&mut tracks[love].0).source = other;
        Arc::make_mut(&mut tracks[believe].0).source = mine;
    });

    // Love is still the row with its title, whatever its path says.
    assert_eq!(harness.selected(cx), selected);
}

#[gpui_kit::test]
fn a_selected_row_stays_when_a_missing_track_takes_in_the_one_at_its_path(
    app: &mut TestAppContext,
) {
    let (harness, cx, selected) = love_selected(app);

    // As when a moved file is accepted: the track that was missing has the path now, under its
    // own id.
    publish_with_ids(cx, &harness, |tracks| {
        let love = at_id(tracks, LOVE);
        tracks[love].1 = 100;
    });

    assert_eq!(harness.selected(cx), selected);
}

#[gpui_kit::test]
fn another_listed_track_at_the_path_of_a_gone_one_is_not_selected(app: &mut TestAppContext) {
    let (harness, cx, _) = love_selected(app);

    publish_with_ids(cx, &harness, |tracks| {
        let love = at_id(tracks, LOVE);
        let path = tracks[love].0.source.clone();
        tracks.remove(love);
        let believe = at_id(tracks, BELIEVE);
        Arc::make_mut(&mut tracks[believe].0).source = path;
    });

    assert_eq!(harness.selected(cx), Vec::<usize>::new());
}

#[gpui_kit::test]
fn selected_rows_of_the_library_follow_their_files_and_a_gone_one_is_dropped(
    app: &mut TestAppContext,
) {
    let (harness, cx) = selection_harness(app);
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    // Cher's rows are a header, Believe, Love, a header and Hate.
    click(cx, row(2));
    press(cx, row(4), secondary, 1);
    assert_eq!(harness.selected(cx), [1, 2]);

    let mut changed = crate::testing::catalog();
    changed.remove(0);
    publish(cx, &harness, changed);

    assert_eq!(harness.selected(cx), [0, 1], "Love and Hate moved up");

    let mut changed = crate::testing::catalog();
    changed.remove(1);
    publish(cx, &harness, changed);

    assert_eq!(harness.selected(cx), [1], "Love is gone, Hate is left");
}

#[gpui_kit::test]
fn choosing_other_tracks_selects_none_of_them(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);
    click(cx, row(2));

    harness.rig.browse.update(cx, |browse, cx| {
        let query = aeri_script::Query::parse("title:love", &Fallbacks::default()).expect("parses");
        browse.set(crate::testing::search_part(), Some(query), cx);
    });
    redraw(cx);

    assert_eq!(harness.selected(cx), [0_usize; 0]);
}

/// The command that adds `a.flac` there.
fn added(onto: Onto) -> Command {
    Command::AddFiles {
        paths: vec!["a.flac".into()],
        onto,
    }
}

#[gpui_kit::test]
fn files_dropped_on_a_row_are_added_before_it(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    redraw(cx);

    drop_files(cx, row(entry_row(1)), &["a.flac"]);
    // A group header stands for its first entry.
    drop_files(cx, row(4), &["a.flac"]);

    let before = |at: usize| {
        added(Onto::Playlist {
            playlist: seed.playlist,
            before: Some(seed.entries[at]),
        })
    };
    assert_eq!(harness.sent(), [before(1), before(3)]);
}

#[gpui_kit::test]
fn files_dropped_below_the_last_row_are_added_at_the_end(app: &mut TestAppContext) {
    let seed = seed();
    let (harness, cx) = harness(app, seed.state, SETTINGS);
    redraw(cx);

    // The zone after the last row, and the empty space far below it.
    drop_files(cx, row(7), &["a.flac"]);
    drop_files(cx, row(20), &["a.flac"]);

    let end = added(Onto::Playlist {
        playlist: seed.playlist,
        before: None,
    });
    assert_eq!(harness.sent(), [end.clone(), end]);
}

#[gpui_kit::test]
fn files_dropped_when_there_is_no_playlist_make_new_ones(app: &mut TestAppContext) {
    let empty = Library::new(&[]).player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, empty, SETTINGS);
    redraw(cx);

    drop_files(cx, row(3), &["a.flac"]);

    assert_eq!(harness.sent(), [added(Onto::NewPlaylists)]);
}

#[gpui_kit::test]
fn files_cannot_be_dropped_on_an_autoplaylist_or_the_column_titles(app: &mut TestAppContext) {
    let (state, _) = playlists();
    let auto = state.playlists[1].id();
    let (harness, cx) = harness(app, state, SETTINGS);
    redraw(cx);

    drop_files(cx, point(px(100.0), px(ROW / 2.0)), &["a.flac"]);
    harness.viewed.update(cx, |viewed, cx| {
        *viewed = Viewed::Playlist(Some(auto));
        cx.notify();
    });
    redraw(cx);
    drop_files(cx, row(1), &["a.flac"]);
    drop_files(cx, row(20), &["a.flac"]);

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn files_cannot_be_dropped_on_the_tracks_of_the_library(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);

    drop_files(cx, row(1), &["a.flac"]);
    drop_files(cx, row(20), &["a.flac"]);

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn an_arrow_scrolls_to_the_row_it_selects(app: &mut TestAppContext) {
    let seed = seed();
    let tracks = (0..200).map(|at| crate::testing::track(&format!("t{at:03}"), "A", "1"));
    block_on(seed.player.append_tracks(seed.playlist, tracks.collect())).expect("added");
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state, SORTABLE);
    click(cx, row(1));
    cx.simulate_keystrokes("secondary-a down");
    redraw(cx);

    click(cx, row(1));

    let top = harness.selected(cx);
    assert!(top[0] > 100, "the top row is {top:?}");
}

#[gpui_kit::test]
fn play_next_puts_the_selected_entries_ahead_of_the_queue_each_time(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, seed().state, SETTINGS);
    let [one, two] = queue_and_one_put_ahead();

    for queue in [&one, &two] {
        harness
            .rig
            .session
            .update(cx, |session, _| session.queue = Arc::clone(queue));
        redraw(cx);
        pick_from_menu(cx, row(entry_row(0)), 2);
    }

    let sent = harness.sent();
    let places: Vec<_> = sent
        .iter()
        .map(|command| match command {
            Command::Enqueue {
                entries, before, ..
            } => (entries.len(), *before),
            other => panic!("entries are queued, got {other:?}"),
        })
        .collect();
    assert_eq!(places, [(1, Some(one[0].id)), (1, Some(two[0].id))]);
}

#[gpui_kit::test]
fn play_next_puts_rows_of_the_library_ahead_of_the_queue(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);
    let [one, _] = queue_and_one_put_ahead();
    harness
        .rig
        .session
        .update(cx, |session, _| session.queue = Arc::clone(&one));
    redraw(cx);

    pick_from_menu(cx, row(4), 2);

    let sent = harness.sent();
    let [Command::EnqueueTracks { tracks, before }] = sent.as_slice() else {
        panic!("one enqueue, got {sent:?}");
    };
    assert_eq!((tracks.len(), *before), (1, Some(one[0].id)));
}

#[gpui_kit::test]
fn space_pauses_while_the_view_has_the_focus(app: &mut TestAppContext) {
    let (harness, cx) = harness(app, seed().state, SETTINGS);
    let models = harness.models.clone();
    cx.update(|_, app| crate::keys::handle(&models, app));

    click(cx, row(entry_row(0)));
    redraw(cx);
    tap(cx, "space");

    assert_eq!(harness.sent(), [Command::Play]);
}

#[gpui_kit::test]
fn the_keys_move_no_row_of_an_autoplaylist(app: &mut TestAppContext) {
    let files = [("a.flac", "no-tags.flac"), ("b.flac", "no-tags.flac")];
    let library = Library::new(&files);
    let query = aeri_player::Query::parse("", &library.player.fallbacks()).expect("parses");
    block_on(library.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = library.player.subscribe().borrow().clone();
    let auto = state.playlists.last().expect("the autoplaylist");
    assert_eq!(auto.len(), 2, "there are rows to move");
    let auto = auto.id();
    let (harness, cx) = harness(app, state, SETTINGS);
    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(auto)));
    redraw(cx);

    click(cx, row(2));
    assert_eq!(harness.selected(cx), [1]);
    cx.simulate_keystrokes("alt-up");

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn the_keys_move_no_track_of_the_library(app: &mut TestAppContext) {
    let (harness, cx) = selection_harness(app);

    click(cx, row(entry_row(1)));
    assert_eq!(harness.selected(cx), [1]);
    cx.simulate_keystrokes("alt-up");
    cx.simulate_keystrokes("alt-down");

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn an_empty_playlist_with_no_folder_takes_files_dropped_on_the_offer(app: &mut TestAppContext) {
    let (state, other) = playlists();
    let (harness, cx) = harness(app, state, SETTINGS);
    harness.library.update(cx, |library, cx| {
        *library = Arc::new(aeri_player::Snapshot::default());
        cx.notify();
    });
    harness.viewed.update(cx, |viewed, cx| {
        *viewed = Viewed::Playlist(Some(other));
        cx.notify();
    });
    redraw(cx);
    let offer = cx.update(|window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
        window.find("playlist-add-folder").bounds().center()
    });

    drop_files(cx, offer, &["a.flac"]);

    let onto = Onto::Playlist {
        playlist: other,
        before: None,
    };
    assert_eq!(harness.sent(), [added(onto)]);
}
