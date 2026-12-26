use std::num::NonZeroUsize;
use std::sync::Arc;

use aeri_core::{ReplayGainMode, Volume};
use aeri_player::{FakeSink, Player};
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
    let commands = Commands::to(library.player, error);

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
    let commands = Commands::to(library.player, error);
    let write = app.update(|cx| commands.apply(Arc::clone(&changes), cx));
    // One step hands the write to the player, and nothing runs it again, as when quitting.
    app.executor().tick();
    // More work in flight, which must not make the earlier one forgotten.
    let check = app.update(|cx| commands.check(changes, cx));

    commands.release();

    assert_eq!(stored_position(library.directory.path()), Some(PAUSED_AT));
    drop((write, check));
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
