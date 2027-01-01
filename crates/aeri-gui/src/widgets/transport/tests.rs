use aeri_core::{PlaybackState, ReplayGainMode};
use aeri_player::PlaybackOrder;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{Transport, play_command, play_label};
use crate::commands::Command;
use crate::testing::{Rig, click, playing, redraw, rig, seed};
use crate::widget::Widget as _;

fn harness(
    app: &mut TestAppContext,
    playback: PlaybackState,
) -> (Rig, Entity<Transport>, &mut VisualTestContext) {
    let seed = seed();
    let rig = rig(app, seed.state, playback);
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| Transport::new((), &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn press_button(cx: &mut VisualTestContext, id: &'static str) {
    let at = cx.debug_bounds(id).expect("the button is drawn").center();
    click(cx, at);
}

#[test]
fn the_play_button_starts_when_stopped_and_toggles_when_a_track_is_loaded() {
    assert_eq!(play_command(&PlaybackState::Stopped), Command::Play);
    assert_eq!(play_label(&PlaybackState::Stopped), "Play");
    assert_eq!(play_command(&playing(1, 60)), Command::TogglePause);
    assert_eq!(play_label(&playing(1, 60)), "Pause");
}

#[gpui_kit::test]
fn each_button_sends_its_command(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);

    for id in ["previous", "play", "stop", "next"] {
        press_button(cx, id);
    }

    assert_eq!(
        rig.sent(),
        [
            Command::Previous,
            Command::Play,
            Command::Stop,
            Command::Next
        ]
    );
}

#[gpui_kit::test]
fn the_play_button_follows_the_playback_state(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);

    rig.playback.update(cx, |state, cx| {
        *state = playing(5, 60);
        cx.notify();
    });
    redraw(cx);
    press_button(cx, "play");

    assert_eq!(rig.sent(), [Command::TogglePause]);
    assert_eq!(
        cx.read_entity(&view, |view, _| view.drawn.1),
        "Pause",
        "the label changed with the state"
    );
}

#[gpui_kit::test]
fn the_position_alone_does_not_change_what_is_drawn(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(5, 60));
    let before = cx.read_entity(&view, |view, _| view.drawn.clone());

    rig.playback.update(cx, |state, cx| {
        *state = playing(6, 60);
        cx.notify();
    });
    redraw(cx);

    assert_eq!(cx.read_entity(&view, |view, _| view.drawn.clone()), before);
}

#[test]
fn every_order_has_its_own_label() {
    let labels: std::collections::HashSet<_> = super::ORDERS
        .iter()
        .map(|order| super::order_label(*order))
        .collect();

    assert_eq!(labels.len(), 4);
    assert_eq!(super::ORDERS[0], PlaybackOrder::Default);
}

#[test]
fn the_orders_are_called_what_the_menu_says() {
    let labels = super::ORDERS.map(super::order_label);

    assert_eq!(
        labels,
        ["In order", "Repeat track", "Repeat playlist", "Shuffle"]
    );
}

#[test]
fn the_menu_ticks_the_current_order_and_choosing_one_sets_it() {
    let (orders, _) = super::menu_choices(PlaybackOrder::Shuffle, false);

    let ticked: Vec<_> = orders.iter().filter(|choice| choice.checked).collect();
    assert_eq!(ticked.len(), 1);
    assert_eq!(ticked[0].label, "Shuffle");
    for (choice, order) in orders.iter().zip(super::ORDERS) {
        assert_eq!(choice.command, Command::SetOrder(order));
    }
}

#[test]
fn the_stop_after_current_line_is_ticked_when_on_and_choosing_it_flips_it() {
    let (_, off) = super::menu_choices(PlaybackOrder::Default, false);
    let (_, on) = super::menu_choices(PlaybackOrder::Default, true);

    assert!(!off.checked);
    assert_eq!(off.command, Command::SetStopAfterCurrent(true));
    assert!(on.checked);
    assert_eq!(on.command, Command::SetStopAfterCurrent(false));
}

#[test]
fn the_transport_has_no_settings() {
    let fallbacks = aeri_script::Fallbacks::default();
    let with_key: toml::Table = "color = 1".parse().expect("a table");

    assert!(Transport::settings(&toml::Table::new(), &fallbacks).is_ok());
    assert!(Transport::settings(&with_key, &fallbacks).is_err());
}

#[test]
fn the_gain_menu_ticks_the_current_mode_and_choosing_one_sets_it() {
    let choices = super::gain_choices(ReplayGainMode::Track);

    assert_eq!(
        choices.map(|choice| (choice.label, choice.checked, choice.command)),
        [
            ("Off", false, Command::SetReplayGain(ReplayGainMode::Off)),
            ("Track", true, Command::SetReplayGain(ReplayGainMode::Track)),
            (
                "Album",
                false,
                Command::SetReplayGain(ReplayGainMode::Album)
            ),
        ]
    );
}

#[gpui_kit::test]
fn choosing_a_mode_in_the_gain_menu_sends_it(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);

    press_button(cx, "ReplayGain: Album");
    redraw(cx);
    cx.simulate_keystrokes("down enter");

    assert_eq!(rig.sent(), [Command::SetReplayGain(ReplayGainMode::Off)]);
}

#[gpui_kit::test]
fn a_mode_changed_elsewhere_is_shown(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);
    assert!(cx.debug_bounds("ReplayGain: Album").is_some());

    rig.session.update(cx, |state, cx| {
        state.replay_gain = ReplayGainMode::Off;
        cx.notify();
    });
    redraw(cx);

    assert!(cx.debug_bounds("ReplayGain: Off").is_some());
    assert!(cx.debug_bounds("ReplayGain: Album").is_none());
}

#[gpui_kit::test]
fn the_buttons_are_in_a_toolbar_with_a_name(app: &mut TestAppContext) {
    let rig = rig(app, seed().state, PlaybackState::Stopped);
    let (_, cx) = app.add_window_view(|window, cx| Transport::new((), &rig.models, window, cx));
    redraw(cx);

    let tree = crate::testing::tree(cx);

    assert_eq!(crate::testing::names(&tree, "Toolbar"), ["Transport"]);
    assert_eq!(
        crate::testing::names(&tree, "Button"),
        [
            "In order",
            "Next",
            "Play",
            "Previous",
            "ReplayGain: Album",
            "Stop"
        ]
    );
}
