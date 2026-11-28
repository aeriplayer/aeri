# ADR 0039 — The watcher rescans a whole root after it has been quiet

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

The library should follow the files on disk without a manual scan. `notify` reports changes, but its reports are hints: FSEvents on macOS may name a directory instead of a file, and may merge or drop events, and inotify can overflow its queue. The scan of [ADR 0037](0037-the-scan-reads-on-its-own-threads-and-the-writer-applies-batches.md) already decides, file by file, what changed, and a rescan that finds nothing new opens no file and writes nothing.

A debouncer crate was evaluated first. `notify-debouncer-mini` and `notify-debouncer-full` 0.7.0 both debounce per path: a path is reported once it has been quiet, so a copy of a thousand files yields a thousand reports spread over the burst. Neither gives one quiet period for a whole root, which is what a rescan needs.

## Decision

- **A named thread, `aeri-library-watch`, owns the `notify` watcher** (the recommended one for the platform, recursive) and a plain `std::sync::mpsc` channel that the watcher's handler and the writer both send to. It keeps no state about files.
- **Events are hints.** An event names a root, or does not; its kind and path are not read further. Access events are ignored, because inotify reports the opening of a file and a rescan opens files. An error from the watcher, or an event that asks for a rescan, marks every root.
- **One quiet window per root.** A root is rescanned once nothing under it has produced a hint for the window: two seconds by default, a parameter so that tests can use a fraction of that. The window is measured from the last hint, with `recv_timeout` and no debouncer crate.
- **The rescan is the whole root, through the normal scan job.** The watcher sends a scan job to the writer and waits for its answer, so a root is never rescanned twice at once and the watcher never writes. A scan of a directory instead of the root would record its subdirectories as roots.
- **The writer owns the watcher.** It tells the watcher about each root when a scan resolves it, before the walk starts so that a change during the walk is not lost, and the library tells it about the roots the database holds when it opens. Dropping the writer stops and joins the watcher.
- **If the watcher cannot start, or cannot watch a root** (inotify's watch limit is the likely cause on Linux), it logs once and the library carries on without it.

## Consequences

- A root that changes continuously is not rescanned until it stops. A copy that pauses for longer than the window is rescanned in two passes, the second finding the rest.
- A rescan of an unchanged 100,000-track root takes 287 ms ([`TESTING.md`](../TESTING.md#library-at-100000-tracks)), paid once per burst, on the scanner's threads.
- Changes made while aeri was not running are not seen: the watcher starts at open and does not scan. Only a scan finds them.
- The dependency is `notify`, which is `CC0-1.0`; on Linux it pulls `inotify` and `inotify-sys`, `ISC`, whose build script only calls `pkg-config` on NetBSD and OpenBSD ([ADR 0034](0034-build-scripts-are-trusted-by-the-bytes-we-read.md)).
