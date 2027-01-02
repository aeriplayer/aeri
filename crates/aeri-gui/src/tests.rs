//! The shell in a headless window, and the models that feed it.
//!
//! GPUI's test scheduler is deterministic and refuses to run beside another thread, so the real
//! player is only built here, never waited on: the feeding is tested against a plain channel.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use aeri_core::{PlaybackState, Source, Track};
use aeri_layout::{DEFAULT_LAYOUT, Keymap};
use aeri_player::{
    BringForward, ConfigFile, FakeSink, Player, PlayerConfig, RemoteCommand, send_command,
};
use aeri_script::Format;
use gpui_kit::{
    App, AppContext as _, Bounds, HeadlessAppContext, NoopTextSystem, Point, TestAppContext,
    VisualTestContext, WindowBounds, WindowOptions, px, size,
};
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::watch;
use url::Url;

use crate::failure::Failure;
use crate::load::load;
use crate::models::{Models, fed};
use crate::opened::Opened;
use crate::shell::{Extent, Shell};
use crate::startup::Ready;
use crate::testing::{PAUSED_AT, pause_part_way, rig, seed, stored_position};
use crate::widgets::REGISTRY;
use crate::widgets::text::current_track_text;
use crate::{FAILURE_EXTENT, come_forward, open_failure, open_shell, options, show_layout};

fn player(directory: &tempfile::TempDir) -> Player {
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    // Nothing is taken from it, so what plays stays where a test leaves it.
    sink.observer().hold();
    Player::with_fake_sink(sink, 7, &directory.path().join("library.db")).expect("the player opens")
}

/// A layout file holding the default, in `directory`.
fn layout_file(directory: &tempfile::TempDir) -> ConfigFile {
    ConfigFile::open(&directory.path().join("layout.toml"), DEFAULT_LAYOUT).expect("it is created")
}

#[gpui_kit::test]
fn the_main_and_the_failure_window_take_the_app_id(cx: &TestAppContext) {
    let main = Extent {
        width: 1400,
        height: 900,
    };
    for extent in [main, FAILURE_EXTENT] {
        let options = cx.update(|cx| options(extent, cx));

        assert_eq!(options.app_id.as_deref(), Some(crate::APP_ID));
    }
}

#[gpui_kit::test]
fn the_default_layout_builds_and_draws_in_a_window(cx: &mut TestAppContext) {
    // The player's threads wake the models while the window opens.
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let directory = tempfile::tempdir().expect("a directory");
    let player = player(&directory);
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads");
    let models = cx.update(|cx| Models::new(player, cx));
    let commands = models.commands.clone();
    let file = layout_file(&directory);
    let window = crate::testing::opened(
        cx,
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1400.0), px(900.0)),
            })),
            ..WindowOptions::default()
        },
        move |window, cx| cx.new(|cx| Shell::new(loaded, file, &models, window, cx)),
    );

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

#[gpui_kit::test]
fn a_window_opens_centered_at_the_size_asked(cx: &TestAppContext) {
    let options = cx.update(|cx| {
        options(
            Extent {
                width: 640,
                height: 240,
            },
            cx,
        )
    });

    let Some(WindowBounds::Windowed(bounds)) = options.window_bounds else {
        panic!("the window has bounds of its own");
    };
    assert_eq!(bounds.size, size(px(640.0), px(240.0)));
}

#[gpui_kit::test]
fn a_failure_is_shown_in_a_window_titled_after_it(cx: &TestAppContext) {
    cx.update(gpui_kit::init);

    cx.update(|cx| open_failure(Failure::new("headline", "detail"), cx));
    cx.run_until_parked();

    assert_eq!(title_of_the_window(cx).as_deref(), Some("aeri: headline"));
}

#[gpui_kit::test]
fn a_long_reason_why_aeri_cannot_start_is_read_to_its_end_by_key(cx: &TestAppContext) {
    cx.update(gpui_kit::init);
    let detail = "a file could not be read\n".repeat(300);

    cx.update(|cx| open_failure(Failure::new("headline", detail), cx));
    cx.run_until_parked();

    let window = cx.update(|cx| cx.windows())[0];
    let cx = VisualTestContext::from_window(window, cx).into_mut();
    crate::testing::redraw(cx);
    crate::testing::assert_read_to_its_end_by_key(cx, "failure", "failure-detail");
}

