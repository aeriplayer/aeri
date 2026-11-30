//! The tabs in a headless window: clicks and drags in, commands out.

use std::cell::RefCell;
use std::rc::Rc;

use aeri_player::{PlayerState, PlaylistId};
use aeri_script::{Fallbacks, Query};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
};

use super::{PlaylistTabs, What};
use crate::commands::{Command, Commands};
use crate::models::{Models, Viewed};
use crate::testing::{block_on, click, press, redraw, seed};
use crate::tokens;
use crate::widget::Widget as _;

struct Harness {
    view: Entity<PlaylistTabs>,
    session: Entity<PlayerState>,
    viewed: Entity<Viewed>,
    sent: Rc<RefCell<Vec<Command>>>,
}

impl Harness {
    fn sent(&self) -> Vec<Command> {
        self.sent.borrow().clone()
    }

    fn viewed(&self, cx: &VisualTestContext) -> Option<PlaylistId> {
        cx.read_entity(&self.viewed, |viewed, _| viewed.0)
    }
}

fn harness(app: &mut TestAppContext, state: PlayerState) -> (Harness, &mut VisualTestContext) {
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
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
        fallbacks: Fallbacks::default(),
        commands: Commands::recorded_by(move |command| log.borrow_mut().push(command)),
        error,
    };
    let (view, cx) = app.add_window_view(|window, cx| PlaylistTabs::new((), &models, window, cx));
    redraw(cx);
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

/// A state with the seeded playlist, then `names` made after it, and the ids in tab order.
fn state_with(names: &[&str]) -> (PlayerState, Vec<PlaylistId>) {
    let seed = seed();
    let mut ids = vec![seed.playlist];
    for name in names {
        ids.push(block_on(seed.player.create_playlist((*name).to_owned())).expect("made"));
    }
    (seed.player.subscribe().borrow().clone(), ids)
}

/// The middle of the tab at `index`.
fn tab_at(cx: &mut VisualTestContext, index: usize) -> gpui_kit::Point<gpui_kit::Pixels> {
    let bounds = cx
        .debug_bounds(["tab-0", "tab-1", "tab-2", "tab-3"][index])
        .expect("the tab is drawn");
    point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    )
}

#[gpui_kit::test]
fn a_click_shows_that_playlist_and_changes_nothing_in_the_player(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let (harness, cx) = harness(app, state);

    let at = tab_at(cx, 1);
    click(cx, at);

    assert_eq!(harness.viewed(cx), Some(ids[1]));
    assert_eq!(harness.sent(), [], "the active playlist is not changed");
}

#[gpui_kit::test]
fn a_double_click_renames_in_place_and_typing_replaces_the_name(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let (harness, cx) = harness(app, state);
    let at = tab_at(cx, 1);

    click(cx, at);
    press(cx, at, Modifiers::none(), 2);
    cx.simulate_input("x");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        harness.sent(),
        [Command::RenamePlaylist {
            playlist: ids[1],
            name: "x".to_owned(),
        }]
    );
    assert!(cx.read_entity(&harness.view, |view, _| view.editing.is_none()));
}

#[gpui_kit::test]
fn an_empty_name_is_refused_and_stays_open(app: &mut TestAppContext) {
    let (state, _) = state_with(&[]);
    let (harness, cx) = harness(app, state);
    let at = tab_at(cx, 0);
    press(cx, at, Modifiers::none(), 2);
    cx.simulate_keystrokes("cmd-a backspace enter");
    cx.simulate_keystrokes("ctrl-a backspace enter");

    assert_eq!(harness.sent(), []);
    cx.read_entity(&harness.view, |view, _| {
        let editing = view.editing.as_ref().expect("still editing");
        assert!(editing.error.is_some());
    });
}

#[gpui_kit::test]
fn plus_asks_for_a_playlist_and_shows_it_when_it_arrives(app: &mut TestAppContext) {
    let seed = seed();
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state);

    cx.update_entity(&harness.view, PlaylistTabs::add);
    let made = block_on(seed.player.create_playlist("New playlist".to_owned())).expect("made");
    let arrived = seed.player.subscribe().borrow().clone();
    harness.session.update(cx, |session, cx| {
        *session = arrived;
        cx.notify();
    });
    redraw(cx);

    assert_eq!(
        harness.sent(),
        [Command::CreatePlaylist {
            name: "New playlist".to_owned()
        }]
    );
    assert_eq!(harness.viewed(cx), Some(made));
    cx.read_entity(&harness.view, |view, _| {
        let editing = view.editing.as_ref().expect("ready to be named");
        assert_eq!(editing.playlist, made);
    });
}

