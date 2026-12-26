//! Putting a copy of the database back. A function and not a method of [`Player`](crate::Player),
//! because it has to work when no player can open.

use std::path::Path;

use aeri_library::Restored;

use crate::error::PlayerError;
use crate::lock::DatabaseLock;

/// Puts `copy`, a name from [`copies`](crate::copies) or a path, in place of the database at
/// `database`, and keeps the database it replaces among the copies. The directory `database` is
/// in has to be there.
///
/// # Errors
///
/// [`PlayerError::InUse`] when another aeri has the database open, [`PlayerError::Lock`] when the
/// lock file cannot be used, and [`PlayerError::Restore`] when the copy cannot be used or put in
/// place.
pub fn restore(database: &Path, copy: &Path) -> Result<Restored, PlayerError> {
    let _lock = DatabaseLock::acquire(database)?;
    Ok(aeri_library::restore(database, copy)?)
}
