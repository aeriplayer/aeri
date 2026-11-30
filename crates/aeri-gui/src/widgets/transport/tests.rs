use aeri_core::PlaybackState;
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
