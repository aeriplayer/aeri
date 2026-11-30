use aeri_core::PlaybackState;
use aeri_script::{Fallbacks, Format};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::Status;
use crate::testing::{Rig, playing, redraw, rig, seed};
use crate::widget::Widget as _;

fn harness(
    app: &mut TestAppContext,
    playback: PlaybackState,
) -> (Rig, Entity<Status>, &mut VisualTestContext) {
    let rig = rig(app, seed().state, playback);
    let models = rig.models.clone();
    let format = Format::parse("{filename} | {length}", &Fallbacks::default()).expect("a format");
    let (view, cx) = app.add_window_view(|window, cx| Status::new(format, &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn drawn(cx: &VisualTestContext, view: &Entity<Status>) -> String {
    cx.read_entity(view, |view, _| view.drawn.clone())
}

#[gpui_kit::test]
fn the_bar_says_what_the_engine_is_doing_and_the_track(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);
    assert_eq!(drawn(cx, &view), "Stopped");

    rig.playback.update(cx, |playback, cx| {
        *playback = playing(5, 125);
        cx.notify();
    });
    redraw(cx);

    assert_eq!(drawn(cx, &view), "Playing  playing | 2:05");
}

#[gpui_kit::test]
fn the_position_moving_does_not_change_what_is_drawn(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(5, 125));
    let before = drawn(cx, &view);

    rig.playback.update(cx, |playback, cx| {
        *playback = playing(6, 125);
        cx.notify();
    });
    redraw(cx);

    assert_eq!(drawn(cx, &view), before);
}

#[gpui_kit::test]
fn an_error_is_shown_until_the_next_command_succeeds(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);

    rig.models.error.update(cx, |error, cx| {
        *error = Some("no such file".into());
        cx.notify();
    });
    redraw(cx);
    let shown = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(shown.as_deref(), Some("no such file"));

    rig.models.error.update(cx, |error, cx| {
        *error = None;
        cx.notify();
    });
    redraw(cx);
    assert!(cx.read_entity(&rig.models.error, |error, _| error.is_none()));
}

#[test]
fn a_format_that_does_not_parse_is_refused_and_a_missing_one_too() {
    let read = |source: &str| {
        let table: toml::Table = source.parse().expect("TOML");
        Status::settings(&table, &Fallbacks::default()).err()
    };

    assert!(read("format = '{codec'").is_some());
    assert!(read("").is_some());
    assert!(read("format = '{codec}'").is_none());
}
