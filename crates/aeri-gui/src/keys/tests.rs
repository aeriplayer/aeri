use aeri_core::Volume;
use aeri_layout::{DEFAULT_KEYS, Keymap};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{CONTEXTS, bindings, handle, spelled};
use crate::actions;
use crate::commands::Command;
use crate::models::Request;
use crate::testing::{Rig, Rooted, bind_default_keys, browse_rig, redraw};
use crate::widget::Widget as _;
use crate::widgets::search::Search;
use crate::widgets::tabs::PlaylistTabs;
use crate::widgets::track_rows::CONTEXT as PLAYLIST_CONTEXT;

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
fn every_binding_of_the_default_keys_is_spelled_right_and_all_but_one_action_has_one() {
    let parsed = keymap(DEFAULT_KEYS);

    let app = TestAppContext::single();
    let made = app.update(|cx| bindings(&parsed, cx).map(|made| made.len()));

    assert_eq!(made, Ok(parsed.bindings.len()));
    let unbound: Vec<_> = actions::ids()
        .into_iter()
        .filter(|id| !parsed.bindings.iter().any(|binding| binding.action == *id))
        .collect();
    // Moving files is chosen from the menu; a user can give it a key.
    assert_eq!(unbound, ["move-or-rename"]);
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
        cx.read_entity(&rig.requests, |requests, _| requests.0),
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
    assert_eq!(super::predicate("playlist"), PLAYLIST_CONTEXT);
    assert_eq!(super::predicate("text"), "Input");
    assert_eq!(super::predicate("global"), "!Input && !Dialog");
}
