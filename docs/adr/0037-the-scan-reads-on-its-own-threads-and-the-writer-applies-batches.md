# ADR 0037 — The scan reads on its own threads, and the writer applies what it finds in batches

- **Status:** Accepted; the single publish at the end of a scan is superseded by [ADR 0038](0038-the-writer-keeps-a-catalogue-and-publishes-a-pointer-per-track.md)
- **Date:** 2026-11-27

## Context

Step 5 of the Phase 5 brief adds `Library::scan`: walk a directory, work out which files are new, changed or gone, read the tags of the ones that need it, and store the result. [ADR 0032](0032-aeri-library-owns-the-database-on-one-writer-thread.md) gives the database one writer thread. [ADR 0035](0035-use-the-ecosystems-tool-where-one-exists.md) settles the tools: `jwalk` for the walk and `rayon` for the reads, with the build scripts they bring pinned under [ADR 0034](0034-build-scripts-are-trusted-by-the-bytes-we-read.md).

## Decision

### The call

```rust
impl Library {
    pub async fn scan(&self, root: PathBuf) -> Result<ScanReport, LibraryError>;
}
```

`ScanReport` is `Copy`, `Default` and `#[non_exhaustive]`, with five counts:

- **`added`**: files with no row yet, and files whose row was marked missing and whose file is back.
- **`changed`**: files whose size or modification time differs from the stored ones, and that were read again.
- **`unchanged`**: files whose size and modification time both equal the stored ones and that are present. They are never opened.
- **`missing`**: rows newly marked missing by this scan.
- **`unreadable`**: files the reader could not read. A file with a row keeps it, unchanged, and is not marked missing; a file with none gets none. The next scan tries it again, because its size and time still differ from what is stored (or it has no row).

The root is canonicalised and stored in `root`; two spellings of one directory are one root. A root that cannot be resolved is `LibraryError::Root { path, source }`; a writer that has already stopped is `LibraryError::Stopped`. Both are new variants of a `#[non_exhaustive]` enum.

### The threads

`scan` sends a `Job::Scan { root, reply }` to the writer and awaits the `tokio::sync::oneshot` reply. The writer:

1. records the root if it is not stored, and reads the rows under it (id, path, size, time, missing) with a range over the path bytes, `path >= root + '/' AND path < root + '0'`, since paths are stored as raw bytes;
2. starts a thread named `aeri-library-scan` with those rows and a `std::sync::mpsc::sync_channel` of capacity two;
3. applies each batch the scanner sends in one transaction, so a fast scanner waits for a slow disk instead of filling memory;
4. between batches, looks at its own job queue: a `Shutdown`, or a `scan` whose caller has gone away, ends the scan, and the scanner stops because its sends fail. Any other job it finds is kept, in order, and run after the scan;
5. after the last batch, marks the unseen rows missing, publishes a snapshot and replies.

The scanner walks with `jwalk`, keeps files whose extension `Codec::from_extension` knows, compares each with its row, and reads the rest with `rayon` in chunks of 256 files, each chunk with its own interner, through `read_with`. Reading and comparing happen off the writer, so the writer only writes.

### What the walk keeps

- **Symlinks are not followed and not listed**, so a link cannot take the scan out of the root or into a loop (the brief).
- **Names that start with a dot are skipped**, files and directories. On exFAT and network volumes macOS writes `._name.flac` companions that carry the real extension and no audio; reading them would count noise as unreadable files. A real file whose name starts with a dot is not scanned. That is a choice, not a fact about music libraries; say so if you want it the other way.
- **Seen** means present in the walk with a known extension, whether or not it could be read. Only an unseen row is marked missing.
- **A walk that could not list a directory marks nothing missing.** `jwalk` reports an unreadable directory on the entry that names it, and the files under it would otherwise look gone. The scan still adds and updates what it did see, logs a warning, and leaves the missing flags alone until a complete walk.

### A scan with nothing to do writes nothing

No transaction is opened for an empty batch, the root row is inserted only when it is absent, and the final update is skipped when no row went missing. A test reads `PRAGMA data_version` from a second connection before and after: it does not change. A file that is unchanged is never opened; a test makes one unreadable after the first scan and sees no `unreadable` on the second.

### The snapshot is published once

The brief publishes a snapshot after each batch. A full reload per batch is quadratic in the library's size, so this step publishes once, at the end of the scan, by reloading. Per-batch publishing needs the incremental update that Step 6 builds and measures, and is left to it. Until then a listener sees the library change when a scan finishes, not while it runs.

## Consequences

- A scan never blocks other jobs for longer than a batch, and a dropped scan or a dropped library stops it within a batch.
- A file system with coarse timestamps (FAT and exFAT keep two seconds) can make every file look changed after a copy. That is slow, never wrong.
- A file whose size and modification time are unchanged but whose bytes differ is not noticed. That is D4 of the brief.
- A file that cannot be read keeps a row that may be stale, and costs a failed read on every scan. Storing the reason is for the library health report, not this phase.
- **Not verified:** the scan on Linux; timings at 100,000 files (Step 6); how `jwalk`'s own thread pool and the readers' share the global `rayon` pool under load; and `rayon` workers blocking on a full channel while the writer is slow, which stalls nothing else here but would matter if something else used the pool.
