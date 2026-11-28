//! The music library: a SQLite database on one writer thread, and the snapshot of its tracks
//! that readers hold (ADR 0008, ADR 0032).
//!
//! This crate depends on `aeri-core` only. `aeri-player` owns a [`Library`] on behalf of
//! every frontend.

mod error;
mod intern;
mod library;
mod read;
mod scan;
mod schema;
mod snapshot;
mod store;
mod watch;

pub use error::{DatabaseError, LibraryError};
pub use library::Library;
#[cfg(fuzzing)]
pub use read::read_bytes;
pub use read::{ReadError, TagEntry, TrackRead, read_track};
pub use scan::ScanReport;
pub use snapshot::Snapshot;
