//! Keeping a panic on one file to that file.

use std::panic::{self, AssertUnwindSafe};

/// Runs `work`, giving what it said if it panicked.
///
/// Each caller has to know that a panic in its work leaves nothing half-changed that is used
/// again, which is what `AssertUnwindSafe` states.
pub(crate) fn caught<T>(work: impl FnOnce() -> T) -> Result<T, Box<str>> {
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("it gave no reason")
            .into()
    })
}
