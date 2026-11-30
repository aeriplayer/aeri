use aeri_core::Volume;

use super::{Command, carry_out};
use crate::testing::{block_on, seed};

#[test]
fn a_command_is_carried_out_by_the_player() {
    let seeded = seed();
    let volume = Volume::from_db(-12.0);
    assert_ne!(seeded.player.subscribe().borrow().volume, volume);

    block_on(carry_out(&seeded.player, Command::SetVolume(volume))).expect("it is carried out");

    assert_eq!(seeded.player.subscribe().borrow().volume, volume);
}
