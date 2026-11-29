# ADR 0045 — An autoplaylist is a playlist with a stored query that the player refreshes

- **Status:** Accepted
- **Date:** 2026-11-29

## Context

Phase 6 adds queries ([ADR 0042](0042-formats-use-braces-and-queries-use-search-syntax.md)), and a query kept and re-run is an autoplaylist. Playlist entries are already stored as edits and the queue's rows refer to them ([ADR 0041](0041-the-players-state-is-stored-as-edits-and-restored-stopped.md)), so an autoplaylist whose entries were recomputed on every read would break the queue and the current entry. The player must learn that the library changed without waking for every scan batch ([ADR 0040](0040-the-player-owns-the-library-and-is-opened-from-a-config.md)). The engine solved the same wake-up problem with a caller-owned channel ([ADR 0023](0023-engine-events-and-dsp-chain.md)).

## Decision

- **The library reports `LibraryEvent::Changed`** on an `mpsc::UnboundedSender<E>` where `E: From<LibraryEvent>`, which `Library::open` now takes as its second argument. Only `open` is generic; the writer holds a boxed closure. The writer sends one event after each job that published a new snapshot: a scan, a watcher's rescan, or a `tracks` call that read files it had not seen. It sends nothing for a job that changed nothing, so a rescan that finds the same files costs the player no work. A send to a dropped receiver is ignored. `LibraryEvent` is `#[non_exhaustive]`.
- **A playlist may have a stored query.** Migration 3 adds `playlist.query TEXT`, NULL for an ordinary playlist. A new edit sets it, and a new edit rewrites the order of a playlist's entries in one transaction, because a refresh may reorder entries and one edit per move would not scale.
- **The player computes the entries, and a thread of its own runs the query.** A refresh sends the query and the library's snapshot to a search thread, which answers on the player's inbox; the player then diffs the result against the current entries by path. Each request carries a version, and the player applies only the newest answer for a playlist, so a slow answer for an old query is dropped. The search thread skips a request that a newer one for the same playlist has replaced. `create_autoplaylist` and `set_query` reply once their first answer is applied, so a caller that has its reply reads a filled playlist. An entry whose track still matches keeps its id, so the queue and the current entry survive. Entries that no longer match are removed and new ones appended, as ordinary edits, then the entries are put in the query's order. A refresh runs on create, on `set_query`, on `LibraryEvent::Changed`, and when the player starts.
- **Entries are read-only.** `append`, `remove` and `move_before` on an autoplaylist fail with `PlayerError::ReadOnly`. The queue may still hold its entries, and playing, queueing and seeking work as for any playlist.
- **A stored query is parsed again at every start** with the fallback table of the current settings ([ADR 0044](0044-settings-live-in-a-toml-file-the-player-reads-at-open.md)), so an edited table changes what an autoplaylist matches. A query that no longer parses keeps the playlist, its source text and its stored entries, unrefreshed, and logs a warning naming the playlist. It never stops the player from opening.
- **A playlist is an autoplaylist, or it is not.** `Playlist::query_source()` is `None` for an ordinary playlist, so a frontend can show and edit the text.
- **Entries follow the library's present files.** The snapshot holds only files that are there, so an autoplaylist loses the entries of a file that is gone, such as one on an unmounted drive, and regains them when the file is back.

## Alternatives

- **Entries computed on read, never stored.** Simplest, but the queue and the current entry name entries by id, and an id must outlive a refresh.
- **One event per scan batch.** The player would wake hundreds of times in a long scan, which ADR 0040 rules out.
- **Searching on the player thread.** Simpler, and the first version did it, but a player thread should never do work that grows with the library.
- **One event per scan, sent even when nothing changed.** Every watcher rescan, including one for a file that is not audio, would re-run every query.
- **A move edit per out-of-place entry.** Each is a transaction that shifts rows, so a reordered 10,000-entry playlist would be thousands of transactions.

## Consequences

- **Applying an answer runs on the player thread:** the diff by path and the edits, which cost far less than the search. The search itself does not, so a long query never delays a key press or the engine's next track.
- **An autoplaylist lags a long scan** until the scan's last batch commits and publishes.
- **`Library::open` and the player's inbox change.** No frontend calls `Library::open`; only the player does.
- **The refresh at start can change what was playing:** an entry whose file is missing is removed, and a resume point that named it is dropped.
- **A bare `tracks` call that reads new files sends an event,** and so refreshes the autoplaylists. That is correct, because the snapshot changed.
