# ADR 0038 — The writer keeps a catalogue, and publishing copies one pointer per track

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

The snapshot is what the player reads, and [ADR 0008](0008-library-sqlite-and-in-memory-store.md) sets its budgets: under 300 MB resident and a start-up load under one second at 100,000 tracks. A scan changes the library batch by batch, and reloading the whole snapshot from the database after every batch would be quadratic in the library's size.

## Decision

- **The writer owns a `Store`**: the connection, one `Interner`, a `Catalogue`, the snapshot's sender, and a flag. The catalogue is a `BTreeMap` from row id to `Arc<Track>`: every present track, in the order the library first saw them.
- **A committed batch updates the catalogue and publishes.** A written or rewritten track is built from what the reader found, its strings passed through the interner; a file that has come back is loaded from its row; a vanished one is removed. Publishing collects one `Arc` per track into a new `Box<[Arc<Track>]>` and sends it: it queries nothing. A scan is visible as it runs, batch by batch.
- **If the catalogue may differ from the database** (an update after a commit failed), the store is marked stale and the next publish rebuilds the catalogue from the database. Tests check that what the writer builds batch by batch is equal, track for track, to what a library opened afresh on the same database loads.
- **One interner for the life of the library.** Field names and values from a scan and from the start-up load pass through it, so equal strings are one allocation. It never evicts: a value that no track holds any more stays in the table until the library is dropped.
- **The start-up load** is two ordered queries, one over `track` and one over `tag`, merged in one pass; tag text is borrowed from SQLite and interned without a `String` per value.
- **`Snapshot::get(&Path)`** finds a track by its path. The snapshot orders its tracks by path the first time it is asked, into a boxed slice of indices, and answers by binary search: eight bytes per track instead of a copy of every path, and a snapshot nobody looks a path up in never pays for it.

## Consequences

- Publishing costs a pointer copy per track per batch, and memory for a transient second box while the old snapshot is still held by readers.
- The interner and the catalogue add to the process's memory beyond the snapshot, and the interner grows with every distinct string it has seen.
- **The budgets hold** at 100,000 tracks of twelve tags each: the load takes 462 ms and 116 MB. The measurements, how they were taken and what they do not show are in [`TESTING.md`](../TESTING.md#library-at-100000-tracks).
