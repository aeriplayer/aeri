use aeri_core::Volume;
use aeri_layout::{DEFAULT_KEYS, Keymap};
use aeri_player::PlaybackOrder;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    AppContext as _, Entity, ParentElement as _, TestAppContext, VisualTestContext, WindowOptions,
};

use super::{CONTEXTS, bindings, handle, spelled};
use crate::actions;
use crate::commands::Command;
use crate::models::Request;
use crate::testing::{
    Rig, Rooted, bind_default_keys, browse_rig, key_down, key_up, opened, redraw, tap,
    window_showing_nothing,
};
use crate::tokens;
use crate::widget::Widget as _;
use crate::widgets::search::Search;
use crate::widgets::tabs::PlaylistTabs;
use crate::widgets::track_rows::CONTEXT as PLAYLIST_CONTEXT;
use crate::widgets::transport::Transport;

fn keymap(source: &str) -> Keymap {
    Keymap::parse(source, &actions::ids(), &CONTEXTS).expect("the keymap parses")
}

#[test]
fn secondary_is_cmd_on_macos_and_ctrl_elsewhere_in_every_stroke() {
    let secondary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    assert_eq!(spelled("secondary-f"), format!("{secondary}-f"));
    assert_eq!(
        spelled("secondary-shift-k secondary-c"),
        format!("{secondary}-shift-k {secondary}-c")
    );
    assert_eq!(spelled("space"), "space");
}

#[test]
fn every_binding_of_the_default_keys_is_spelled_right_and_all_but_five_actions_have_one() {
    let parsed = keymap(DEFAULT_KEYS);

    let app = TestAppContext::single();
    let made = app.update(|cx| bindings(&parsed, cx).map(|made| made.len()));

    assert_eq!(made, Ok(parsed.bindings.len()));
    let unbound: Vec<_> = actions::ids()
        .into_iter()
        .filter(|id| !parsed.bindings.iter().any(|binding| binding.action == *id))
        .collect();
    // Each is chosen from a menu; a user can give it a key.
    assert_eq!(
        unbound,
        [
            "play-next",
            "move-or-rename",
            "move-to-trash",
            "add-folder",
            "edit-layout"
        ]
    );
}

#[test]
fn a_key_that_is_not_a_key_names_its_line() {
    let source = "[[binding]]\nkey = \"hyper-x-y-z\"\naction = \"next\"\ncontext = \"global\"\n";
    let parsed = keymap(source);
    let app = TestAppContext::single();

    let error = app
        .update(|cx| bindings(&parsed, cx))
        .map(|made| made.len())
        .expect_err("not a key");

    assert_eq!((error.line, error.column), (1, 1));
    assert!(error.message.contains("hyper-x-y-z"), "{}", error.message);
}

#[test]
fn an_unknown_action_or_context_is_refused_before_any_key_is_read() {
    let wrong_action = "[[binding]]\nkey = \"x\"\naction = \"fly\"\ncontext = \"global\"\n";
    let wrong_context = "[[binding]]\nkey = \"x\"\naction = \"next\"\ncontext = \"nowhere\"\n";

    assert!(Keymap::parse(wrong_action, &actions::ids(), &CONTEXTS).is_err());
    assert!(Keymap::parse(wrong_context, &actions::ids(), &CONTEXTS).is_err());
}

fn search_harness(app: &mut TestAppContext) -> (Rig, Entity<Search>, &mut VisualTestContext) {
    let rig = browse_rig(app);
    bind_default_keys(app);
    let models = rig.models.clone();
    app.update(|cx| handle(&models, cx));
    let held = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (_, cx) = app.add_window_view(|window, cx| {
        let search = cx.new(|cx| Search::new((), &models, window, cx));
        *held.borrow_mut() = Some(search.clone());
        Rooted::new(search.into(), window, cx)
    });
    redraw(cx);
    let view = held.borrow().clone().expect("the view was built");
    (rig, view, cx)
}

