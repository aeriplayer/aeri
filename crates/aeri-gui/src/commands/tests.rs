use crate::opened::Opened;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aeri_core::{ReplayGainMode, Volume};
use aeri_player::{FakeSink, Player};
use aeri_script::Query;
use gpui_kit::{AppContext as _, TestAppContext};

use super::{Command, Commands, carry_out};
use crate::testing::{Library, PAUSED_AT, block_on, pause_part_way, seed, stored_position};

#[test]
fn a_command_is_carried_out_by_the_player() {
    let seeded = seed();
    let volume = Volume::from_db(-12.0);
    assert_ne!(seeded.player.subscribe().borrow().volume, volume);

    block_on(carry_out(&seeded.player, Command::SetVolume(volume))).expect("it is carried out");

    assert_eq!(seeded.player.subscribe().borrow().volume, volume);
}

#[gpui_kit::test]
fn a_change_set_is_checked_and_applied_by_the_player_until_it_is_released(app: &TestAppContext) {
    // The answer comes from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    let executor = app.foreground_executor().clone();
    let library = Library::new(&[("a.flac", "cover-embedded.flac")]);
    let changes = Arc::new(library.retitle(&["a.flac"]));
    let error = app.update(|cx| cx.new(|_| None));
    let made = app.update(|cx| cx.new(|_| None));
    let commands = Commands::to(library.player, error, made);

    let check = app.update(|cx| commands.check(Arc::clone(&changes), cx));
    let check = executor
        .block_test(check)
        .expect("a player")
        .expect("a report");
    let apply = app.update(|cx| commands.apply(Arc::clone(&changes), cx));
    let apply = executor
        .block_test(apply)
        .expect("a player")
        .expect("a report");

    assert!(check.passed());
    assert_eq!(apply.applied.len(), 1);

    commands.release();

    let check = app.update(|cx| commands.check(Arc::clone(&changes), cx));
    assert!(executor.block_test(check).is_none());
    let apply = app.update(|cx| commands.apply(changes, cx));
    assert!(executor.block_test(apply).is_none());
}

#[gpui_kit::test]
fn releasing_during_a_write_lets_go_of_the_player_at_once(app: &TestAppContext) {
    app.executor().allow_parking();
    let fixture = "cover-embedded.flac";
    let library = Library::new(&[("a.flac", fixture), ("b.flac", fixture)]);
    let changes = Arc::new(library.retitle(&["a.flac", "b.flac"]));
    pause_part_way(&library.player);
    let error = app.update(|cx| cx.new(|_| None));
    let made = app.update(|cx| cx.new(|_| None));
    let commands = Commands::to(library.player, error, made);
    let write = app.update(|cx| commands.apply(Arc::clone(&changes), cx));
    // One step hands the write to the player, and nothing runs it again, as when quitting.
    app.executor().tick();
    // More work in flight, which must not make the earlier one forgotten.
    let check = app.update(|cx| commands.check(changes, cx));

    commands.release();

    assert_eq!(stored_position(library.directory.path()), Some(PAUSED_AT));
    drop((write, check));
}

#[gpui_kit::test]
fn each_playlist_made_empty_or_from_a_query_is_reported(app: &mut TestAppContext) {
    // The answer comes from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    let executor = app.foreground_executor().clone();
    let seeded = seed();
    let query = Query::parse("title:a", &seeded.player.fallbacks()).expect("parses");
    let playlists = seeded.player.subscribe();
    let (error, made) = app.update(|cx| (cx.new(|_| None), cx.new(|_| None)));
    let commands = Commands::to(seeded.player, error, made.clone());
    let name = |id| {
        let state = playlists.borrow().clone();
        let made = state.playlists.iter().find(|list| Some(list.id()) == id);
        made.map(|list| list.name().to_owned())
    };

    app.update(|cx| {
        let name = "empty".to_owned();
        commands.send(Command::CreatePlaylist { name }, cx);
    });
    executor.block_test(app.condition(&made, |made, _| made.is_some()));
    let empty = app.read_entity(&made, |made, _| *made);
    app.update(|cx| {
        let name = "filled".to_owned();
        commands.send(Command::CreateAutoplaylist { name, query }, cx);
    });
    executor.block_test(app.condition(&made, move |made, _| *made != empty));
    let filled = app.read_entity(&made, |made, _| *made);

    assert_eq!(name(empty).as_deref(), Some("empty"));
    assert_eq!(name(filled).as_deref(), Some("filled"));
}

#[test]
fn the_chosen_replay_gain_mode_is_there_after_a_restart() {
    let seeded = seed();
    block_on(carry_out(
        &seeded.player,
        Command::SetReplayGain(ReplayGainMode::Track),
    ))
    .expect("it is carried out");

    drop(seeded.player);
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let database = seeded.directory.path().join("library.db");
    let player = Player::with_fake_sink(sink, 7, &database).expect("the player opens again");

    assert_eq!(
        player.subscribe().borrow().replay_gain,
        ReplayGainMode::Track
    );
}

