//! The shell in a headless window, and the models that feed it.
//!
//! GPUI's test scheduler is deterministic and refuses to run beside another thread, so the real
//! player is only built here, never waited on: the feeding is tested against a plain channel.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::{Source, Track};
use aeri_layout::DEFAULT_LAYOUT;
use aeri_player::{FakeSink, Player};
use aeri_script::Format;
use gpui_kit::{
    AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, open_window, px,
    size,
};
use tokio::sync::watch;

use crate::load::load;
use crate::models::{Models, fed};
use crate::shell::{Extent, Shell};
use crate::widgets::REGISTRY;
use crate::widgets::text::current_track_text;

fn player(directory: &tempfile::TempDir) -> Player {
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    Player::with_fake_sink(sink, 7, &directory.path().join("library.db")).expect("the player opens")
}

#[gpui_kit::test]
fn the_default_layout_builds_and_draws_in_a_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let directory = tempfile::tempdir().expect("a directory");
    let player = player(&directory);
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads");
    let (window, commands) = cx.update(|cx| {
        let models = Models::new(player, cx);
        let (window, _) = open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1400.0), px(900.0)),
                })),
                ..WindowOptions::default()
            },
            cx,
            |window, cx| {
                let root = loaded.root.build(&models, window, cx);
                cx.new(|cx| {
                    Shell::new(
                        root,
                        Extent {
                            width: 1400,
                            height: 900,
                        },
                        window,
                        cx,
                    )
                })
            },
        )
        .expect("the window opens");
        (window, models.commands)
    });

    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .expect("the window draws");
    commands.release();
}

#[gpui_kit::test]
fn a_model_holds_the_value_of_its_channel_and_follows_it(cx: &TestAppContext) {
    let (sender, receiver) = watch::channel(1_u32);
    let model = cx.update(|cx| fed(receiver, cx));
    assert_eq!(cx.read_entity(&model, |value, _| *value), 1);

    sender.send_replace(2);
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&model, |value, _| *value), 2);

    sender.send_replace(3);
    sender.send_replace(4);
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&model, |value, _| *value),
        4,
        "a burst of changes ends on the last"
    );
}

#[gpui_kit::test]
fn a_model_stops_following_when_it_is_dropped(cx: &TestAppContext) {
    let (sender, receiver) = watch::channel(1_u32);
    let model = cx.update(|cx| fed(receiver, cx));
    drop(model);

    sender.send_replace(2);
    cx.run_until_parked();

    assert!(
        sender.is_closed(),
        "the task holding the receiver has ended"
    );
}

#[tokio::test]
async fn the_text_widget_shows_its_format_for_the_current_track() {
    let directory = tempfile::tempdir().expect("a directory");
    let player = player(&directory);
    let format = Format::parse("{filename}", &player.fallbacks()).expect("it parses");
    let state = |player: &Player| player.subscribe().borrow().clone();
    let list = player
        .create_playlist("list".to_owned())
        .await
        .expect("the playlist is made");
    let track = Arc::new(Track::new(Source::File(PathBuf::from("sine.flac"))));
    let entries = player
        .append_tracks(list, vec![track])
        .await
        .expect("the track is added");
    assert_eq!(
        current_track_text(&format, &state(&player)),
        "",
        "nothing is current yet"
    );

    player.play_entry(list, entries[0]).await.expect("it plays");

    assert_eq!(current_track_text(&format, &state(&player)), "sine");
}
