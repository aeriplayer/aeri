use aeri_core::{PlaybackState, Volume};
use gpui_kit::component::slider::SliderEvent;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};

use super::{FLOOR_DB, VolumeSlider, from_db, to_db, volume_text};
use crate::commands::Command;
use crate::testing::{Rig, Rooted, bind_default_keys, opened, redraw, rig, seed, slider_value};
use crate::widget::Widget as _;

fn harness(app: &mut TestAppContext) -> (Rig, Entity<VolumeSlider>, &mut VisualTestContext) {
    let seed = seed();
    let rig = rig(app, seed.state, PlaybackState::Stopped);
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| VolumeSlider::new((), &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn emit(cx: &mut VisualTestContext, view: &Entity<VolumeSlider>, event: SliderEvent) {
    let slider = cx.read_entity(view, |view, _| view.slider.clone());
    slider.update(cx, |_, cx| cx.emit(event));
    cx.run_until_parked();
}

#[test]
fn the_bottom_of_the_slider_is_silence_and_the_top_is_full_volume() {
    assert_eq!(from_db(FLOOR_DB), Volume::SILENT);
    assert_eq!(from_db(-80.0), Volume::SILENT);
    assert_eq!(from_db(0.0), Volume::UNITY);
    assert_eq!(from_db(6.0), Volume::UNITY, "never above full");
    assert!((from_db(-12.0).db() + 12.0).abs() < 1e-3);
    assert!((to_db(Volume::SILENT) - FLOOR_DB).abs() < 1e-6);
    assert!(to_db(Volume::UNITY).abs() < 1e-6);
}

#[gpui_kit::test]
fn a_drag_sets_the_volume_once_on_release(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    for db in [-4.0_f32, -8.0, -12.0] {
        emit(cx, &view, SliderEvent::Change(db.into()));
    }
    assert_eq!(rig.sent(), [], "a preview changes nothing");
    emit(cx, &view, SliderEvent::Release((-12.0).into()));

    assert_eq!(rig.sent(), [Command::SetVolume(Volume::from_db(-12.0))]);
}

#[gpui_kit::test]
fn the_bottom_of_the_slider_sets_silence(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    emit(cx, &view, SliderEvent::Release(FLOOR_DB.into()));

    assert_eq!(rig.sent(), [Command::SetVolume(Volume::SILENT)]);
}

#[gpui_kit::test]
fn the_slider_follows_the_players_volume(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    rig.session.update(cx, |state, cx| {
        state.volume = Volume::from_db(-20.0);
        cx.notify();
    });
    cx.run_until_parked();

    let shown = cx.read_entity(&view, |view, cx| view.slider.read(cx).value().end());
    assert!((shown + 20.0).abs() < 1e-3, "{shown}");
}

#[test]
fn the_readout_says_silent_or_the_decibels() {
    assert_eq!(volume_text(Volume::SILENT), "silent");
    assert_eq!(volume_text(Volume::UNITY), "0 dB");
    assert_eq!(volume_text(Volume::from_db(-12.0)), "-12 dB");
}

#[test]
fn the_volume_slider_has_no_settings() {
    let fallbacks = aeri_script::Fallbacks::default();
    let with_key: toml::Table = "color = 1".parse().expect("a table");

    assert!(VolumeSlider::settings(&toml::Table::new(), &fallbacks).is_ok());
    assert!(VolumeSlider::settings(&with_key, &fallbacks).is_err());
}

#[gpui_kit::test]
fn the_slider_and_the_readout_beside_it_have_names(app: &mut TestAppContext) {
    let (_, _, cx) = harness(app);

    let tree = crate::testing::tree(cx);

    assert_eq!(crate::testing::names(&tree, "Slider"), ["Volume"]);
    assert_eq!(crate::testing::names(&tree, "Label").len(), 1);
}

#[gpui_kit::test]
fn the_slider_says_the_decibels_and_keys_set_the_volume(app: &TestAppContext) {
    let mut state = seed().state;
    // Decibels that a volume does not give back exactly.
    state.volume = Volume::from_db(-12.0);
    let rig = rig(app, state, PlaybackState::Stopped);
    bind_default_keys(app);
    let models = rig.models.clone();
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| VolumeSlider::new((), &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    assert_eq!(slider_value(cx), (-12.0, -60.0, 0.0));

    cx.simulate_keystrokes("tab right");
    redraw(cx);

    assert_eq!(rig.sent(), [Command::SetVolume(Volume::from_db(-10.0))]);
}
