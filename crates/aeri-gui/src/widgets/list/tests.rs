//! The list both views of tracks are, in a headless window: keys in, and out come commands,
//! the focus and the accessibility tree.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::{PlaybackState, Track};
use aeri_player::{Item, PlayerState, Position, Queued};
use aeri_script::Fallbacks;
use gpui_kit::component::button::Button;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext,
    VisualTestContext, Window, WindowOptions, div, point, px,
};
use serde_json::Value;

use super::ListView;
use crate::commands::Command;
use crate::models::Models;
use crate::testing::{Rig, Seed, block_on, click, opened, redraw, rig, seed};
use crate::widget::Widget;
use crate::widgets::playlist::PlaylistView;
use crate::widgets::queue::QueueView;
use crate::widgets::track_rows::TrackRows;

/// How many tracks the long list has: more than a window shows.
const LONG: usize = 100;

/// The rows a list shows at once in [`Between`]: the window is the column titles and five rows.
const PAGE: usize = 5;

/// The view under test between two buttons, which Tab comes from and goes to.
pub(crate) struct Between<V> {
    pub(crate) view: Entity<V>,
    pub(crate) focus: gpui_kit::FocusHandle,
    /// How high the view is, in rows.
    pub(crate) height: Rc<Cell<f32>>,
}

impl<V: Render> Render for Between<V> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("window")
            .size_full()
            .key_context(crate::keys::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .child(Button::new("before").label("Before"))
            .child(
                div()
                    .h(crate::tokens::ROW_HEIGHT * self.height.get())
                    .child(self.view.clone()),
            )
            .child(Button::new("after").label("After"))
    }
}

mod rows_by_key;

/// What a test needs of either view.
trait Tested: ListView + Render + TrackRows {
    const SETTINGS: &'static str;
    /// The presses of Tab from the start of the window to the rows.
    const TO_ROWS: &'static str;
    /// Puts `LONG` tracks, or the five of the seed, in the list.
    fn fill(seed: &Seed, long: bool) -> PlayerState;
    fn new(settings: &str, models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self;
}

fn long_tracks() -> Vec<Arc<Track>> {
    (0..LONG)
        .map(|at| {
            let title = format!("t{at:03}");
            crate::testing::track(&title, &format!("A{}", at / 10), "1")
        })
        .collect()
}

impl Tested for PlaylistView {
    // The column titles come first.
    const TO_ROWS: &'static str = "tab tab tab";

    const SETTINGS: &'static str = r#"
        group = "{album}"
        columns = [
            { title = "Title", format = "{title}" },
            { title = "Album", format = "{album}" },
        ]
    "#;

    fn fill(seed: &Seed, long: bool) -> PlayerState {
        if long {
            block_on(async {
                seed.player
                    .remove(seed.playlist, seed.entries.clone())
                    .await?;
                seed.player
                    .append_tracks(seed.playlist, long_tracks())
                    .await
            })
            .expect("added");
        }
        seed.player.subscribe().borrow().clone()
    }

    fn new(settings: &str, models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = settings.parse().expect("the settings are TOML");
        let settings = Self::settings(&table, &Fallbacks::default()).expect("they read");
        <Self as Widget>::new(settings, models, window, cx)
    }
}

impl Tested for QueueView {
    const TO_ROWS: &'static str = "tab tab";

    const SETTINGS: &'static str = r#"
        columns = [
            { title = "Title", format = "{title}" },
            { title = "Album", format = "{album}" },
        ]
    "#;

    fn fill(seed: &Seed, long: bool) -> PlayerState {
        let tracks = if long {
            long_tracks()
        } else {
            ["c", "a", "b", "e", "d"]
                .map(|title| crate::testing::track(title, "A", "1"))
                .to_vec()
        };
        block_on(seed.player.enqueue_tracks(tracks, None)).expect("queued");
        seed.player.subscribe().borrow().clone()
    }

    fn new(settings: &str, models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = settings.parse().expect("the settings are TOML");
        let settings = Self::settings(&table, &Fallbacks::default()).expect("they read");
        <Self as Widget>::new(settings, models, window, cx)
    }
}

struct Harness<V: 'static> {
    rig: Rig,
    view: Entity<V>,
    height: Rc<Cell<f32>>,
}

