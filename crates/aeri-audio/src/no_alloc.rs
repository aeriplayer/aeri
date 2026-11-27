//! The allocation guard the callback tests run under (ADR 0035): `nice-assert-no-alloc`, counting
//! the heap use of guarded code on this thread instead of aborting the test process.

use nice_assert_no_alloc::{AllocDisabler, reset_violation_count, violation_count};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

/// Runs `f`, and panics if it allocated, reallocated, or freed on this thread.
///
/// # Panics
///
/// If `f` touched the heap.
pub(crate) fn assert_no_alloc<T>(f: impl FnOnce() -> T) -> T {
    reset_violation_count();
    let result = nice_assert_no_alloc::assert_no_alloc(f);
    assert_eq!(violation_count(), 0, "guarded code touched the heap");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "guarded code touched the heap")]
    fn an_allocation_inside_the_guard_fails_it() {
        assert_no_alloc(|| Vec::<u8>::with_capacity(8));
    }

    #[test]
    #[should_panic(expected = "guarded code touched the heap")]
    fn freeing_inside_the_guard_fails_it() {
        let held = vec![1_u8];
        assert_no_alloc(move || drop(held));
    }

    #[test]
    fn heap_free_work_passes_the_guard() {
        assert_eq!(assert_no_alloc(|| [1_u8, 2, 3].iter().sum::<u8>()), 6);
    }
}
