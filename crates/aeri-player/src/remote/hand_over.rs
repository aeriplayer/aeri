//! What a second aeri does: open the database itself, or else hand over to the one that has it.

use std::io::ErrorKind;
use std::thread;
use std::time::{Duration, Instant};

use super::RemoteError;
use crate::error::PlayerError;
use crate::player::Player;

/// How long to go on while the database is in use and nobody answers for it.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long to wait before trying again.
const PAUSE: Duration = Duration::from_millis(50);

/// Which aeri gets to do it.
#[derive(Debug)]
pub enum Reached<T> {
    /// This one, with the player it opened.
    Here(Player),
    /// The running one, which answered this.
    There(T),
}

/// Why neither this aeri nor a running one could do it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HandOverError {
    /// The player could not be opened, for another reason than the database being in use.
    #[error(transparent)]
    Open(PlayerError),
    /// The running aeri could not be asked, or refused.
    #[error(transparent)]
    Remote(RemoteError),
    /// The database stayed in use and nobody answered for it, as during a scan.
    #[error("aeri is busy with another command; try again when it has finished")]
    Busy,
}

/// Opens the player with `open`, or hands over with `hand_over` while its database is in use.
///
/// While nobody answers, as when that aeri is starting or quitting, tries
/// both again for a few seconds. Blocks.
///
/// `hand_over` is called again only when what it asked was not done, or may safely be done
/// twice: give it [`remote_play`](crate::remote_play), not a command that steps.
///
/// # Errors
///
/// [`HandOverError`].
pub fn open_or_hand_over<T>(
    mut open: impl FnMut() -> Result<Player, PlayerError>,
    mut hand_over: impl FnMut() -> Result<T, RemoteError>,
) -> Result<Reached<T>, HandOverError> {
    let started = Instant::now();
    loop {
        match open() {
            Ok(player) => return Ok(Reached::Here(player)),
            Err(PlayerError::InUse { .. }) => {}
            Err(error) => return Err(HandOverError::Open(error)),
        }
        match hand_over() {
            Ok(answer) => return Ok(Reached::There(answer)),
            Err(error) if unanswered(&error) => {}
            Err(error) => return Err(HandOverError::Remote(error)),
        }
        if started.elapsed() >= PATIENCE {
            return Err(HandOverError::Busy);
        }
        thread::sleep(PAUSE);
    }
}

/// Whether nobody took what was asked: none is listening, or it closed before it answered.
fn unanswered(error: &RemoteError) -> bool {
    match error {
        RemoteError::NotRunning(_) => true,
        RemoteError::Socket { source, .. } => matches!(
            source.kind(),
            ErrorKind::UnexpectedEof
                | ErrorKind::BrokenPipe
                | ErrorKind::ConnectionReset
                // A write on macOS while the other end is still closing.
                | ErrorKind::NotConnected
        ),
        _ => false,
    }
}