/// A `keys.toml` written before lists had keys of their own: it names none of them.
pub(crate) const SPARSE_KEYS: &str = r#"
    [[binding]]
    key = "q"
    action = "add-to-queue"
    context = "playlist"
"#;

fn open<'a, V: Tested>(
    app: &'a TestAppContext,
    long: bool,
    keys: &str,
) -> (Harness<V>, &'a mut VisualTestContext) {
    let seed = seed();
    let state = V::fill(&seed, long);
    open_over(app, state, keys)
}

fn open_over<'a, V: Tested>(
    app: &'a TestAppContext,
    state: PlayerState,
    keys: &str,
) -> (Harness<V>, &'a mut VisualTestContext) {
    let rig = rig(app, state, PlaybackState::Stopped);
    let keymap = aeri_layout::Keymap::parse(keys, &crate::actions::ids(), &crate::keys::CONTEXTS)
        .expect("the keys parse");
    app.update(|cx| crate::keys::bind(&keymap, cx).expect("they are spelled right"));
    let view = Rc::new(RefCell::new(None));
    let (held, models) = (Rc::clone(&view), rig.models.clone());
    let height = Rc::new(Cell::new(6.0));
    let window_height = Rc::clone(&height);
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| V::new(V::SETTINGS, &models, window, cx));
        *held.borrow_mut() = Some(view.clone());
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Between {
                view,
                focus,
                height: window_height,
            }
        })
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    let view = view.borrow().clone().expect("built");
    (Harness { rig, view, height }, cx)
}

impl<V: Tested> Harness<V> {
    fn has_focus(&self, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| self.view.read(cx).list().focus_handle().is_focused(window))
    }

    fn current(&self, cx: &VisualTestContext) -> Option<usize> {
        cx.read_entity(&self.view, |view, _| view.current())
    }

    fn selected(&self, cx: &mut VisualTestContext) -> Vec<usize> {
        cx.update_entity(&self.view, |view, _| view.selection().positions().collect())
    }
}

pub(crate) fn keys(cx: &mut VisualTestContext, strokes: &str) {
    for stroke in strokes.split(' ') {
        cx.simulate_keystrokes(stroke);
        redraw(cx);
    }
}

pub(crate) fn button_focused(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).focused() == Some(true)
    })
}

/// Where the current row's mark is drawn, as the row of the window under the column titles.
pub(crate) fn marked_row(cx: &mut VisualTestContext) -> Option<f32> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        let mark = window.try_find("current-row")?;
        let before = window.find("before").bounds().bottom();
        let row = crate::tokens::ROW_HEIGHT;
        Some((mark.bounds().top() - before - row) / row)
    })
}

/// The accessibility tree of the window's last frame.
pub(crate) fn tree(cx: &mut VisualTestContext) -> Value {
    cx.simulate_accessibility_activation();
    redraw(cx);
    cx.update(|window, _| window.refresh());
    redraw(cx);
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree");
    serde_json::from_str(&json).expect("the tree is JSON")
}

/// The accessibility facts of every node with `role`.
pub(crate) fn of_role<'a>(tree: &'a Value, role: &str) -> Vec<&'a Value> {
    tree["nodes"]
        .as_object()
        .expect("nodes")
        .values()
        .map(|node| &node["aria"])
        .filter(|aria| aria["role"] == role)
        .collect()
}

/// The facts of the row called `name`.
fn row_named<'a>(tree: &'a Value, name: &str) -> &'a Value {
    of_role(tree, "Row")
        .into_iter()
        .find(|aria| aria["label"] == name)
        .unwrap_or_else(|| panic!("no row called {name:?} in {tree:#}"))
}

/// The facts of the node a screen reader is told has the focus.
pub(crate) fn reported_focus(tree: &Value) -> &Value {
    let id = tree["active_descendant_focus"]
        .as_str()
        .or_else(|| tree["gpui_focus"].as_str())
        .expect("something has the focus");
    &tree["nodes"][id]["aria"]
}

