//! Two filters in a headless window, driven by keys: what they choose and send, and what a
//! screen reader is told of them.

use std::sync::Arc;

use aeri_core::{FieldName, Source, Track};
use aeri_player::Snapshot;
use aeri_script::{Fallbacks, Query};
use gpui_kit::component::button::Button;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers,
    ParentElement as _, Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext,
    VisualTestContext, Window, WindowOptions, div, point, px,
};
use serde_json::Value;

use super::Filter;
use crate::browse::Part;
use crate::commands::Command;
use crate::models::Viewed;
use crate::testing::{
    Rig, bind_default_keys, browse_rig, click, of_role, opened, playlists, redraw, reported_focus,
    row_named, tree,
};
use crate::tokens;
use crate::widget::Widget as _;
use crate::widgets::list::ListView as _;
use crate::widgets::list::tests::keys;

/// A genre filter over an artist filter, between two buttons that Tab comes from and goes to.
struct Between {
    genre: Entity<Filter>,
    artist: Entity<Filter>,
    focus: gpui_kit::FocusHandle,
}

impl Render for Between {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let pane =
            |filter: &Entity<Filter>| div().h(tokens::ROW_HEIGHT * 8.0).child(filter.clone());
        div()
            .id("window")
            .size_full()
            .key_context(crate::keys::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .child(Button::new("before").label("Before"))
            .child(pane(&self.genre))
            .child(pane(&self.artist))
            .child(Button::new("after").label("After"))
    }
}

struct Harness {
    rig: Rig,
    genre: Entity<Filter>,
    artist: Entity<Filter>,
}

fn open(app: &TestAppContext) -> (Harness, &mut VisualTestContext) {
    let rig = browse_rig(app);
    bind_default_keys(app);
    let models = rig.models.clone();
    let built = std::rc::Rc::new(std::cell::RefCell::new(None));
    let held = std::rc::Rc::clone(&built);
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let mut filter = |settings: &str| {
            let table: toml::Table = settings.parse().expect("TOML");
            let settings = Filter::settings(&table, &Fallbacks::default()).expect("settings read");
            cx.new(|cx| Filter::new(settings, &models, window, cx))
        };
        // Clippy takes `{genre}` for a format argument where something is called `genre`.
        let first = filter("key = '{genre}'");
        let second = filter("key = 'artist'");
        *held.borrow_mut() = Some((first.clone(), second.clone()));
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Between {
                genre: first,
                artist: second,
                focus,
            }
        })
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    let (first, second) = built.borrow().clone().expect("built");
    let harness = Harness {
        rig,
        genre: first,
        artist: second,
    };
    (harness, cx)
}

impl Harness {
    /// The tracks chosen, as their count; nothing chosen is none.
    fn chosen(&self, cx: &VisualTestContext) -> usize {
        cx.read_entity(&self.rig.browse, |browse, _| {
            browse.chosen().map_or(0, |tracks| tracks.len())
        })
    }

    fn viewed(&self, cx: &VisualTestContext) -> Viewed {
        cx.read_entity(&self.rig.viewed, |viewed, _| *viewed)
    }

    /// Has the search box choose what `query` matches, which the filters count again in.
    fn search(&self, cx: &mut VisualTestContext, query: &str) {
        let query = Query::parse(query, &Fallbacks::default()).expect("a query");
        self.rig
            .browse
            .update(cx, |browse, cx| browse.set(Part::Search, Some(query), cx));
        redraw(cx);
    }

    /// Shows a playlist, as a click on its tab does.
    fn show_playlist(&self, cx: &mut VisualTestContext) -> Viewed {
        let playlist = Viewed::Playlist(self.rig.session.read_with(cx, |state, _| state.active));
        self.rig.viewed.update(cx, |viewed, _| *viewed = playlist);
        redraw(cx);
        playlist
    }
}

fn has_focus(cx: &mut VisualTestContext, filter: &Entity<Filter>) -> bool {
    cx.update(|window, cx| filter.read(cx).list().focus_handle().is_focused(window))
}

/// Clicks the row at `position` of the genre filter, `(all)` being the first.
fn click_genre(cx: &mut VisualTestContext, position: f32) {
    let top = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("before").bounds().bottom()
    });
    let y = top + tokens::ROW_HEIGHT * (position + 0.5);
    click(cx, point(px(100.0), y));
    redraw(cx);
}