#[gpui_kit::test]
fn dragging_a_tab_onto_another_moves_it_before_that_one(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["b", "c"]);
    let (harness, cx) = harness(app, state);
    let (from, to) = (tab_at(cx, 2), tab_at(cx, 0));

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x + px(6.0), from.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(
        harness.sent(),
        [Command::MovePlaylistBefore {
            playlist: ids[2],
            before: Some(ids[0]),
        }]
    );
}

#[gpui_kit::test]
fn dropping_a_tab_beside_itself_sends_nothing(app: &mut TestAppContext) {
    let (state, _) = state_with(&["b", "c"]);
    let (harness, cx) = harness(app, state);
    let (from, to) = (tab_at(cx, 1), tab_at(cx, 2));

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x + px(6.0), from.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn dropping_a_tab_after_the_last_moves_it_to_the_end(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["b", "c"]);
    let (harness, cx) = harness(app, state);
    let from = tab_at(cx, 0);
    let to = cx
        .debug_bounds("add-playlist")
        .expect("the plus is drawn")
        .center();

    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x + px(6.0), from.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());

    assert_eq!(
        harness.sent(),
        [Command::MovePlaylistBefore {
            playlist: ids[0],
            before: None,
        }]
    );
}

#[gpui_kit::test]
fn a_delete_is_sent_only_after_it_is_confirmed(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["b"]);
    let (harness, cx) = harness(app, state);

    cx.update_entity(&harness.view, |view, cx| {
        view.confirming = Some(ids[1]);
        view.confirm_delete(cx);
    });
    assert_eq!(
        harness.sent(),
        [Command::DeletePlaylist { playlist: ids[1] }]
    );

    cx.update_entity(&harness.view, PlaylistTabs::confirm_delete);
    assert_eq!(harness.sent().len(), 1, "nothing was asked");
}

#[gpui_kit::test]
fn an_autoplaylist_edits_its_query_and_a_bad_one_is_refused(app: &mut TestAppContext) {
    let seed = seed();
    let query = Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    let auto = block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state);
    let type_query = |cx: &mut VisualTestContext, text: &str| {
        cx.update(|window, app| {
            harness.view.update(app, |view, cx| {
                view.editing = None;
                view.start_editing(auto, What::Query, window, cx);
                let input = view.editing.as_ref().expect("editing").input.clone();
                input.update(cx, |input, cx| input.set_value(text, window, cx));
                view.commit(cx);
            });
        });
    };

    type_query(cx, "title:(");
    assert_eq!(harness.sent(), []);
    assert!(cx.read_entity(&harness.view, |view, _| {
        view.editing.as_ref().is_some_and(|e| e.error.is_some())
    }));

    type_query(cx, "title:b");
    let sent = harness.sent();
    let [Command::SetQuery { playlist, query }] = sent.as_slice() else {
        panic!("one SetQuery, got {sent:?}");
    };
    assert_eq!(*playlist, auto);
    assert_eq!(query.source(), "title:b");
}

#[test]
fn the_view_falls_back_when_the_chosen_playlist_is_gone() {
    let (long, long_ids) = state_with(&["b", "c", "d"]);
    let (short, short_ids) = state_with(&[]);
    drop(long);

    let shown = crate::models::shown_playlist(&short, Viewed(Some(long_ids[3])));

    assert_eq!(shown, Some(short_ids[0]), "the first playlist");
}

#[test]
fn tabs_take_no_settings() {
    let read = |source: &str| {
        let table: toml::Table = source.parse().expect("TOML");
        PlaylistTabs::settings(&table, &Fallbacks::default())
            .err()
            .map(|error| error.to_string())
    };

    assert!(read("").is_none());
    assert!(read("size = 3").expect("an error").contains("size"));
}
