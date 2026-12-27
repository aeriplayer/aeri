//! The music library: a SQLite database on one writer thread, and the snapshot of its tracks
//! that readers hold. [`WritableTags`] is the form tags must take to be written to a file,
//! [`check()`] says what writing them would change, and [`write()`] writes them.
//! [`Library::check`] and [`Library::apply`] do the same for a whole change set, which can also
//! move files.
//!
//! This crate depends on `aeri-core` only. `aeri-player` owns a [`Library`] on behalf of
//! every frontend.

mod apply;
mod backup;
mod cover;
mod error;
mod intern;
mod library;
mod plays;
mod read;
mod reconnect;
mod running;
mod scan;
mod schema;
mod session;
mod snapshot;
mod store;
#[cfg(test)]
mod testing;
mod tracks;
mod watch;
mod write;

pub use apply::{Applied, ApplyError, ApplyReport, CheckReport, Checked, Failed};
pub use backup::{BackupCopy, Contents, CopyReason, Restored, copies, restore};
pub use cover::{Cover, CoverError, CoverFormat, MAX_COVER_BYTES, cover};
pub use error::{BackupError, DatabaseError, LibraryError, RestoreError};
pub use library::{Library, LibraryEvent};
#[cfg(fuzzing)]
pub use read::read_bytes;
pub use read::{ReadError, TagEntry, TrackRead, read_track};
pub use reconnect::doubtful::DoubtfulMatch;
pub use scan::ScanReport;
pub use session::{Edit, Resume, Session, State, StoredEntry, StoredItem, StoredPlaylist};
pub use snapshot::Snapshot;
pub use tracks::resolved;
#[cfg(any(fuzzing, test))]
pub use write::check_bytes;
pub use write::{
    Normalization, OtherTag, TagProblem, TagsError, WritableTags, WriteError, Written, check,
    other_names, write,
};