fn tab_passes_through<V: Tested>(app: &TestAppContext) {
    let (harness, cx) = open::<V>(app, false, SPARSE_KEYS);

    keys(cx, "tab");
    assert!(button_focused(cx, "before"));
    assert_eq!(marked_row(cx), None, "shown only with the focus");
    // On from the button.
    keys(cx, &V::TO_ROWS["tab ".len()..]);
    assert!(harness.has_focus(cx));
    assert_eq!(harness.current(cx), Some(0));
    assert!(marked_row(cx).is_some(), "the current row shows");
    assert_eq!(harness.selected(cx), [0; 0]);
    keys(cx, "tab");
    assert!(button_focused(cx, "after"), "one stop for all its rows");
    keys(cx, "shift-tab");
    assert!(harness.has_focus(cx));
    assert_eq!(harness.selected(cx), [0; 0]);
    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn tab_reaches_the_playlist_once_and_changes_nothing(app: &TestAppContext) {
    tab_passes_through::<PlaylistView>(app);
}

#[gpui_kit::test]
fn tab_reaches_the_queue_once_and_changes_nothing(app: &TestAppContext) {
    tab_passes_through::<QueueView>(app);
}

fn built_in_keys_move_and_play<V: Tested>(app: &TestAppContext) {
    let (harness, cx) = open::<V>(app, true, SPARSE_KEYS);
    keys(cx, V::TO_ROWS);
    let at = |cx: &mut VisualTestContext| {
        let selected = harness.selected(cx);
        assert_eq!(selected, [harness.current(cx).expect("a row")]);
        selected[0]
    };

    keys(cx, "down");
    assert_eq!(at(cx), 1, "on from the framed row");
    keys(cx, "down down");
    assert_eq!(at(cx), 3);
    keys(cx, "up");
    assert_eq!(at(cx), 2);
    keys(cx, "end");
    assert_eq!(at(cx), LONG - 1);
    assert!(marked_row(cx).is_some(), "the list scrolled to it");
    keys(cx, "home");
    assert_eq!(at(cx), 0);
    keys(cx, "pagedown");
    let page = at(cx);
    // A page is the rows in view, which in the playlist include a group's header.
    assert!((PAGE - 1..=PAGE).contains(&page), "{page}");
    keys(cx, "pagedown");
    let two = at(cx);
    assert!(two > page, "{two}");
    keys(cx, "pageup");
    assert!(at(cx).abs_diff(page) <= 1, "{}", at(cx));
    keys(cx, "pageup pageup");
    assert_eq!(at(cx), 0, "no further than the first");
    assert!(harness.rig.sent().is_empty(), "moving plays nothing");

    keys(cx, "enter");

    assert!(matches!(
        harness.rig.sent().as_slice(),
        [Command::PlayEntry { .. } | Command::PlayQueued { .. }]
    ));
}

#[gpui_kit::test]
fn the_built_in_keys_work_in_the_playlist_without_an_entry(app: &TestAppContext) {
    built_in_keys_move_and_play::<PlaylistView>(app);
}

#[gpui_kit::test]
fn the_built_in_keys_work_in_the_queue_without_an_entry(app: &TestAppContext) {
    built_in_keys_move_and_play::<QueueView>(app);
}

fn the_first_arrow_starts_from_the_framed_row<V: Tested>(
    app: &TestAppContext,
    stroke: &str,
    selected: &[usize],
) {
    let (harness, cx) = open::<V>(app, false, SPARSE_KEYS);
    keys(cx, V::TO_ROWS);
    assert_eq!(marked_row(cx).map(|_| harness.current(cx)), Some(Some(0)));

    keys(cx, stroke);

    assert_eq!(harness.selected(cx), selected);
}

#[gpui_kit::test]
fn up_on_a_playlist_just_reached_stays_on_the_framed_row(app: &TestAppContext) {
    the_first_arrow_starts_from_the_framed_row::<PlaylistView>(app, "up", &[0]);
}

#[gpui_kit::test]
fn down_on_a_queue_just_reached_goes_on_from_the_framed_row(app: &TestAppContext) {
    the_first_arrow_starts_from_the_framed_row::<QueueView>(app, "down", &[1]);
}

/// Picks `Add to queue`, the third item, from the menu that is open.
fn pick_add_to_queue(cx: &mut VisualTestContext) {
    keys(cx, "down down down enter");
}

fn queued_titles(command: &Command) -> Vec<String> {
    match command {
        Command::EnqueueTracks { tracks, .. } => tracks
            .iter()
            .map(|track| track.tags.title().expect("a title").to_owned())
            .collect(),
        Command::Enqueue { entries, .. } => entries.iter().map(|id| format!("{id:?}")).collect(),
        other => panic!("tracks are queued, got {other:?}"),
    }
}

/// Whether a row's menu is open.
fn menu_is_open(cx: &mut VisualTestContext) -> bool {
    of_role(&tree(cx), "MenuItem")
        .iter()
        .any(|aria| aria["label"] == "Edit tags…")
}

fn menu_keys_open_the_current_rows_menu<V: Tested>(app: &TestAppContext) {
    let (harness, cx) = open::<V>(app, false, SPARSE_KEYS);
    // The third row, by a right click: what the keys' menu has to match.
    let before = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("before").bounds().bottom()
    });
    let rows = if harness
        .view
        .read_with(cx, |_, _| V::SETTINGS.contains("group"))
    {
        // Its header is above it.
        4.5
    } else {
        3.5
    };
    let third = point(px(100.0), before + crate::tokens::ROW_HEIGHT * rows);
    cx.simulate_mouse_down(third, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(third, MouseButton::Right, Modifiers::none());
    redraw(cx);
    pick_add_to_queue(cx);
    let pointed = queued_titles(harness.rig.sent().last().expect("queued"));
    assert!(harness.has_focus(cx));

    let mut menu_keys = vec!["shift-f10", "menu"];
    if cfg!(target_os = "macos") {
        menu_keys.push("ctrl-enter");
    }
    for key in menu_keys {
        keys(cx, "home down down");
        keys(cx, key);
        assert!(!harness.has_focus(cx), "{key}: the menu has it");
        assert!(menu_is_open(cx), "{key}");
        pick_add_to_queue(cx);
        let keyed = queued_titles(harness.rig.sent().last().expect("queued"));
        assert_eq!(keyed, pointed, "{key}");
        assert!(harness.has_focus(cx), "{key}: given back");
    }

    keys(cx, "shift-f10 end escape");
    assert!(harness.has_focus(cx));
    assert_eq!(harness.current(cx), Some(2), "the menu kept End to itself");
    assert!(!menu_is_open(cx));
}

