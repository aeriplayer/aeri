use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::Seek;
use gpui_kit::component::slider::SliderEvent;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};

use super::{Seekbar, readout};
use crate::commands::Command;
use crate::testing::{
    Rig, Rooted, bind_default_keys, opened, playing, redraw, rig, seed, slider_value,
};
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

#[gpui_kit::test]
fn a_drag_is_one_seek_on_release(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(10, 60));

    for step in 1..=5_u8 {
        let at = f32::from(step) * 3.0;
        emit(cx, &view, SliderEvent::Change(at.into()));
    }
    assert_eq!(rig.sent(), [], "nothing is sent while it is held");
    emit(cx, &view, SliderEvent::Release(15.0.into()));

    assert_eq!(
        rig.sent(),
        [Command::Seek(Seek::To(Duration::from_secs(15)))]
    );
}

#[gpui_kit::test]
fn the_slider_follows_playback_until_it_is_held(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(30, 60));
    assert!((value(cx, &view) - 30.0).abs() < 1e-6);

    emit(cx, &view, SliderEvent::Change(6.0.into()));
    rig.playback.update(cx, |state, cx| {
        *state = playing(45, 60);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        (value(cx, &view) - 30.0).abs() < 1e-6,
        "a held slider is not moved from under the pointer"
    );

    emit(cx, &view, SliderEvent::Release(6.0.into()));
    rig.playback.update(cx, |state, cx| {
        *state = playing(45, 60);
        cx.notify();
    });
    cx.run_until_parked();
    assert!((value(cx, &view) - 45.0).abs() < 1e-6);
}

#[gpui_kit::test]
fn nothing_is_sent_for_a_track_of_unknown_length_or_none(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);

    emit(cx, &view, SliderEvent::Release(30.0.into()));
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
    emit(cx, &view, SliderEvent::Release(30.0.into()));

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

    assert!(value(cx, &view).abs() < 1e-6);
}

#[test]
fn the_readout_shows_the_pointer_while_held_and_playback_otherwise() {
    let length = Some(Duration::from_secs(60));
    let timing = Some((length, Duration::from_secs(10)));

    assert_eq!(readout(None, timing), "0:10 / 1:00");
    let held = Some(Duration::from_secs(30));
    assert_eq!(readout(held, timing), "0:30 / 1:00");
    assert_eq!(
        readout(held, Some((None, Duration::from_secs(10)))),
        "0:10",
        "a track of unknown length has nothing to preview"
    );
    assert_eq!(readout(held, None), "0:00");
    assert_eq!(readout(None, None), "0:00");
}

#[gpui_kit::test]
fn holding_the_slider_previews_the_time_it_is_at(app: &mut TestAppContext) {
    let (_rig, view, cx) = harness(app, playing(10, 60));

    emit(cx, &view, SliderEvent::Change(15.0.into()));

    let preview = cx.read_entity(&view, |view, _| view.preview);
    assert_eq!(preview, Some(Duration::from_secs(15)));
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

#[gpui_kit::test]
fn the_slider_says_the_time_in_seconds_and_keys_seek(app: &TestAppContext) {
    let rig = rig(app, seed().state, playing(10, 60));
    bind_default_keys(app);
    let models = rig.models.clone();
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| Seekbar::new((), &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    assert_eq!(slider_value(cx), (10.0, 0.0, 60.0));

    cx.simulate_keystrokes("tab right");
    redraw(cx);

    assert_eq!(
        rig.sent(),
        [Command::Seek(Seek::To(Duration::from_secs(11)))]
    );
}

#[gpui_kit::test]
fn a_key_moves_a_two_hundredth_of_a_long_track_in_whole_seconds(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);
    rig.playback.update(cx, |state, cx| {
        *state = playing(10, 3_600);
        cx.notify();
    });
    cx.run_until_parked();

    let step = cx.read_entity(&view, |view, cx| view.slider.read(cx).step_value());

    assert!((step - 18.0).abs() < 1e-6, "{step}");
}

#[gpui_kit::test]
fn a_track_of_no_length_leaves_the_slider_at_the_start_of_a_range(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app, playing(0, 0));

    let (end, at) = cx.read_entity(&view, |view, cx| {
        let slider = view.slider.read(cx);
        (slider.max_value(), slider.value().end())
    });

    assert!((end - 1.0).abs() < 1e-6, "{end}");
    assert!(at.abs() < 1e-6, "{at}");
}