#[gpui_kit::test]
fn the_files_aeri_was_started_with_are_played(cx: &TestAppContext) {
    // The answer comes from the player's threads, which the test scheduler does not run.
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let directory = tempfile::tempdir().expect("a directory");
    let player = player(&directory);
    let state = player.subscribe();
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads");
    let keymap = Keymap::parse("", &crate::actions::ids(), &crate::keys::CONTEXTS)
        .expect("the keymap parses");
    // The test player's decoder knows the file by its name.
    let file = directory.path().join("sine.flac");
    fs_err::write(&file, b"").expect("written");
    let ready = Ready {
        player,
        loaded,
        layout: layout_file(&directory),
        keymap,
        keys_path: directory.path().join("keys.toml"),
    };

    cx.update(|cx| open_with(ready, vec![file], cx));

    let deadline = Instant::now() + Duration::from_secs(10);
    while state.borrow().current.is_none() {
        cx.run_until_parked();
        assert!(Instant::now() < deadline, "nothing started");
        std::thread::yield_now();
    }
}

/// Opens the shell as a start that was asked for `paths` does.
fn open_with(ready: Ready, paths: Vec<PathBuf>, cx: &mut App) {
    let (_, urls) = unbounded_channel();
    let asked = Opened {
        paths,
        ..Opened::default()
    };
    open_shell(ready, asked, urls, cx);
}

#[gpui_kit::test]
fn a_file_the_system_opens_while_aeri_runs_is_played_in_front(cx: &TestAppContext) {
    // The answers come from the player's threads, which the test scheduler does not run.
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let directory = tempfile::tempdir().expect("a directory");
    let player = player(&directory);
    let state = player.subscribe();
    let file = directory.path().join("sine.flac");
    fs_err::write(&file, b"").expect("written");
    let ready = Ready {
        loaded: load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads"),
        layout: layout_file(&directory),
        keymap: Keymap::parse("", &crate::actions::ids(), &crate::keys::CONTEXTS)
            .expect("the keymap parses"),
        keys_path: directory.path().join("keys.toml"),
        player,
    };
    let (open, urls) = unbounded_channel();
    cx.update(|cx| open_shell(ready, Opened::default(), urls, cx));
    cx.run_until_parked();
    let window = cx.update(|cx| cx.windows()[0]);
    VisualTestContext::from_window(window, cx).deactivate_window();

    let url = Url::from_file_path(&file).expect("an absolute path");
    open.send(vec![url.into()]).expect("aeri is listening");

    let deadline = Instant::now() + Duration::from_secs(10);
    while state.borrow().current.is_none() {
        cx.run_until_parked();
        assert!(Instant::now() < deadline, "nothing started");
        std::thread::yield_now();
    }
    assert_eq!(cx.update(|cx| cx.active_window()), Some(window));
}

#[gpui_kit::test]
fn asked_to_come_forward_the_window_is_activated_and_says_what_it_is_told(cx: &TestAppContext) {
    let window = crate::testing::opened(cx, WindowOptions::default(), |_, cx| {
        cx.new(|_| gpui_kit::Empty)
    });
    VisualTestContext::from_window(window, cx).deactivate_window();
    assert_eq!(cx.update(|cx| cx.active_window()), None);
    let error = cx.update(|cx| cx.new(|_| None));
    let (ask, asked) = unbounded_channel();
    cx.update(|cx| come_forward(asked, error.clone(), cx));

    ask.send(BringForward {
        problems: Vec::new(),
    })
    .expect("it waits");
    cx.run_until_parked();

    assert_eq!(cx.update(|cx| cx.active_window()), Some(window));
    assert_eq!(cx.read_entity(&error, |error, _| error.clone()), None);

    let problems = vec!["cannot read a".to_owned(), "cannot read b".to_owned()];
    ask.send(BringForward { problems }).expect("it waits");
    cx.run_until_parked();

    assert_eq!(
        cx.read_entity(&error, |error, _| error.clone()).as_deref(),
        Some("cannot read a; cannot read b")
    );
}

