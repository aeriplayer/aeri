use aeri_core::PlaybackState;
use aeri_player::{Cover, CoverFormat};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{CoverArt, image_of, same_track};
use crate::testing::{Rig, block_on, names, playing, redraw, rig, seed, tree};
use crate::widget::Widget as _;

/// A FLAC file whose only picture is a back cover, so the cover is looked for beside it.
const FLAC_WITHOUT_A_FRONT_COVER: &[u8] =
    include_bytes!("../../../../aeri-library/tests/fixtures/cover-back-only.flac");

/// A 1 by 1 PNG.
const PNG: [u8; 67] = [
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0x00, 0x00, 0x02,
    0x00, 0x00, 0x01, 0xE2, 0x21, 0xBC, 0x33, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

fn harness(
    app: &mut TestAppContext,
    playback: PlaybackState,
    cover: Option<Cover>,
) -> (Rig, Entity<CoverArt>, &mut VisualTestContext) {
    let mut rig = rig(app, seed().state, playback);
    if let Some(cover) = cover {
        rig.models.commands = rig.models.commands.clone().covering(cover);
    }
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| CoverArt::new((), &models, window, cx));
    cx.run_until_parked();
    redraw(cx);
    (rig, view, cx)
}

/// The cover the player finds beside a track, in a file called `file` holding `bytes`.
fn found(file: &str, bytes: &[u8]) -> Cover {
    let directory = tempfile::tempdir().expect("a directory");
    fs_err::write(directory.path().join(file), bytes).expect("the picture is written");
    let path = directory.path().join("track.flac");
    fs_err::write(&path, FLAC_WITHOUT_A_FRONT_COVER).expect("the track is written");
    let track = aeri_core::Track::new(aeri_core::Source::File(path));
    let seed = seed();
    block_on(seed.player.cover(&track))
        .expect("the player answers")
        .expect("there is a cover beside the track")
}

pub(crate) fn png() -> Cover {
    assert_eq!(found("cover.png", &PNG).format, CoverFormat::Png);
    found("cover.png", &PNG)
}

fn shown(cx: &VisualTestContext, view: &Entity<CoverArt>) -> bool {
    cx.read_entity(view, |view, _| view.shown.is_some())
}

fn play(rig: &Rig, cx: &mut VisualTestContext, state: PlaybackState) {
    rig.playback.update(cx, |playback, cx| {
        *playback = state;
        cx.notify();
    });
    cx.run_until_parked();
    redraw(cx);
}

#[gpui_kit::test]
fn nothing_is_drawn_when_nothing_is_loaded(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app, PlaybackState::Stopped, Some(png()));

    assert!(!shown(cx, &view));
}

#[gpui_kit::test]
fn the_cover_of_the_track_that_is_loaded_is_drawn(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app, playing(1, 60), Some(png()));

    assert!(shown(cx, &view));
}

#[gpui_kit::test]
fn a_track_with_no_cover_draws_nothing(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app, playing(1, 60), None);

    assert!(!shown(cx, &view));
}

#[gpui_kit::test]
fn a_jpeg_xl_cover_is_not_drawn_until_there_is_a_decoder(app: &mut TestAppContext) {
    let jxl = found("cover.jxl", &[0xFF, 0x0A, 0x00]);
    assert_eq!(jxl.format, CoverFormat::Jxl);
    let (_, view, cx) = harness(app, playing(1, 60), Some(jxl));

    assert!(!shown(cx, &view));
}

#[gpui_kit::test]
fn the_position_moving_does_not_read_the_cover_again(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(1, 60), Some(png()));
    let before = cx.read_entity(&view, |view, _| view.shown.clone());

    play(&rig, cx, playing(2, 60));

    let after = cx.read_entity(&view, |view, _| view.shown.clone());
    assert!(
        std::sync::Arc::ptr_eq(&before.expect("drawn"), &after.expect("still drawn")),
        "the same image, not one read again"
    );
}

#[gpui_kit::test]
fn stopping_takes_the_cover_away(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(1, 60), Some(png()));

    play(&rig, cx, PlaybackState::Stopped);

    assert!(!shown(cx, &view));
}

#[test]
fn a_jpeg_and_a_png_are_drawn() {
    assert!(image_of(&found("cover.jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16])).is_some());
    assert!(image_of(&png()).is_some());
}

#[test]
fn the_same_track_is_the_same_source_and_nothing_is_the_same_as_nothing() {
    let track = |name: &str| aeri_core::Track::new(aeri_core::Source::File(name.into()));
    let (a, b) = (track("a.flac"), track("b.flac"));

    assert!(same_track(None, None));
    assert!(same_track(Some(&a), Some(&a)));
    assert!(!same_track(Some(&a), Some(&b)));
    assert!(!same_track(Some(&a), None));
    assert!(!same_track(None, Some(&a)));
}

#[test]
fn the_cover_widget_has_no_settings() {
    let fallbacks = aeri_script::Fallbacks::default();
    let with_key: toml::Table = "color = 1".parse().expect("a table");

    assert!(CoverArt::settings(&toml::Table::new(), &fallbacks).is_ok());
    assert!(CoverArt::settings(&with_key, &fallbacks).is_err());
}

#[gpui_kit::test]
fn the_cover_drawn_is_an_image_with_a_name(app: &mut TestAppContext) {
    let (_, _, cx) = harness(app, playing(1, 60), Some(png()));

    assert_eq!(names(&tree(cx), "Image"), ["Cover"]);
}