#[gpui_kit::test]
fn a_menu_key_opens_the_playlist_rows_menu_and_gives_the_focus_back(app: &TestAppContext) {
    menu_keys_open_the_current_rows_menu::<PlaylistView>(app);
}

#[gpui_kit::test]
fn a_menu_key_opens_the_queue_rows_menu_and_gives_the_focus_back(app: &TestAppContext) {
    menu_keys_open_the_current_rows_menu::<QueueView>(app);
}

/// Turns the wheel over the list's last rows, away from a menu opened at its first.
fn turn_wheel(cx: &mut VisualTestContext) {
    let bottom = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("after").bounds().top()
    });
    cx.simulate_event(ScrollEvent {
        position: point(px(900.0), bottom - px(5.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
        ..ScrollEvent::default()
    });
    redraw(cx);
}

fn the_wheel_leaves_the_list_still_under_a_menu<V: Tested>(app: &TestAppContext, right: bool) {
    let (_, cx) = open::<V>(app, true, SPARSE_KEYS);
    keys(cx, V::TO_ROWS);
    if right {
        let at = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("current-row").bounds().center()
        });
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        redraw(cx);
    } else {
        keys(cx, "shift-f10");
    }
    assert!(menu_is_open(cx));
    let before = marked_row(cx).expect("the current row shows");

    turn_wheel(cx);

    assert_eq!(marked_row(cx), Some(before));
}