#[gpui_kit::test]
fn keys_that_cannot_be_bound_are_shown_in_a_window_and_the_player_is_let_go(cx: &TestAppContext) {
    cx.update(gpui_kit::init);
    let directory = tempfile::tempdir().expect("a directory");
    let player = player(&directory);
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads");
    let keymap = Keymap::parse(
        "[[binding]]\nkey = \"not-a-key-at-all\"\naction = \"next\"\ncontext = \"global\"\n",
        &crate::actions::ids(),
        &crate::keys::CONTEXTS,
    )
    .expect("the keymap parses");
    let ready = Ready {
        player,
        loaded,
        layout: layout_file(&directory),
        keymap,
        keys_path: directory.path().join("keys.toml"),
    };

    cx.update(|cx| open_with(ready, Vec::new(), cx));
    cx.run_until_parked();

    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
}

#[test]
fn a_window_that_cannot_open_is_shown_as_a_failure_and_the_player_is_let_go() {
    // The first window asked for, the main one, cannot open; the next one can.
    let refused = std::cell::Cell::new(false);
    let mut cx =
        HeadlessAppContext::with_platform(Arc::new(NoopTextSystem), Arc::new(()), move || {
            if refused.replace(true) {
                Ok(None)
            } else {
                Err(std::io::Error::other("no window for you").into())
            }
        });
    // The player's threads wake the models.
    cx.allow_parking();
    cx.update(gpui_kit::init);
    let directory = tempfile::tempdir().expect("a directory");
    let database = directory.path().join("library.db");
    let player = player(&directory);
    let ready = Ready {
        loaded: load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads"),
        layout: layout_file(&directory),
        keymap: Keymap::parse("", &crate::actions::ids(), &crate::keys::CONTEXTS)
            .expect("the keymap parses"),
        keys_path: directory.path().join("keys.toml"),
        player,
    };

    cx.update(|cx| open_with(ready, Vec::new(), cx));
    cx.run_until_parked();

    // The main window was refused, so the one that is open shows the failure.
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    assert!(!directory.path().join("library.db.sock").exists());
    Player::open(PlayerConfig::new(
        database,
        directory.path().join("settings.toml"),
    ))
    .expect("another player opens the database");
}

/// The window aeri-gui opens over `player`, which is paused part way into the track `sine`.
fn open_paused(player: Player, directory: &tempfile::TempDir, cx: &TestAppContext) {
    // The player's threads wake the models.
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    pause_part_way(&player);
    let ready = Ready {
        loaded: load(DEFAULT_LAYOUT, REGISTRY, &player.fallbacks()).expect("the layout loads"),
        layout: layout_file(directory),
        keymap: Keymap::parse("", &crate::actions::ids(), &crate::keys::CONTEXTS)
            .expect("the keymap parses"),
        keys_path: directory.path().join("keys.toml"),
        player,
    };
    cx.update(|cx| open_with(ready, Vec::new(), cx));
}