/// The name of the row a screen reader is told has the focus.
fn current_name(cx: &mut VisualTestContext) -> String {
    let tree = tree(cx);
    let name = reported_focus(&tree)["label"].as_str();
    name.expect("a named row").to_owned()
}

#[gpui_kit::test]
fn tab_reaches_each_filter_once_and_chooses_nothing(app: &TestAppContext) {
    let (harness, cx) = open(app);
    let viewed = harness.viewed(cx);

    keys(cx, "tab tab");
    assert!(has_focus(cx, &harness.genre));
    assert_eq!(current_name(cx), "(all)");
    keys(cx, "tab");
    assert!(has_focus(cx, &harness.artist), "one stop for all its rows");
    keys(cx, "tab tab");
    assert!(!has_focus(cx, &harness.genre) && !has_focus(cx, &harness.artist));
    keys(cx, "shift-tab shift-tab");

    assert!(has_focus(cx, &harness.artist));
    assert_eq!(harness.chosen(cx), 0);
    assert_eq!(harness.viewed(cx), viewed);
    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn the_arrows_choose_the_value_they_go_to_and_all_takes_the_choice_back(app: &TestAppContext) {
    let (harness, cx) = open(app);
    keys(cx, "tab tab");

    for (stroke, chosen, current) in [
        ("down", 1, "Metal, 1"),
        ("down", 3, "Pop, 3"),
        ("up", 1, "Metal, 1"),
        ("up", 0, "(all)"),
        ("end", 2, "Rock, 2"),
        ("down", 2, "Rock, 2"),
        ("home", 0, "(all)"),
        ("pagedown", 2, "Rock, 2"),
        ("pageup", 0, "(all)"),
    ] {
        keys(cx, stroke);

        assert_eq!(harness.chosen(cx), chosen, "{stroke}");
        assert_eq!(current_name(cx), current, "{stroke}");
    }
    assert_eq!(harness.rig.sent(), [], "moving plays nothing");
}

#[gpui_kit::test]
fn a_key_that_chooses_nothing_new_leaves_the_view(app: &TestAppContext) {
    let (harness, cx) = open(app);
    keys(cx, "tab tab end");
    let playlist = harness.show_playlist(cx);

    keys(cx, "end down");

    assert_eq!(harness.viewed(cx), playlist);
    assert_eq!(harness.chosen(cx), 2, "still chosen");
}

#[gpui_kit::test]
fn a_click_moves_the_current_value_and_takes_a_choice_back(app: &TestAppContext) {
    let (harness, cx) = open(app);

    click_genre(cx, 2.0);
    assert!(has_focus(cx, &harness.genre));
    assert_eq!(harness.chosen(cx), 3);
    assert_eq!(current_name(cx), "Pop, 3");
    click_genre(cx, 2.0);
    assert_eq!(harness.chosen(cx), 0);
    assert_eq!(current_name(cx), "Pop, 3", "the keys go on from it");

    keys(cx, "down");

    assert_eq!(harness.chosen(cx), 2);
    assert_eq!(current_name(cx), "Rock, 2");
}

#[gpui_kit::test]
fn enter_plays_the_current_values_own_tracks_and_chooses_nothing(app: &TestAppContext) {
    let (harness, cx) = open(app);
    click_genre(cx, 2.0);
    click_genre(cx, 2.0);

    keys(cx, "enter");

    let sent = harness.rig.sent();
    let [Command::SendToNewPlaylist { name, tracks, play }] = sent.as_slice() else {
        panic!("one send, got {sent:?}");
    };
    assert_eq!((name.as_str(), tracks.len(), *play), ("Pop", 3, Some(0)));
    assert_eq!(harness.chosen(cx), 0);
}

fn menu_key_picks(app: &TestAppContext, item: &str) -> Command {
    let (harness, cx) = open(app);
    let (state, _) = playlists();
    harness
        .rig
        .session
        .update(cx, |session, _| *session = state);
    redraw(cx);
    keys(cx, "tab tab down down");

    keys(cx, "shift-f10");
    assert!(!has_focus(cx, &harness.genre), "the menu has it");
    keys(cx, item);

    assert!(has_focus(cx, &harness.genre), "given back");
    assert_eq!(current_name(cx), "Pop, 3", "the menu kept its keys");
    let sent = harness.rig.sent();
    let [command] = sent.as_slice() else {
        panic!("one command, got {sent:?}");
    };
    command.clone()
}

#[gpui_kit::test]
fn the_menu_key_adds_the_current_value_to_a_new_playlist(app: &TestAppContext) {
    let command = menu_key_picks(app, "down right enter");

    assert!(
        matches!(&command, Command::SendToNewPlaylist { name, tracks, play: None }
            if name == "Pop" && tracks.len() == 3),
        "{command:?}"
    );
}

#[gpui_kit::test]
fn the_menu_key_adds_the_current_value_to_a_playlist(app: &TestAppContext) {
    let command = menu_key_picks(app, "down right down enter");

    assert!(
        matches!(&command, Command::Append { tracks, .. } if tracks.len() == 3),
        "{command:?}"
    );
}

#[gpui_kit::test]
fn the_menu_key_plays_the_current_value_next(app: &TestAppContext) {
    let command = menu_key_picks(app, "down down enter");

    assert!(
        matches!(&command, Command::EnqueueTracks { tracks, .. } if tracks.len() == 3),
        "{command:?}"
    );
}

#[gpui_kit::test]
fn the_menu_key_queues_the_current_value(app: &TestAppContext) {
    let command = menu_key_picks(app, "down down down enter");

    assert!(
        matches!(&command, Command::EnqueueTracks { tracks, before: None } if tracks.len() == 3),
        "{command:?}"
    );
}

#[gpui_kit::test]
fn the_current_value_stays_current_after_a_recount(app: &TestAppContext) {
    let (harness, cx) = open(app);
    keys(cx, "tab tab end");

    // No `Metal` track has an artist with an `e`, so `Rock` moves up a row.
    harness.search(cx, "artist:e");

    let tree = tree(cx);
    let current = reported_focus(&tree);
    assert_eq!(current["label"], "Rock, 2");
    assert_eq!(current["position_in_set"], 3);
    assert_eq!(current["size_of_set"], 3);
}

#[gpui_kit::test]
fn a_current_value_a_recount_takes_away_leaves_the_keys_on_all(app: &TestAppContext) {
    let (harness, cx) = open(app);
    keys(cx, "tab tab end");

    harness.search(cx, "artist:cher");
    assert_eq!(current_name(cx), "(all)");
    assert_eq!(harness.chosen(cx), 0, "`Rock` is still chosen");
    keys(cx, "up");

    assert_eq!(harness.chosen(cx), 3, "only the search now");
}

#[gpui_kit::test]
fn each_filter_and_its_values_are_named_and_counted(app: &TestAppContext) {
    let (_, cx) = open(app);
    keys(cx, "tab tab down");

    let tree = tree(cx);

    let mut names: Vec<_> = of_role(&tree, "Grid")
        .into_iter()
        .map(|grid| (grid["label"].clone(), grid["row_count"].clone()))
        .collect();
    names.sort_by_key(|(name, _)| name.to_string());
    assert_eq!(
        names,
        [
            // The chosen genre leaves the artists one value.
            (Value::from("Filter by artist"), Value::from(2)),
            (Value::from("Filter by genre"), Value::from(4)),
        ]
    );
    let chosen = row_named(&tree, "Metal, 1");
    assert_eq!(chosen["selected"], true);
    assert_eq!(chosen["position_in_set"], 2);
    assert_eq!(chosen["size_of_set"], 4);
    assert_eq!(row_named(&tree, "Pop, 3")["selected"], false);
    let pressable = chosen["on_action"]
        .as_array()
        .is_some_and(|actions| actions.iter().any(|action| action == "Click"));
    assert!(pressable, "{chosen:#}");
}

#[gpui_kit::test]
fn a_right_click_leaves_the_current_value_and_the_choice(app: &TestAppContext) {
    let (harness, cx) = open(app);
    keys(cx, "tab tab down");
    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("before").bounds().bottom()
    });
    let rock = point(px(100.0), at + tokens::ROW_HEIGHT * 3.5);

    cx.simulate_mouse_down(rock, gpui_kit::MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(rock, gpui_kit::MouseButton::Right, Modifiers::none());
    redraw(cx);
    keys(cx, "escape");

    assert_eq!(harness.chosen(cx), 1);
    assert_eq!(current_name(cx), "Metal, 1");
    assert!(has_focus(cx, &harness.genre));
}

