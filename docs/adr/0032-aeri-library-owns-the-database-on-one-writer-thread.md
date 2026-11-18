# ADR 0032 — `aeri-library` owns the database on one writer thread and publishes snapshots

- **Status:** Accepted
- **Date:** 2026-11-18

## Context

[ADR 0008](0008-library-sqlite-and-in-memory-store.md) decided that the library persists to SQLite, writes through one connection on one thread, and answers queries from an immutable in-memory snapshot. [ADR 0031](0031-track-metadata-shape-names-and-schema.md) fixed the schema. This ADR records what building that needs: a new crate, a new thread, new channels, and a new dependency with a C build.

### Facts checked

- **`rusqlite` 0.43.0 is too young.** It was published on 2026-11-15, and `rusqlite` 0.42.0 on 2026-11-11, against a seven-day cooldown (`.config/crate-cooldown.toml`). `rusqlite` 0.41.0 (2026-10-24) and its `libsqlite3-sys` 0.39.1 (2026-10-25) clear it. The brief named 0.43.0 without checking its age.
- **`rusqlite` 0.41.0 with `bundled`** compiles SQLite 3.54.1 from `libsqlite3-sys`'s amalgamation, which is well past the 3.37 that `STRICT` tables need. Its default features are `cache` (prepared-statement caching, on `hashlink`) and `ffi-sqlite-wasm-rs`; aeri needs neither.
- **The 0.41.0 API, read from source:** `Connection::open_with_flags`, whose default flags include `SQLITE_OPEN_NO_MUTEX` (a connection may move between threads but not be shared); `Connection::transaction`; `execute_batch`; `pragma_update`, `pragma_query_value`, and `pragma_update_and_check`, which returns the value SQLite actually applied.
- **Not checked:** the licences and build scripts of the transitive build-time crates (`cc`, `pkg-config`, `vcpkg`, `shlex`, `find-msvc-tools`); `cargo deny` reports them when the dependency is added.

## Decision

### The crate

- **`aeri-library`** is a new crate. Among workspace crates it depends on `aeri-core` only. `deny.toml` gains `{ crate = "aeri-library", wrappers = ["aeri-player"] }`, so only `aeri-player` may depend on it, as `ARCHITECTURE.md` already says. The extension list the scanner needs is not read from `aeri-decode` (see below).
- **`rusqlite` 0.41.0**, `default-features = false`, features `["bundled"]`. `libsqlite3-sys` joins `allow-build-scripts` in `deny.toml`. The crate contains no `unsafe` and no floating-point arithmetic of its own, so it is not a Miri crate ([`TESTING.md`](../TESTING.md)); `rusqlite` and SQLite contain the `unsafe` and the C, which Miri cannot run.

### The writer thread and its channels

- **One connection, one named thread** (`aeri-library-writer`). The connection is opened, configured, migrated, and read on the **caller's thread**; only then is it moved to the writer thread. `Library::open` is blocking and says so. Opening on the writer thread would need a handshake to return its errors, for no gain, since a connection may be moved between threads before it is used.
- **Jobs** arrive on an unbounded `tokio::sync::mpsc` channel of a private `Job` enum, read with `blocking_recv`. Unbounded, because dropping a `Library` sends `Shutdown`, and a bounded send could block, or panic inside an async context. Job volume is small: edits and position writes. A scan sends its results to the writer on its own bounded channel, which Step 5 decides. The job channel carries a `Shutdown` job from the first step; later steps add the write jobs.
- **`Library` is a cheap clone.** Its shared state drops when the last handle does. Dropping it sends `Shutdown` and joins the thread, rather than relying on the channel closing, because the scanner and the watcher hold their own clones of the job sender and would otherwise keep the thread alive. A job sent after the thread has exited gets an error from `send`, never a panic.
- **Snapshots** are published on a `tokio::sync::watch` channel of `Arc<Snapshot>` ([ADR 0004](0004-engine-is-an-actor.md)'s state channel, reused). The writer is the only sender. A reader keeps whichever snapshot it holds alive until it lets go.

### The snapshot

The snapshot holds every track whose file is present. A track marked missing ([ADR 0031](0031-track-metadata-shape-names-and-schema.md)) is not in it, so a playlist entry that points at one fails to resolve and is skipped, which is the behaviour the brief wants. Loading reads the `track` and `tag` tables in two ordered queries and joins them in one pass, with no query per track.

### The schema's first migration

Migration 1 creates `track`, `tag` (with `source_key`), `root`, `playlist`, `playlist_entry`, and `queue`, as in the phase 5 brief and ADR 0031. It does not create `player_state`: the brief leaves its columns open, and Step 8's ADR defines them in migration 2. `PRAGMA user_version` is set to the number of migrations applied.

### The PRAGMAs

`journal_mode = WAL`, `synchronous = NORMAL`, `temp_store = MEMORY`, and `foreign_keys = ON`, applied on open. `journal_mode` is read back with `pragma_update_and_check`, because a filesystem without WAL support silently keeps the rollback journal. The library then logs that and carries on: durability is slightly weaker and nothing else changes.

### Errors

`LibraryError` is `#[non_exhaustive]` and has one variant per thing a caller would handle differently: the database was written by a newer aeri, the writer thread could not be started, and any other database failure. `rusqlite`'s error type does not appear in the public API ([`RUST_STYLE`](../RUST_STYLE.md) §8); the database variant wraps an opaque error that keeps the cause for display and `source()`.

### The extension list

The scanner and the CLI both need to know which files aeri plays, and `deny.toml` lets only `aeri-engine` depend on `aeri-decode`. The list moves into `aeri-core` as data: `Codec::ALL`, `Codec::extensions`, and `Codec::from_extension` (ASCII case-insensitive). `aeri-decode` keeps a test that it opens exactly the extensions `aeri-core` lists. `EXTENSIONS` and its re-exports through the engine and the player are removed, and the CLI asks `aeri-core`.

## Consequences

- **A new crate and thread** appear in the graph and the threading model; `ARCHITECTURE.md` and AGENTS.md § 2 are updated in the same change.
- **A C compiler is needed to build aeri.** `bundled` compiles SQLite from source, which adds build time on every clean build. Linking the system SQLite instead would depend on whatever version the machine has, and `STRICT` needs 3.37 or later.
- **`open` blocks** on disk I/O and on loading the snapshot. A caller on an async executor must run it where blocking is acceptable. The player's constructor is synchronous, so the case does not arise yet.
- **rusqlite is held back to 0.41.0.** Moving to a newer release later is a deliberate 0.x upgrade, not a patch bump.
- **Dropping the last handle waits for the writer** to finish the job it is running and every job queued before `Shutdown`. A stuck disk stalls drop; tests join under a timeout.
- **The snapshot omits missing tracks**, so a feature that wants to show them, such as a library health report, needs its own query.
- **Not verified:** that `journal_mode = WAL` is honoured on every filesystem aeri may run on (the test reads it back on a local temporary directory), and the licences and build scripts of the transitive build-time crates.
- Revisit if the job channel's bound shows up as a stall in Step 5, or if the 100,000-track measurement (Step 6) fails ADR 0008's budget.
