//! The playlist view in a headless window: clicks, keys and drags in, commands out.
//!
//! GPUI's test scheduler cannot wait on the player, so the player only seeds a state, and what
//! the view asks of it is recorded instead of carried out.

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::{Source, Track};
use aeri_player::{EntryId, FakeSink, Player, PlayerState, PlaylistId};
use aeri_script::{Direction, Fallbacks, Key, SortKey};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point,
    TestAppContext, VisualTestContext, point, px,
};

use super::{PlaylistView, bind_keys};
use crate::commands::{Command, Commands};
use crate::models::{Models, Viewed};
use crate::tokens;
use crate::widget::Widget as _;

const SETTINGS: &str = r#"
    group = "{album}"
    columns = [
        { title = "Title", format = "{title}" },
        { title = "Number", format = "{tracknumber}", width = 40, align = "right" },
        { title = "Both", format = "{tracknumber} {title}" },
    ]
"#;

/// A player with one playlist of five tracks in two albums, and a state that has them.
struct Seed {
    player: Player,
    _directory: tempfile::TempDir,
    playlist: PlaylistId,
    entries: Vec<EntryId>,
    state: PlayerState,
}

fn track(title: &str, album: &str, number: &str) -> Arc<Track> {
    let mut track = Track::new(Source::File(format!("{title}.flac").into()));
    track.tags = [("TITLE", title), ("ALBUM", album), ("TRACKNUMBER", number)]
        .into_iter()
        .map(|(name, value)| (name.into(), Arc::from(value)))
        .collect();
    Arc::new(track)
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
        .block_on(future)
}

fn seed() -> Seed {
    let directory = tempfile::tempdir().expect("a directory");
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let player = Player::with_fake_sink(sink, 7, &directory.path().join("library.db"))
        .expect("the player opens");
    let (playlist, entries) = block_on(async {
        let playlist = player
            .create_playlist("list".to_owned())
            .await
            .expect("made");
        let entries = player
            .append_tracks(
                playlist,
                vec![
                    track("c", "A", "1"),
                    track("a", "A", "2"),
                    track("b", "A", "3"),
                    track("e", "B", "1"),
                    track("d", "B", "2"),
                ],
            )
            .await
            .expect("added");
        (playlist, entries)
    });
    let state = player.subscribe().borrow().clone();
    Seed {
        player,
        _directory: directory,
        playlist,
        entries,
        state,
    }
}

/// The view in a window, and what it sent.
struct Harness {
    view: Entity<PlaylistView>,
    session: Entity<PlayerState>,
    viewed: Entity<Viewed>,
    sent: Rc<RefCell<Vec<Command>>>,
}

fn harness<'a>(
    app: &'a mut TestAppContext,
    state: PlayerState,
    settings: &str,
) -> (Harness, &'a mut VisualTestContext) {
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
        bind_keys(cx);
    });
    let table: toml::Table = settings.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&sent);
    let (session, viewed, error) = app.update(|cx| {
        (
            cx.new(|_| state),
            cx.new(|_| Viewed::default()),
            cx.new(|_| None),
        )
    });
    let models = Models {
        session: session.clone(),
        viewed: viewed.clone(),
        commands: Commands::recorded_by(move |command| log.borrow_mut().push(command)),
        error,
    };
    let (view, cx) =
        app.add_window_view(|window, cx| PlaylistView::new(settings, &models, window, cx));
    cx.run_until_parked();
    (
        Harness {
            view,
            session,
            viewed,
            sent,
        },
        cx,
    )
}

impl Harness {
    fn selected(&self, cx: &VisualTestContext) -> Vec<usize> {
        cx.read_entity(&self.view, |view, _| view.selection.positions().collect())
    }

    fn sent(&self) -> Vec<Command> {
        self.sent.borrow().clone()
    }
}

/// Draws the window, which is when the view catches up with the models.
fn redraw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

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

fn press(
    cx: &mut VisualTestContext,
    at: Point<gpui_kit::Pixels>,
    modifiers: Modifiers,
    click_count: usize,
) {
    cx.simulate_event(MouseDownEvent {
        position: at,
        modifiers,
        button: MouseButton::Left,
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: at,
        modifiers,
        button: MouseButton::Left,
        click_count,
    });
}

fn click(cx: &mut VisualTestContext, at: Point<gpui_kit::Pixels>) {
    press(cx, at, Modifiers::none(), 1);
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
fn an_autoplaylist_has_no_drag_and_no_sort(app: &mut TestAppContext) {
    let seed = seed();
    let query = aeri_player::Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let auto = state.playlists.last().expect("the autoplaylist").id();
    let (harness, cx) = harness(app, state, SETTINGS);
    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed(Some(auto)));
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
            view.shown.as_ref().map(|shown| shown.playlist.id())
        })
    };
    let (harness, cx) = harness(app, state, SETTINGS);
    assert_eq!(shown(&harness, cx), Some(seed.playlist), "the first");

    harness
        .session
        .update(cx, |session, _| session.active = Some(other));
    redraw(cx);
    assert_eq!(shown(&harness, cx), Some(other), "the active one");

    harness
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed(Some(seed.playlist)));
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
        .update(cx, |viewed, _| *viewed = Viewed(Some(other)));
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