#[gpui_kit::test]
fn the_wheel_does_not_scroll_behind_a_menu_opened_by_a_key(app: &TestAppContext) {
    the_wheel_leaves_the_list_still_under_a_menu::<QueueView>(app, false);
}

#[gpui_kit::test]
fn the_wheel_does_not_scroll_behind_a_menu_opened_by_a_right_click(app: &TestAppContext) {
    the_wheel_leaves_the_list_still_under_a_menu::<QueueView>(app, true);
}

#[gpui_kit::test]
fn the_wheel_scrolls_a_list_with_no_menu(app: &TestAppContext) {
    let (_, cx) = open::<QueueView>(app, true, SPARSE_KEYS);
    keys(cx, QueueView::TO_ROWS);

    turn_wheel(cx);

    assert_eq!(marked_row(cx), None, "its row has left the view");
}

fn a_menu_key_selects_the_current_row_first<V: Tested>(app: &TestAppContext) {
    let (harness, cx) = open::<V>(app, true, SPARSE_KEYS);
    keys(cx, V::TO_ROWS);
    assert_eq!(harness.selected(cx), [0; 0]);

    keys(cx, "shift-f10");

    assert_eq!(harness.selected(cx), [0]);
    assert!(menu_is_open(cx));
}

#[gpui_kit::test]
fn a_menu_asked_for_while_no_row_shows_does_not_open_later(app: &TestAppContext) {
    let (harness, cx) = open::<QueueView>(app, false, SPARSE_KEYS);
    keys(cx, QueueView::TO_ROWS);
    // Only the column titles.
    harness.height.set(1.0);
    cx.update(|window, _| window.refresh());
    redraw(cx);

    keys(cx, "shift-f10");
    harness.height.set(6.0);
    cx.update(|window, _| window.refresh());
    redraw(cx);
    // Back to the row that was asked about.
    keys(cx, "home");

    assert!(marked_row(cx).is_some());
    assert!(!menu_is_open(cx));
    assert!(harness.has_focus(cx));
}

#[gpui_kit::test]
fn a_menu_key_in_the_playlist_selects_the_current_row(app: &TestAppContext) {
    a_menu_key_selects_the_current_row_first::<PlaylistView>(app);
}

#[gpui_kit::test]
fn a_menu_key_in_the_queue_selects_the_current_row(app: &TestAppContext) {
    a_menu_key_selects_the_current_row_first::<QueueView>(app);
}

fn rows_are_named_and_counted<V: Tested>(app: &TestAppContext, list: &str) {
    let (harness, cx) = open::<V>(app, true, SPARSE_KEYS);
    keys(cx, V::TO_ROWS);

    let before = tree(cx);
    let grids = of_role(&before, "Grid");
    assert_eq!(grids.len(), 1);
    assert_eq!(grids[0]["label"], list);
    assert_eq!(grids[0]["row_count"], LONG);
    let first = row_named(&before, "t000, A0");
    assert_eq!(first["position_in_set"], 1);
    assert_eq!(first["size_of_set"], LONG);
    assert_eq!(first["selected"], false);
    assert!(
        first["on_action"]
            .as_array()
            .is_some_and(|actions| actions.iter().any(|action| action == "Click")),
        "a press by a screen reader is the click that selects: {first:#}"
    );
    assert_eq!(reported_focus(&before)["label"], "t000, A0");

    keys(cx, "end");

    let after = tree(cx);
    let end = reported_focus(&after);
    assert_eq!(end["label"], "t099, A9");
    assert_eq!(end["position_in_set"], LONG);
    assert_eq!(end["selected"], true);
    assert_eq!(harness.current(cx), Some(LONG - 1));
}

#[gpui_kit::test]
fn the_playlist_and_its_rows_are_named_and_counted(app: &TestAppContext) {
    rows_are_named_and_counted::<PlaylistView>(app, "list");
}

#[gpui_kit::test]
fn the_queue_and_its_rows_are_named_and_counted(app: &TestAppContext) {
    rows_are_named_and_counted::<QueueView>(app, "Queue");
}

