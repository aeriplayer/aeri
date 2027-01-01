use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::Seek;
use gpui_kit::component::slider::SliderEvent;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{RANGE, Seekbar, at_share, readout, share_of};
use crate::commands::Command;
use crate::testing::{Rig, playing, redraw, rig, seed};
use crate::widget::Widget as _;

fn harness(
    app: &mut TestAppContext,
    playback: PlaybackState,
) -> (Rig, Entity<Seekbar>, &mut VisualTestContext) {
    let seed = seed();
    let rig = rig(app, seed.state, playback);
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| Seekbar::new((), &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn emit(cx: &mut VisualTestContext, view: &Entity<Seekbar>, event: SliderEvent) {
    let slider = cx.read_entity(view, |view, _| view.slider.clone());
    slider.update(cx, |_, cx| cx.emit(event));
    cx.run_until_parked();
}

fn value(cx: &VisualTestContext, view: &Entity<Seekbar>) -> f32 {
    cx.read_entity(view, |view, cx| view.slider.read(cx).value().end())
}

#[test]
fn a_share_of_a_track_and_back() {
    let length = Duration::from_secs(60);

    assert_eq!(at_share(length, 0.25), Duration::from_secs(15));
    assert_eq!(at_share(length, 2.0), length, "past the end is the end");
    assert_eq!(at_share(length, -1.0), Duration::ZERO);
    assert!((share_of(Duration::from_secs(15), Some(length)) - 0.25).abs() < 1e-6);
    assert!((share_of(Duration::from_secs(90), Some(length)) - 1.0).abs() < 1e-6);
    assert!(share_of(Duration::from_secs(5), None).abs() < 1e-6);
    assert!(share_of(Duration::from_secs(5), Some(Duration::ZERO)).abs() < 1e-6);
}

#[gpui_kit::test]
fn a_drag_is_one_seek_on_release(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(10, 60));

    for step in 1..=5_u8 {
        let at = f32::from(step) * 500.0;
        emit(cx, &view, SliderEvent::Change(at.into()));
    }
    assert_eq!(rig.sent(), [], "nothing is sent while it is held");
    emit(cx, &view, SliderEvent::Release(2_500.0.into()));

    assert_eq!(
        rig.sent(),
        [Command::Seek(Seek::To(Duration::from_secs(15)))]
    );
}

#[gpui_kit::test]
fn the_slider_follows_playback_until_it_is_held(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(30, 60));
    assert!((value(cx, &view) - RANGE / 2.0).abs() < 1.0);

    emit(cx, &view, SliderEvent::Change(1_000.0.into()));
    rig.playback.update(cx, |state, cx| {
        *state = playing(45, 60);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        (value(cx, &view) - RANGE / 2.0).abs() < 1.0,
        "a held slider is not moved from under the pointer"
    );

    emit(cx, &view, SliderEvent::Release(1_000.0.into()));
    rig.playback.update(cx, |state, cx| {
        *state = playing(45, 60);
        cx.notify();
    });
    cx.run_until_parked();
    assert!((value(cx, &view) - 7_500.0).abs() < 1.0);
}

#[gpui_kit::test]
fn nothing_is_sent_for_a_track_of_unknown_length_or_none(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);

    emit(cx, &view, SliderEvent::Release(5_000.0.into()));
    assert_eq!(rig.sent(), []);

    rig.playback.update(cx, |state, cx| {
        let mut unknown = playing(5, 60);
        if let PlaybackState::Active { track, .. } = &mut unknown {
            let mut bare = (**track).clone();
            bare.properties.duration = None;
            *track = std::sync::Arc::new(bare);
        }
        *state = unknown;
        cx.notify();
    });
    cx.run_until_parked();
    emit(cx, &view, SliderEvent::Release(5_000.0.into()));

    assert_eq!(rig.sent(), []);
}

#[gpui_kit::test]
fn stopping_returns_the_slider_to_the_start(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(30, 60));

    rig.playback.update(cx, |state, cx| {
        *state = PlaybackState::Stopped;
        cx.notify();
    });
    cx.run_until_parked();

    assert!(value(cx, &view).abs() < 1.0);
}

#[test]
fn the_readout_shows_the_pointer_while_held_and_playback_otherwise() {
    let length = Some(Duration::from_secs(60));
    let timing = Some((length, Duration::from_secs(10)));

    assert_eq!(readout(None, timing), "0:10 / 1:00");
    assert_eq!(readout(Some(0.5), timing), "0:30 / 1:00");
    assert_eq!(
        readout(Some(0.5), Some((None, Duration::from_secs(10)))),
        "0:10",
        "a track of unknown length has nothing to preview"
    );
    assert_eq!(readout(Some(0.5), None), "0:00");
    assert_eq!(readout(None, None), "0:00");
}

#[gpui_kit::test]
fn holding_the_slider_previews_the_share_it_is_at(app: &mut TestAppContext) {
    let (_rig, view, cx) = harness(app, playing(10, 60));

    emit(cx, &view, SliderEvent::Change(2_500.0.into()));

    let preview = cx.read_entity(&view, |view, _| view.preview);
    assert!((preview.expect("it is held") - 0.25).abs() < 1e-6);
}

#[test]
fn the_seekbar_has_no_settings() {
    let fallbacks = aeri_script::Fallbacks::default();
    let with_key: toml::Table = "color = 1".parse().expect("a table");

    assert!(Seekbar::settings(&toml::Table::new(), &fallbacks).is_ok());
    assert!(Seekbar::settings(&with_key, &fallbacks).is_err());
}

#[gpui_kit::test]
fn the_slider_and_the_readout_beside_it_have_names(app: &mut TestAppContext) {
    let (_, _, cx) = harness(app, playing(10, 60));

    let tree = crate::testing::tree(cx);

    assert_eq!(crate::testing::names(&tree, "Slider"), ["Position"]);
    assert_eq!(crate::testing::names(&tree, "Label").len(), 1);
}