/// Where the current row's frame is drawn, if the row is drawn at all.
fn frame_top(cx: &mut VisualTestContext) -> Option<gpui_kit::Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("current-row")
            .map(|mark| mark.bounds().top())
    })
}

/// More genres than the pane shows, `g00` to `g39`.
fn forty_genres(harness: &Harness, cx: &mut VisualTestContext) {
    let tracks = (0..40)
        .map(|at| {
            let mut track = Track::new(Source::File(format!("/m/{at}.flac").into()));
            let genre = Arc::<str>::from(format!("g{at:02}"));
            track.tags = std::iter::once((FieldName::from("GENRE"), genre)).collect();
            Arc::new(track)
        })
        .collect();
    harness.rig.library.update(cx, |library, cx| {
        *library = Arc::new(Snapshot::from_tracks(tracks));
        cx.notify();
    });
    redraw(cx);
}

/// Turns the wheel over the genre filter until its first row is in view.
fn wheel_to_the_top(cx: &mut VisualTestContext) {
    let top = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("before").bounds().bottom()
    });
    cx.simulate_event(ScrollEvent {
        position: point(px(100.0), top + tokens::ROW_HEIGHT * 2.0),
        delta: ScrollDelta::Pixels(point(px(0.0), px(10_000.0))),
        ..ScrollEvent::default()
    });
    redraw(cx);
}