#[gpui_kit::test]
fn group_headers_are_headings_with_their_text(app: &TestAppContext) {
    let (_, cx) = open::<PlaylistView>(app, false, SPARSE_KEYS);

    let tree = tree(cx);

    let names: Vec<_> = of_role(&tree, "Heading")
        .into_iter()
        .map(|aria| aria["label"].clone())
        .collect();
    assert!(names.contains(&Value::from("A")), "{names:?}");
    assert!(names.contains(&Value::from("B")), "{names:?}");
}

#[gpui_kit::test]
fn the_row_that_is_playing_says_so(app: &TestAppContext) {
    let seed = seed();
    let mut state = PlaylistView::fill(&seed, false);
    state.current = Some(Item::Entry(Position {
        playlist: seed.playlist,
        entry: seed.entries[1],
    }));
    let (_, cx) = open_over::<PlaylistView>(app, state, SPARSE_KEYS);

    let tree = tree(cx);

    row_named(&tree, "a, A, playing");
    row_named(&tree, "c, A");
}

#[gpui_kit::test]
fn the_queues_current_row_stays_on_its_track_as_the_front_leaves(app: &TestAppContext) {
    let (harness, cx) = open::<QueueView>(app, false, SPARSE_KEYS);
    keys(cx, "tab tab down");
    // Taken out of the selection, so that only the current row says where the keys are.
    click(cx, point(px(100.0), px(0.0)));
    cx.update_entity(&harness.view, |view, cx| {
        view.selection().toggle(1);
        cx.notify();
    });
    redraw(cx);
    assert_eq!(harness.selected(cx), [0; 0]);

    harness.rig.session.update(cx, |session, cx| {
        session.queue = session
            .queue
            .iter()
            .skip(1)
            .cloned()
            .collect::<Arc<[Queued]>>();
        cx.notify();
    });
    redraw(cx);

    assert_eq!(harness.current(cx), Some(0), "where its track now is");
    let tree = tree(cx);
    assert_eq!(reported_focus(&tree)["label"], "a, A");
}

#[gpui_kit::test]
fn an_empty_queue_says_so(app: &TestAppContext) {
    let (harness, cx) = open_over::<QueueView>(app, seed().state, SPARSE_KEYS);
    keys(cx, QueueView::TO_ROWS);
    keys(cx, "down end shift-f10 enter");

    let tree = tree(cx);

    let texts = of_role(&tree, "Label");
    assert!(
        texts
            .iter()
            .any(|aria| aria["value"] == "The queue is empty."),
        "{texts:?}"
    );
    assert_eq!(harness.current(cx), None);
    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn a_lists_built_in_key_wins_over_a_global_one_and_loses_to_its_own(app: &TestAppContext) {
    let binds = r#"
        [[binding]]
        key = "down"
        action = "next"
        context = "global"

        [[binding]]
        key = "end"
        action = "previous"
        context = "global"

        [[binding]]
        key = "home"
        action = "select-all"
        context = "playlist"
    "#;
    let (harness, cx) = open::<PlaylistView>(app, false, binds);
    cx.update(|_, cx| crate::keys::handle(&harness.rig.models, cx));
    keys(cx, "down");
    assert_eq!(
        harness.rig.sent(),
        [Command::Next],
        "global, outside the list"
    );
    keys(cx, PlaylistView::TO_ROWS);

    keys(cx, "down");
    assert_eq!(harness.selected(cx), [1]);
    keys(cx, "end");
    assert_eq!(harness.selected(cx), [4]);
    keys(cx, "home");

    assert_eq!(harness.selected(cx), [0, 1, 2, 3, 4], "its own key");
    assert_eq!(harness.rig.sent(), [Command::Next]);
}

#[gpui_kit::test]
fn a_playlist_view_with_no_playlist_still_has_a_name(app: &TestAppContext) {
    let mut state = seed().state;
    state.playlists = Vec::new().into();
    let (_, cx) = open_over::<PlaylistView>(app, state, SPARSE_KEYS);

    let tree = tree(cx);

    assert_eq!(of_role(&tree, "Grid")[0]["label"], "Playlist");
}
