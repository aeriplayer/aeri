# ADR 0041 — The player's state is stored as edits and restored stopped

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

Playlists, the queue, the order, the volume, the ReplayGain mode and the current position should survive a restart ([ADR 0008](0008-library-sqlite-and-in-memory-store.md) puts them in the library's database). The player assigns every playlist and entry id, and a playlist can hold 100,000 entries, so rewriting a playlist on every edit is too slow. `Engine::play` starts a track at zero, so a restored position needs the engine's help, and shuffle is a random permutation held in memory.

## Decision

- **The player sends the library's writer one edit per change, and never waits for it.** The library defines the edits in plain data: create a playlist, append entries (id and path), remove entries, move an entry before another, and set the active playlist. A playlist's entries are ordered by a position column, shifted in one statement when an entry moves. The queue is short, so it is replaced whole, and so is the one row of player state: active playlist, current entry and offset, playback order, volume and ReplayGain mode. A failed write is logged; playback is not interrupted.
- **Ids are the rows' ids.** The player's counters resume above the highest stored id on open. An id removed before a restart may be allocated again after it, which no frontend can notice.
- **The position is written on pause, stop, track change, seek and shutdown,** not on every tick. A crash loses at most the position within the current track.
- **Restore leaves the player stopped, with a resume point.** The playlists, queue, order, volume and gain are restored; the current entry and its offset are remembered, and `play()` starts that entry there. Entries whose files are missing stay in their playlists and are skipped when reached.
- **`Engine::play_from(track, at)` starts a track at an offset,** so a restore has no blip and no faked pause. The engine opens the decoder, seeks, and starts the output at the position it landed on. If the track cannot seek there it starts at zero: an offset is a convenience, and failing would leave a restored session unplayable.
- **Shuffle is not stored.** A restored session resumes the same entry at the same position and draws a fresh pass around it; what plays next may differ from what would have.
- **`PlaybackOrder` moves to `aeri-core`** and is re-exported by `aeri-player`, so the library can store it without depending on the player. `ReplayGainMode` and `PlaybackOrder` each gain a stable name for the database.

## Consequences

- The library crate gains a public storage API in terms of plain ids and paths, and the player crate maps its own types onto it.
- A migration adds `player_state`.
- `Engine` gains a public method.
- A restored shuffled session does not continue exactly where the old one would have.
