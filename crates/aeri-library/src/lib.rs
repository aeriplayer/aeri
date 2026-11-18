//! The music library: a SQLite database on one writer thread, and the snapshot of its tracks
//! that readers hold (ADR 0008, ADR 0032).
//!
//! This crate depends on `aeri-core` only. `aeri-player` owns a [`Library`] on behalf of
//! every frontend.

mod error;
mod library;
mod schema;
mod snapshot;

pub use error::{DatabaseError, LibraryError};
pub use library::Library;
pub use snapshot::Snapshot;
