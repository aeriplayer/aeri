use std::sync::Arc;

use aeri_core::Volume;
use gpui_kit::{AppContext as _, TestAppContext};

use super::{Command, Commands, carry_out};
use crate::testing::{Library, block_on, seed};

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
