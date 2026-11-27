# ADR 0038 — The writer keeps a catalogue, and publishing copies one pointer per track

- **Status:** Accepted. It supersedes the single publish at the end of a scan in [ADR 0037](0037-the-scan-reads-on-its-own-threads-and-the-writer-applies-batches.md).
- **Date:** 2026-11-27

## Context

Step 6 of the Phase 5 brief makes the snapshot what the player will read, and measures it against the budgets of D11: under 300 MB resident and a start-up load under one second at 100,000 tracks ([ADR 0008](0008-library-sqlite-and-in-memory-store.md) says to revisit if either fails). Step 5 reloaded the whole snapshot from the database once, at the end of a scan, which is quadratic if done after every batch.

## Decision

- **The writer owns a `Store`**: the connection, one `Interner`, a `Catalogue`, the snapshot's sender, and a flag. The catalogue is a `BTreeMap` from row id to `Arc<Track>`: every present track, in the order the library first saw them.
- **A committed batch updates the catalogue and publishes.** A written or rewritten track is built from what the reader found, its strings passed through the interner; a file that has come back is loaded from its row; a vanished one is removed. Publishing collects one `Arc` per track into a new `Box<[Arc<Track>]>` and sends it: it queries nothing. A scan is therefore visible as it runs, batch by batch, which Step 5 had deferred.
- **If the catalogue may differ from the database** (an update after a commit failed), the store is marked stale and the next publish rebuilds the catalogue from the database. Tests check that what the writer builds batch by batch is equal, track for track, to what a library opened afresh on the same database loads.
- **One interner for the life of the library.** Field names and values from a scan and from the start-up load pass through it, so equal strings are one allocation (tested for both paths). It never evicts: a value that no track holds any more stays in the table until the library is dropped. That is a small, bounded leak per distinct string, accepted for now.
- **The start-up load** is two ordered queries, one over `track` and one over `tag`, merged in one pass; tag text is borrowed from SQLite and interned without a `String` per value.
- **`Snapshot::get(&Path)`** finds a track by its path (Step 8 resolves persisted entries through it). The snapshot orders its tracks by path the first time it is asked, into a boxed slice of indices, and answers by binary search. The brief sketched a `HashMap`; this costs eight bytes per track instead of a copy of every path, and a snapshot nobody looks a path up in never pays for it.

## Measurements (D11)

Run on the owner's Mac, an Apple M5 with 32 GB, on macOS 27.2.1, with `cargo run --release -p aeri-library --example measure`. The database is generated rows: 100,000 tracks of twelve tags each (`TITLE`, `ARTIST`, `ALBUMARTIST`, `ALBUM`, `DATE`, `GENRE`, `TRACKNUMBER`, `TOTALTRACKS`, `DISCNUMBER`, `TOTALDISCS` and two ReplayGain values), 2,000 artists, 8,000 albums, and a title and two ReplayGain values that differ from track to track (derived from the track's number, so every run is the same).

| Measure | Budget | Result |
| --- | --- | --- |
| Start-up load, 100,000 tracks | under 1 s | 462 ms (`cargo bench -p aeri-library`: median 399 ms, fastest 383 ms, over five samples) |
| Resident memory after the load | under 300 MB | 122 MB, up 116 MB from a 6 MB process |
| First scan, 100,000 files | recorded | 3.38 s, which includes about 390 publishes |
| Second scan, nothing changed | recorded | 287 ms, none of the files opened |
| Resident after those scans | not budgeted | 130 MB, then 157 MB |

Both budgets hold. How the numbers were taken, and what they do not show:

- **Resident memory is the whole process,** read from `ps`, so it includes SQLite's page cache and the writer's connection, not only the snapshot.
- **The scan reads 100,000 copies of one fixture.** Every file has the same tags and a distinct path, so the scan's write cost is measured and the interning of varied tags is not; the generated-rows load is the one with varied tags. Copying took 13.4 s, and the filesystem was warm.
- **The 27 MB growth over the second scan is not explained.** It is probably the table of known rows (100,000 paths) and the list of candidates, which are freed but not returned to the operating system; nothing here checked for a leak.
- **Linux numbers do not exist yet.**

## Consequences

- Publishing costs a pointer copy per track per batch, and memory for a transient second box while the old snapshot is still held by readers.
- The interner and the catalogue add to the process's memory beyond the snapshot; the table of numbers above includes them.
- The benchmark runs by hand with `cargo bench -p aeri-library` and is not in CI: loading 100,000 tracks under CodSpeed's simulation would take far too long, and the CI benchmarks job names `aeri-dsp`.
