# ADR 0040 — The player owns the library and is opened from a config

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

[ADR 0006](0006-frontends-use-the-player-handle.md) makes `Player` the one handle frontends use, and the dependency rules let only `aeri-player` depend on `aeri-library`. A player that remembers its playlists needs a database, and `Player::with_default_output()` has no way to name one. Playlist entries are tracks the library has read, and `append` takes tracks the caller has already built.

## Decision

- **`Player::open(PlayerConfig)` replaces `with_default_output`.** `PlayerConfig` is `#[non_exhaustive]` and names the database path. `open` opens the library first, then the engine and the player thread. `with_fake_sink` gains a database path. Both are changes to existing methods of the `Player` handle, and the owner agreed to them.
- **The player holds a `Library` handle** and passes its snapshot through, as `playback()` passes the engine's state: `library()` returns the snapshot receiver and `scan(root)` scans through the writer. The player thread never wakes for a scan batch.
- **`append` takes paths.** The handle resolves them through the library in the caller's task, so file reads never run on the player thread, and sends the resulting tracks to the player thread as it sends them now. A path that cannot be read still becomes an entry: the library keeps a row for it, with no tags, and playback skips it as it skips any file that fails to open.
- **Shutdown order:** dropping the last handle stops the player thread, which queues its final writes, and only then drops the library, whose drop waits for the writer to finish what is queued.

## Consequences

- Every frontend and test constructs a player with a database path; tests use a temporary one.
- `PlayerError` gains a variant for library failures.
- A path that cannot be read costs a database row. The row is hidden from the snapshot when the file is not there.