/// Leaves the genre filter on its last value, scrolled back to its top, with the focus on the
/// artist filter after it.
fn scrolled_away_from_the_last_genre(harness: &Harness, cx: &mut VisualTestContext) {
    forty_genres(harness, cx);
    keys(cx, "tab tab end tab");
    wheel_to_the_top(cx);
}

#[gpui_kit::test]
fn coming_to_a_filter_by_tab_shows_its_current_value(app: &TestAppContext) {
    // Backwards from the filter after it, and forwards from the button before it.
    for there in ["shift-tab", "shift-tab shift-tab tab"] {
        let (harness, cx) = open(app);
        scrolled_away_from_the_last_genre(&harness, cx);
        let chosen = harness.chosen(cx);

        keys(cx, there);

        assert!(has_focus(cx, &harness.genre), "{there}");
        assert!(frame_top(cx).is_some(), "{there}: framed, so in view");
        assert_eq!(current_name(cx), "g39, 1", "{there}");
        assert_eq!(harness.chosen(cx), chosen, "{there}: chooses nothing");
        assert_eq!(harness.rig.sent(), [], "{there}");
    }
}

#[gpui_kit::test]
fn a_filter_that_has_the_focus_stays_where_the_wheel_takes_it(app: &TestAppContext) {
    let (harness, cx) = open(app);
    forty_genres(&harness, cx);
    keys(cx, "tab tab end");

    wheel_to_the_top(cx);
    redraw(cx);

    assert_eq!(frame_top(cx), None, "the current value is out of view");
}

#[gpui_kit::test]
fn closing_a_right_click_menu_leaves_a_scrolled_filter_where_it_is(app: &TestAppContext) {
    let (harness, cx) = open(app);
    forty_genres(&harness, cx);
    keys(cx, "tab tab end");
    wheel_to_the_top(cx);
    let top = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("before").bounds().bottom()
    });
    let at = point(px(100.0), top + tokens::ROW_HEIGHT * 2.5);

    cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, Modifiers::none());
    redraw(cx);
    assert!(!has_focus(cx, &harness.genre), "the menu has it");
    keys(cx, "escape");

    assert!(has_focus(cx, &harness.genre), "given back");
    assert_eq!(
        frame_top(cx),
        None,
        "the current value is still out of view"
    );
}

#[gpui_kit::test]
fn a_click_in_a_scrolled_filter_chooses_the_row_clicked(app: &TestAppContext) {
    let (harness, cx) = open(app);
    scrolled_away_from_the_last_genre(&harness, cx);

    // The key pressed last was a Tab, and it is the click that brings the focus.
    click_genre(cx, 2.0);

    assert_eq!(current_name(cx), "g01, 1");
    assert!(has_focus(cx, &harness.genre));
}

#[gpui_kit::test]
fn a_key_scrolls_to_the_value_it_goes_to(app: &TestAppContext) {
    let (harness, cx) = open(app);
    forty_genres(&harness, cx);
    keys(cx, "tab tab");
    let first = frame_top(cx).expect("`(all)` is framed");

    keys(cx, "end");

    assert!(
        frame_top(cx).is_some_and(|top| top > first),
        "in view, below"
    );
    keys(cx, "home");
    assert_eq!(frame_top(cx), Some(first));
}