#[test]
fn appending_adds_the_tracks_at_the_end_even_twice() {
    let library = Library::new(&[
        ("a.flac", "cover-embedded.flac"),
        ("b.flac", "cover-embedded.flac"),
    ]);
    library.hold(&["a.flac"]);
    let playlist = library.player.subscribe().borrow().playlists[0].id();
    let snapshot = library.player.library().borrow().clone();
    let tracks: Arc<[_]> = ["b.flac", "a.flac"]
        .iter()
        .filter_map(|name| {
            snapshot
                .tracks()
                .iter()
                .find(|track| track.source.file() == Some(&library.path(name)))
                .cloned()
        })
        .collect();

    block_on(carry_out(
        &library.player,
        Command::Append { playlist, tracks },
    ))
    .expect("it is carried out");

    let held: Vec<_> = library.player.subscribe().borrow().playlists[0]
        .entries()
        .iter()
        .filter_map(|entry| entry.track.source.file().map(std::path::Path::to_path_buf))
        .collect();
    assert_eq!(
        held,
        ["a.flac", "b.flac", "a.flac"].map(|name| library.path(name))
    );
}

/// A request to open `paths`.
fn of(paths: Vec<PathBuf>) -> Opened {
    Opened {
        paths,
        ..Opened::default()
    }
}

#[test]
fn opened_paths_are_played_and_what_is_left_out_is_named() {
    let library = Library::new(&[("sine.flac", "cover-embedded.flac")]);
    let paths = vec![library.path("sine.flac")];
    let heard = || {
        let state = library.player.subscribe().borrow().clone();
        let track = state.track(state.current.as_ref()?)?;
        track.source.file().map(std::path::Path::to_path_buf)
    };

    block_on(carry_out(&library.player, Command::Open(of(paths)))).expect("they are opened");

    assert_eq!(heard(), Some(library.path("sine.flac")));

    let paths = vec![library.path("gone.flac")];
    let error = block_on(carry_out(&library.player, Command::Open(of(paths))))
        .expect_err("there is no such file");

    assert!(error.to_string().contains("gone.flac"), "{error}");
}

#[test]
fn what_was_sent_to_be_opened_last_stays_whichever_is_read_first() {
    let library = Library::new(&[
        ("sine.flac", "cover-embedded.flac"),
        ("sine-48k.flac", "cover-embedded.flac"),
    ]);
    let open = |name| Command::Open(of(vec![library.path(name)]));
    let earlier = carry_out(&library.player, open("sine.flac"));
    let later = carry_out(&library.player, open("sine-48k.flac"));

    block_on(later).expect("they are opened");
    block_on(earlier).expect("they are opened");

    let state = library.player.subscribe().borrow().clone();
    let held: Vec<_> = state.playlists[0]
        .entries()
        .iter()
        .filter_map(|entry| entry.track.source.file().map(std::path::Path::to_path_buf))
        .collect();
    assert_eq!(held, [library.path("sine-48k.flac")]);
}

#[test]
fn what_is_no_file_is_named_beside_what_was_opened() {
    let library = Library::new(&[("sine.flac", "cover-embedded.flac")]);
    let no_file = "https://example.com/a.mp3 cannot be opened".to_owned();
    let asked = |paths| {
        Command::Open(Opened {
            paths,
            left_out: vec![no_file.clone()],
        })
    };

    let error = block_on(carry_out(
        &library.player,
        asked(vec![library.path("sine.flac")]),
    ))
    .expect_err("one was left out");

    assert_eq!(error.to_string(), no_file);
    assert!(library.player.subscribe().borrow().current.is_some());

    // With nothing else asked for, that there is nothing to play is not news.
    let error =
        block_on(carry_out(&library.player, asked(Vec::new()))).expect_err("it was left out");

    assert_eq!(error.to_string(), no_file);
}

#[gpui_kit::test]
fn a_command_that_fails_says_why(app: &TestAppContext) {
    // The answer comes from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    // The test player's decoder refuses this name as it would a file that is not audio.
    let library = Library::new(&[("not-audio.flac", "cover-embedded.flac")]);
    library.hold(&["not-audio.flac"]);
    let (playlist, entry) = {
        let state = library.player.subscribe();
        let held = &state.borrow().playlists[0];
        (held.id(), held.entries()[0].id)
    };
    let error = app.update(|cx| cx.new(|_| None));
    let made = app.update(|cx| cx.new(|_| None));
    let commands = Commands::to(library.player, error.clone(), made);

    app.update(|cx| commands.send(Command::PlayEntry { playlist, entry }, cx));
    let deadline = Instant::now() + Duration::from_secs(10);
    let shown = loop {
        app.run_until_parked();
        if let Some(shown) = app.read_entity(&error, |error, _| error.clone()) {
            break shown;
        }
        assert!(Instant::now() < deadline, "the command never ended");
        std::thread::yield_now();
    };
    commands.release();

    assert!(shown.contains("not-audio.flac"), "{shown}");
    assert!(
        shown.ends_with("unsupported audio: not a FLAC or MP3 stream"),
        "{shown}"
    );
}