fn typed(cx: &VisualTestContext, view: &Entity<Search>) -> String {
    cx.read_entity(view, |view, cx| view.input.read(cx).value().to_string())
}

#[gpui_kit::test]
fn space_pauses_anywhere_but_in_a_text_box(app: &mut TestAppContext) {
    let (rig, view, cx) = search_harness(app);

    cx.simulate_keystrokes("space");
    assert_eq!(rig.sent(), [Command::Play], "nothing is focused: it plays");

    let input = cx.read_entity(&view, |view, _| view.input.clone());
    cx.update(|window, app| input.update(app, |input, cx| input.focus(window, cx)));
    cx.simulate_keystrokes("space");

    assert_eq!(rig.sent().len(), 1, "in the search box it is a space");
    assert_eq!(typed(cx, &view), " ");
}

#[gpui_kit::test]
fn the_secondary_arrows_skip_and_change_the_volume(app: &mut TestAppContext) {
    let (rig, _, cx) = search_harness(app);
    let secondary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    for key in ["right", "left", "up", "down"] {
        cx.simulate_keystrokes(&format!("{secondary}-{key}"));
    }

    assert_eq!(
        rig.sent(),
        [
            Command::Next,
            Command::Previous,
            Command::SetVolume(Volume::UNITY),
            Command::SetVolume(Volume::from_db(-aeri_player::VOLUME_STEP_DB)),
        ]
    );
}

#[gpui_kit::test]
fn secondary_f_puts_the_cursor_in_the_search_box(app: &mut TestAppContext) {
    let (rig, view, cx) = search_harness(app);
    let secondary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(&format!("{secondary}-f"));
    cx.simulate_input("abc");

    assert_eq!(typed(cx, &view), "abc");
    assert_eq!(
        cx.read_entity(&rig.requests, |requests, _| requests.0.clone()),
        Some(Request::FocusSearch)
    );
}

#[gpui_kit::test]
fn secondary_t_makes_a_playlist(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    bind_default_keys(app);
    let models = rig.models.clone();
    app.update(|cx| handle(&models, cx));
    let (_, cx) = app.add_window_view(|window, cx| {
        let tabs = cx.new(|cx| PlaylistTabs::new((), &models, window, cx));
        Rooted::new(tabs.into(), window, cx)
    });
    redraw(cx);
    let secondary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(&format!("{secondary}-t"));

    assert_eq!(
        rig.sent(),
        [Command::CreatePlaylist {
            name: "New playlist".to_owned()
        }]
    );
}

#[test]
fn each_context_has_its_own_predicate() {
    assert_eq!(super::predicate("playlist", "space"), PLAYLIST_CONTEXT);
    assert_eq!(super::predicate("text", "enter"), "Input");
    assert_eq!(super::predicate("global", "q"), "!Input && !Dialog");
    // Only the press of a control itself gives way to the control.
    for key in ["space", "enter", "space x"] {
        assert_eq!(
            super::predicate("global", key),
            "!Input && !Dialog && !Control && !PopupMenu",
            "{key}"
        );
    }
    for key in ["shift-space", "ctrl-enter", "x space"] {
        assert_eq!(
            super::predicate("global", key),
            "!Input && !Dialog",
            "{key}"
        );
    }
}

/// How often Enter confirmed a dialog with the focus in a text box: pressed, repeated twice, let
/// go, and pressed again. `marked` is whether the platform says that a repeat is one.
fn confirms_from_a_text_box(app: &TestAppContext, marked: bool) -> [usize; 2] {
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    let cx = window_showing_nothing(app);
    let confirms = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = std::rc::Rc::clone(&confirms);
    cx.update(|window, cx| {
        let input = cx.new(|cx| InputState::new(window, cx));
        let shown = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let counted = std::rc::Rc::clone(&counted);
            dialog.child(Input::new(&shown)).on_ok(move |_, _, _| {
                counted.set(counted.get() + 1);
                false
            })
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    });
    redraw(cx);

    for is_held in [false, marked, marked] {
        key_down(cx, "enter", is_held);
    }
    let held = confirms.get();
    key_up(cx, "enter");
    tap(cx, "enter");
    [held, confirms.get()]
}

