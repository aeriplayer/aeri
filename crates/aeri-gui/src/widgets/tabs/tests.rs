//! The tabs in a headless window: clicks and drags in, commands out.

use aeri_core::PlaybackState;
use aeri_player::{PlayerState, PlaylistId};
use aeri_script::{Fallbacks, Query};
use gpui_kit::component::input::InputEvent;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
};

use super::{PlaylistTabs, Tab, Target, tab_states};
use crate::browse::Part;
use crate::commands::Command;
use crate::file_drop::Onto;
use crate::models::{Request, Viewed};
use crate::testing::{
    Rig, Seed, block_on, click, click_before_parking, drop_files, playlists, press, redraw, rig,
    seed,
};
use crate::widget::Widget as _;

struct Harness {
    rig: Rig,
    view: Entity<PlaylistTabs>,
}

impl std::ops::Deref for Harness {
    type Target = Rig;

    fn deref(&self) -> &Rig {
        &self.rig
    }
}

fn harness(app: &mut TestAppContext, state: PlayerState) -> (Harness, &mut VisualTestContext) {
    let rig = rig(app, state, PlaybackState::Stopped);
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| PlaylistTabs::new((), &models, window, cx));
    redraw(cx);
    (Harness { rig, view }, cx)
}

impl Harness {
    fn viewed(&self, cx: &VisualTestContext) -> Option<PlaylistId> {
        cx.read_entity(&self.viewed, |viewed, _| match viewed {
            Viewed::Playlist(chosen) => *chosen,
            Viewed::Selection => None,
        })
    }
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
fn a_click_on_the_playlist_shown_keeps_it_when_a_search_ends_after(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let (harness, cx) = harness(app, state);
    let at = tab_at(cx, 1);
    click(cx, at);
    let search = Query::parse("love", &Fallbacks::default()).expect("a query");

    cx.update(|window, app| {
        harness.browse.update(app, |browse, cx| {
            browse.set(Part::Search, Some(search), cx);
        });
        click_before_parking(window, app, at);
    });
    cx.run_until_parked();

    assert_eq!(harness.viewed(cx), Some(ids[1]));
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

/// Chooses the item of the `+` menu that is `down` presses of the arrow from the top.
fn choose_from_plus(cx: &mut VisualTestContext, down: usize) {
    let at = cx
        .debug_bounds("add-menu")
        .expect("the plus is drawn")
        .center();
    click(cx, at);
    redraw(cx);
    for _ in 0..down {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    redraw(cx);
}

/// Tells the view that `made` was made, as `seed`'s player has it now.
fn arrives(harness: &Harness, cx: &mut VisualTestContext, seed: &Seed, made: PlaylistId) {
    let state = seed.player.subscribe().borrow().clone();
    harness.session.update(cx, |session, cx| {
        *session = state;
        cx.notify();
    });
    harness.made.update(cx, |it, cx| {
        *it = Some(made);
        cx.notify();
    });
    redraw(cx);
}

fn named(harness: &Harness, cx: &VisualTestContext) -> Option<PlaylistId> {
    cx.read_entity(&harness.view, |view, _| {
        match view.editing.as_ref()?.target {
            Target::Name(playlist) => Some(playlist),
            Target::Query(_) | Target::NewQuery => None,
        }
    })
}

#[gpui_kit::test]
fn plus_offers_a_playlist_which_is_shown_and_named_once_made(app: &mut TestAppContext) {
    let seed = seed();
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state);

    choose_from_plus(cx, 1);
    let made = block_on(seed.player.create_playlist("New playlist".to_owned())).expect("made");
    arrives(&harness, cx, &seed, made);

    assert_eq!(
        harness.sent(),
        [Command::CreatePlaylist {
            name: "New playlist".to_owned()
        }]
    );
    assert_eq!(harness.viewed(cx), Some(made));
    assert_eq!(named(&harness, cx), Some(made));
}

#[gpui_kit::test]
fn the_key_makes_a_playlist_at_once(app: &mut TestAppContext) {
    let (state, _) = state_with(&[]);
    let (harness, cx) = harness(app, state);

    harness.requests.update(cx, |requests, cx| {
        requests.0 = Some(Request::NewPlaylist);
        cx.notify();
    });
    cx.run_until_parked();

    assert_eq!(
        harness.sent(),
        [Command::CreatePlaylist {
            name: "New playlist".to_owned()
        }]
    );
}

#[gpui_kit::test]
fn a_new_autoplaylist_asks_for_its_query_in_a_tab(app: &mut TestAppContext) {
    let (state, _) = state_with(&[]);
    let (harness, cx) = harness(app, state);

    choose_from_plus(cx, 2);
    assert_eq!(
        harness.sent(),
        [],
        "nothing is made before there is a query"
    );
    cx.simulate_input("title:a");
    cx.simulate_keystrokes("enter");

    let sent = harness.sent();
    let [Command::CreateAutoplaylist { name, query }] = sent.as_slice() else {
        panic!("one autoplaylist, got {sent:?}");
    };
    assert_eq!(name, "New autoplaylist");
    assert_eq!(query.source(), "title:a");
    assert!(cx.read_entity(&harness.view, |view, _| view.editing.is_none()));
}

#[gpui_kit::test]
fn a_new_autoplaylist_whose_query_does_not_parse_says_why_and_makes_nothing(
    app: &mut TestAppContext,
) {
    let (state, _) = state_with(&[]);
    let (harness, cx) = harness(app, state);

    choose_from_plus(cx, 2);
    cx.simulate_input("title:(");
    cx.simulate_keystrokes("enter");

    assert_eq!(harness.sent(), []);
    cx.read_entity(&harness.view, |view, _| {
        let editing = view.editing.as_ref().expect("still editing");
        assert!(editing.error.is_some());
    });
}

#[gpui_kit::test]
fn a_playlist_made_before_the_state_has_it_is_named_when_it_does(app: &mut TestAppContext) {
    let seed = seed();
    let state = seed.player.subscribe().borrow().clone();
    let (harness, cx) = harness(app, state);
    let made = block_on(seed.player.create_playlist("late".to_owned())).expect("made");

    harness.made.update(cx, |it, cx| {
        *it = Some(made);
        cx.notify();
    });
    redraw(cx);
    assert_eq!(named(&harness, cx), None);
    let arrived = seed.player.subscribe().borrow().clone();
    harness.session.update(cx, |session, cx| {
        *session = arrived;
        cx.notify();
    });
    redraw(cx);

    assert_eq!(named(&harness, cx), Some(made));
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
                view.start_editing(Target::Query(auto), window, cx);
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

    let shown = crate::models::shown_playlist(&short, Viewed::Playlist(Some(long_ids[3])));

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

#[test]
fn each_tab_knows_whether_it_is_shown_and_whether_it_plays_next() {
    let (mut state, ids) = state_with(&["second"]);
    state.active = Some(ids[0]);

    assert_eq!(
        tab_states(&state, Some(ids[1])),
        [
            Tab {
                index: 0,
                shown: false,
                active: true
            },
            Tab {
                index: 1,
                shown: true,
                active: false
            },
        ]
    );
}

#[gpui_kit::test]
fn a_confirmation_ends_when_its_playlist_is_gone_and_not_before(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let mut without = state.clone();
    without.playlists = state.playlists.iter().take(1).cloned().collect();
    let (harness, cx) = harness(app, state.clone());
    cx.update_entity(&harness.view, |view, _| view.confirming = Some(ids[1]));
    let confirming = |cx: &VisualTestContext| cx.read_entity(&harness.view, |v, _| v.confirming);

    harness.session.update(cx, |session, cx| {
        *session = state;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(confirming(cx), Some(ids[1]), "its playlist is still there");

    harness.session.update(cx, |session, cx| {
        *session = without;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(confirming(cx), None);
}

#[gpui_kit::test]
fn an_edit_ends_when_its_playlist_is_gone_and_not_before(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let mut without = state.clone();
    without.playlists = state.playlists.iter().take(1).cloned().collect();
    let (harness, cx) = harness(app, state.clone());
    let at = tab_at(cx, 1);
    press(cx, at, Modifiers::none(), 2);

    harness.session.update(cx, |session, cx| {
        *session = state;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(named(&harness, cx), Some(ids[1]), "it is still there");

    harness.session.update(cx, |session, cx| {
        *session = without;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(named(&harness, cx), None);
}

#[gpui_kit::test]
fn losing_focus_ends_an_edit_and_a_cancel_for_another_playlist_does_not(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let (harness, cx) = harness(app, state);
    let at = tab_at(cx, 1);
    press(cx, at, Modifiers::none(), 2);
    let editing =
        |cx: &VisualTestContext| cx.read_entity(&harness.view, |view, _| view.editing.is_some());
    assert!(editing(cx), "the name is open for editing");

    cx.update_entity(&harness.view, |view, cx| {
        view.cancel(Target::Name(ids[0]), cx);
    });
    assert!(editing(cx), "another playlist's cancel leaves it open");

    let input = cx.read_entity(&harness.view, |view, _| {
        view.editing.as_ref().expect("editing").input.clone()
    });
    input.update(cx, |_, cx| cx.emit(InputEvent::Blur));
    cx.run_until_parked();
    assert!(!editing(cx), "losing focus ends the edit");
}

/// The command that adds `a.flac` there.
fn added(onto: Onto) -> Command {
    Command::AddFiles {
        paths: vec!["a.flac".into()],
        onto,
    }
}

#[gpui_kit::test]
fn files_dropped_on_a_tab_are_added_at_the_end_of_its_playlist(app: &mut TestAppContext) {
    let (state, ids) = state_with(&["second"]);
    let (harness, cx) = harness(app, state);
    let second = tab_at(cx, 1);

    drop_files(cx, second, &["a.flac"]);

    assert_eq!(
        harness.sent(),
        [added(Onto::Playlist {
            playlist: ids[1],
            before: None,
        })]
    );
}

#[gpui_kit::test]
fn files_cannot_be_dropped_on_the_tab_of_an_autoplaylist(app: &mut TestAppContext) {
    let (state, _) = playlists();
    let (harness, cx) = harness(app, state);
    let auto = tab_at(cx, 1);

    drop_files(cx, auto, &["a.flac"]);

    assert_eq!(harness.sent(), []);
}

#[gpui_kit::test]
fn files_dropped_on_the_plus_or_the_empty_strip_make_new_playlists(app: &mut TestAppContext) {
    let (state, _) = state_with(&[]);
    let (harness, cx) = harness(app, state);
    let plus = cx.debug_bounds("add-menu").expect("drawn").center();
    let strip = cx.debug_bounds("add-playlist").expect("drawn").center();

    drop_files(cx, plus, &["a.flac"]);
    drop_files(cx, strip, &["a.flac"]);

    assert_eq!(
        harness.sent(),
        [added(Onto::NewPlaylists), added(Onto::NewPlaylists)]
    );
}