/// Waits for the player's threads to bring the window to the title `wanted`.
fn title_becomes(wanted: &str, cx: &TestAppContext) {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        let title = title_of_the_window(cx);
        if title.as_deref() == Some(wanted) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{title:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn a_command_sent_to_the_socket_changes_what_the_window_shows(cx: &TestAppContext) {
    let directory = tempfile::tempdir().expect("a directory");
    open_paused(player(&directory), &directory, cx);
    title_becomes("sine — aeri", cx);

    send_command(&directory.path().join("library.db"), RemoteCommand::Stop).expect("it is done");

    title_becomes("aeri", cx);
}

#[gpui_kit::test]
fn quitting_while_commands_arrive_removes_the_socket_and_stores_the_position(cx: &TestAppContext) {
    let directory = tempfile::tempdir().expect("a directory");
    open_paused(player(&directory), &directory, cx);
    let database = directory.path().join("library.db");
    let (answered, first_answer) = mpsc::channel();
    let sender = std::thread::Builder::new().name("test-sender".into());
    let sender = sender.spawn(move || {
        let started = Instant::now();
        // Pausing what is paused moves nothing. It asks until nothing listens.
        while send_command(&database, RemoteCommand::Pause).is_ok()
            && started.elapsed() < Duration::from_secs(10)
        {
            answered.send(()).expect("the test is there to be told");
        }
    });
    let sender = sender.expect("the thread starts");
    first_answer
        .recv_timeout(Duration::from_secs(10))
        .expect("a command is answered");

    cx.quit();

    sender.join().expect("the sender did not panic");
    assert!(!directory.path().join("library.db.sock").exists());
    assert_eq!(stored_position(directory.path()), Some(PAUSED_AT));
}

#[gpui_kit::test]
fn the_window_opens_when_the_socket_cannot_be_made(cx: &TestAppContext) {
    let directory = tempfile::tempdir().expect("a directory");
    let in_the_way = directory.path().join("library.db.sock");
    fs_err::create_dir(&in_the_way).expect("made");

    open_paused(player(&directory), &directory, cx);

    title_becomes("sine — aeri", cx);
    assert!(in_the_way.is_dir(), "what was there is left alone");
}

/// The title of the one window open.
fn title_of_the_window(cx: &TestAppContext) -> Option<String> {
    let windows = cx.update(|cx| cx.windows());
    let &[window] = windows.as_slice() else {
        panic!("one window is open, not {}", windows.len());
    };
    VisualTestContext::from_window(window, cx).window_title()
}

#[gpui_kit::test]
fn the_window_has_its_title_as_soon_as_it_opens(cx: &TestAppContext) {
    let models = rig(cx, seed().state, PlaybackState::Stopped).models;
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &models.fallbacks).expect("the layout loads");

    let directory = tempfile::tempdir().expect("a directory");
    let file = layout_file(&directory);
    cx.update(|cx| show_layout(loaded, file, &models, cx));
    cx.run_until_parked();

    assert_eq!(title_of_the_window(cx).as_deref(), Some("aeri"));
}

#[gpui_kit::test]
fn the_row_of_menus_is_drawn_above_the_layout(cx: &TestAppContext) {
    use gpui_kit::component::menu::AppMenuBar;
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

    cx.update(gpui_kit::init);
    cx.update(|cx| crate::menu::install(|_| {}, cx));
    let models = rig(cx, seed().state, PlaybackState::Stopped).models;
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &models.fallbacks).expect("the layout loads");
    let directory = tempfile::tempdir().expect("a directory");
    let file = layout_file(&directory);
    let window = crate::testing::opened(cx, WindowOptions::default(), move |window, cx| {
        let row = AppMenuBar::new(cx);
        cx.new(|cx| Shell::new(loaded, file, &models, window, cx).with_menu_row(Some(row)))
    });
    let mut visual = VisualTestContext::from_window(window, cx);

    let top = visual.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("aeri").bounds().origin.y
    });

    assert!(top < px(28.0), "{top:?}");
}

#[gpui_kit::test]
fn why_aeri_cannot_start_has_roles_and_names(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::failure::FailureView::new(Failure::new("headline", "detail"), window, cx)
    });
    crate::testing::redraw(cx);

    let tree = crate::testing::tree(cx);

    assert_eq!(crate::testing::names(&tree, "Alert"), ["headline"]);
    assert_eq!(
        crate::testing::names(&tree, "Label"),
        ["detail", "headline"]
    );
}

#[gpui_kit::test]
fn why_aeri_cannot_start_is_walked_by_tab(cx: &TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| open_failure(Failure::new("headline", "detail"), cx));
    cx.run_until_parked();
    let window = cx.update(|cx| cx.windows())[0];
    let cx = VisualTestContext::from_window(window, cx).into_mut();
    crate::testing::redraw(cx);

    let stops = crate::testing::walk(cx);

    assert_eq!(stops, [("Alert".to_owned(), "headline".to_owned())]);
}