#[gpui_kit::test]
fn an_enter_held_in_a_dialogs_text_box_confirms_once(app: &TestAppContext) {
    assert_eq!(confirms_from_a_text_box(app, true), [1, 2]);
}

#[gpui_kit::test]
fn an_enter_held_in_a_dialogs_text_box_confirms_once_when_repeats_are_not_marked(
    app: &TestAppContext,
) {
    assert_eq!(confirms_from_a_text_box(app, false), [1, 2]);
}

/// The transport in a window with `extra` bound after the default keys.
fn transport_harness<'a>(app: &'a TestAppContext, extra: &str) -> (Rig, &'a mut VisualTestContext) {
    let rig = browse_rig(app);
    let parsed = keymap(&format!("{DEFAULT_KEYS}\n{extra}"));
    app.update(|cx| super::bind(&parsed, cx).expect("the keys are spelled right"));
    let models = rig.models.clone();
    app.update(|cx| handle(&models, cx));
    // With the component library's root, which has Tab move the focus and dialogs and menus
    // open over the window.
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let transport = cx.new(|cx| Transport::new((), &models, window, cx));
        cx.new(|cx| Rooted::new(transport.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    (rig, cx)
}

/// The transport's buttons, by how often Tab is pressed to reach them. A click gives a button no
/// focus.
const STOP: usize = 3;
const ORDER: usize = 5;

fn focus(cx: &mut VisualTestContext, tabs: usize) {
    for _ in 0..tabs {
        cx.simulate_keystrokes("tab");
        redraw(cx);
    }
}

#[gpui_kit::test]
fn space_and_enter_press_the_focused_button(app: &TestAppContext) {
    let (rig, cx) = transport_harness(app, "");
    focus(cx, STOP);

    tap(cx, "space");
    tap(cx, "enter");

    assert_eq!(rig.sent(), [Command::Stop, Command::Stop]);
}

#[gpui_kit::test]
fn a_global_enter_does_not_take_it_from_a_focused_button(app: &TestAppContext) {
    let enter = "[[binding]]\nkey = \"enter\"\naction = \"next\"\ncontext = \"global\"\n";
    let (rig, cx) = transport_harness(app, enter);

    tap(cx, "enter");
    focus(cx, STOP);
    tap(cx, "enter");

    assert_eq!(rig.sent(), [Command::Next, Command::Stop]);
}

#[gpui_kit::test]
fn another_key_pauses_with_a_button_focused(app: &TestAppContext) {
    let k = "[[binding]]\nkey = \"k\"\naction = \"toggle-pause\"\ncontext = \"global\"\n";
    let (rig, cx) = transport_harness(app, k);
    focus(cx, STOP);

    tap(cx, "k");

    assert_eq!(rig.sent(), [Command::Play]);
}

#[gpui_kit::test]
fn space_opens_a_focused_menu_button_and_picks_an_item_without_pausing(app: &TestAppContext) {
    let (rig, cx) = transport_harness(app, "");
    focus(cx, ORDER);

    tap(cx, "space");
    tap(cx, "down");
    tap(cx, "down");
    tap(cx, "space");

    assert_eq!(rig.sent(), [Command::SetOrder(PlaybackOrder::RepeatTrack)]);
}

#[gpui_kit::test]
fn a_menu_opened_by_a_click_leaves_space_pausing_once_closed(app: &TestAppContext) {
    let (rig, cx) = transport_harness(app, "");
    let at = cx.debug_bounds("order").expect("drawn").center();
    crate::testing::click(cx, at);
    redraw(cx);
    tap(cx, "escape");
    tap(cx, "space");
    assert_eq!(rig.sent(), [Command::Play]);
}
