# ADR 0049 — One player per database, held by an exclusive lock on `<database>.lock`

- **Status:** Accepted
- **Date:** 2026-11-29

## Context

The Phase 7 brief (D6, accepted by the owner on 2026-11-29) puts a GUI beside the CLI. Today nothing stops `aeri scan` running while another aeri plays from the same database: the database gets two writer threads, and the output device gets two engines.

Checked on 2026-11-29:

- `fs-err` 3.3.2 wraps `std::fs::File::try_lock`, which returns `Err(TryLockError::WouldBlock)` when another handle holds the lock; with rustc 1.100.0 on macOS, a second handle on the same file got `WouldBlock` (Phase 7 brief, probed). On Unix std uses `flock`, whose locks belong to the open file description, so a second `open` in the same process conflicts as well.
- `Player` is `Clone`, and `Library`'s drop joins its writer thread (`aeri-library/src/library.rs`); the last `Player` dropped therefore ends with the writer's last write.
- `aeri-cli` prints any error with its causes and exits non-zero, and creates the database's directory before `Player::open`.

## Decision

- **`Player::open` and `Player::with_fake_sink` take an exclusive lock on `<database>.lock`** (the database's file name with `.lock` appended, in the same directory) before they open the library or the engine. The file is created if missing and never deleted, so a crashed aeri leaves nothing stale: the operating system drops the lock when the process ends, however it ends.
- **A held lock is `PlayerError::InUse { database }`**, naming the database path and saying to close the other aeri. A lock file that cannot be created or locked is `PlayerError::Lock { path, source }`, so a permissions problem is not reported as a second aeri.
- **The lock is the last field of `Player`, behind an `Arc`,** so it is released only after the last handle has dropped its library and the writer has joined. A player opened the moment the last one drops sees every write.
- **The CLI changes nothing.** It prints the error as it prints every other.

## Alternatives

- **No lock,** leaving two writers and two engines possible. A scan during playback would corrupt nothing in SQLite, but the player's stored state would be written by two actors that each believe they own it.
- **A lock on the database file itself.** SQLite takes its own locks on that file, and mixing the two would make each unpredictable.
- **A pid file.** A crash leaves a stale file, and checking whether the pid is alive races with a new process that reuses it.
- **A control socket the CLI uses to reach the running aeri,** so `aeri pause` works while the GUI is open. It is the better end state and a design of its own, an open decision in the brief; this lock does not rule it out.

## Consequences

- **The CLI cannot run while the GUI is open.** `aeri scan`, `aeri play` and the rest fail with the `InUse` message until the other aeri closes.
- The lock is advisory: only aeri honours it. A network filesystem may not honour `flock` at all; aeri's databases are local.
- `Player::open` and `with_fake_sink` gain two error cases, and `PlayerError` is `#[non_exhaustive]`, so no caller breaks.
- Revisit when: a control socket lets a second aeri talk to the first, or a platform's `try_lock` is found not to conflict.

## Currently unverifiable

- **Linux.** The conflict between two handles in one process is probed on macOS only; Linux's `flock` is documented the same way and is checked by the tests on the Linux jobs.
