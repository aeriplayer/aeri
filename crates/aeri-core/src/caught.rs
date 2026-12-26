//! Keeping a panic on one file to that file.

use std::panic::{self, AssertUnwindSafe};

/// Runs `work`, giving what it said if it panicked.
///
/// Each caller has to know that a panic in its work leaves nothing half-changed that is used
/// again, which is what `AssertUnwindSafe` states.
///
/// # Errors
///
/// What the panic said, when `work` panicked.
pub fn caught<T>(work: impl FnOnce() -> T) -> Result<T, Box<str>> {
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("it gave no reason")
            .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_that_returns_gives_its_answer() {
        assert_eq!(caught(|| 7), Ok(7));
    }

    #[test]
    fn a_panic_gives_what_it_said_however_it_was_said() {
        let fixed: Result<(), _> = caught(|| panic!("fixed words"));
        let formatted: Result<(), _> = caught(|| panic!("number {}", 7));
        let silent: Result<(), _> = caught(|| panic::panic_any(7));

        assert_eq!(fixed, Err("fixed words".into()));
        assert_eq!(formatted, Err("number 7".into()));
        assert_eq!(silent, Err("it gave no reason".into()));
    }
}
