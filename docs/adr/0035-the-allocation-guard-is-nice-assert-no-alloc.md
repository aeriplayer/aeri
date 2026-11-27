# ADR 0035 — The allocation guard is `nice-assert-no-alloc`

- **Status:** Accepted. It supersedes the in-house guard of [ADR 0018](0018-real-time-verification.md) and [ADR 0021](0021-shared-allocation-guard-crate.md).
- **Date:** 2026-11-27

## Context

`TESTING.md` requires the real-time callback body to be tested under an allocation guard. ADR 0018 wrote one (a counting `#[global_allocator]`) because the `assert_no_alloc` crate was unmaintained (last release August 2021) and its licence, BSD-1-Clause, was outside the allowlist. ADR 0021 moved it into a shared test-only crate, `aeri-alloc-guard`, whose `unsafe impl GlobalAlloc` was the only `unsafe` outside `aeri-audio`. Both reasons have gone: `nice-assert-no-alloc` 1.0.0, a fork, was published on 2026-05-17, and BSD-1-Clause is on the allowlist ([ADR 0036](0036-the-licence-allowlist-holds-the-permissive-licences.md)).

## Decision

Tests use `nice-assert-no-alloc` 1.0.0 as a dev-dependency (default features off; `warn_debug` and `warn_release` on, so a violation is counted instead of aborting the process). The `aeri-alloc-guard` crate is deleted.

- Each test binary that uses it declares the crate's `AllocDisabler` as its global allocator and wraps `assert_no_alloc` in a four-line function that resets the counter, runs the closure and asserts `violation_count()` is zero. Tests of the wrapper show that an allocation and a free inside the guard both fail.
- The crate checks per thread, nests, restores its counter on panic, and has `permit_alloc` for code that may allocate. It checks `alloc` and `dealloc`; `realloc` and `alloc_zeroed` go through them by default.
- No test code needs `unsafe`, so `unsafe` lives only in `aeri-audio` again.

## Consequences

- **Risk:** one release, by one maintainer, forking an upstream that has not changed since 2021. It is a test dependency, so the blast radius is a test suite.
- A violation prints a line to stderr as well as counting.
- A wrapper function is repeated in the two crates whose tests use the guard (`aeri-audio`, `aeri-dsp`).
