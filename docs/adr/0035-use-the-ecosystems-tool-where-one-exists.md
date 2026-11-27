# ADR 0035 — Use the ecosystem's tool where one exists; hand-roll only what no tool does

- **Status:** Accepted; it replaces the `crate-cooldown` task of [ADR 0028](0028-repository-logic-lives-in-xtask.md) and the hand-rolled helpers named below
- **Date:** 2026-11-27

## Context

aeri takes the second-mover position: it stands on tools that already exist and are used, tested and vetted by many more people than this repository. Code written here in their place is slower, less tested and less reviewed, and it is ours to maintain. The owner stated the rule on 2026-11-27: **hand-roll only when no existing tool does what is needed, and say what was checked.**

A scan of the repository for violations (by file size and by keyword over about 15,000 lines of source, not a read of every file) found four clear ones. Each was checked against the existing tool before it was replaced.

## Decision

### The crate cooldown is Cargo's

`.cargo/config.toml` sets `[registry] global-min-publish-age = "7 days"`. Cargo 1.100 then leaves any version younger than that out of resolution. Probed on the installed `cargo 1.100.0`, and on the fuzz workspace's `1.101.0-nightly`:

- With a requirement that allows it, `cargo generate-lockfile` and `cargo update` pick the newest old-enough version of every crate, transitive ones included, and say which newer one they skipped ("published 2 days ago").
- A requirement that only a young version satisfies fails, and Cargo suggests the older requirement.
- `cargo update --precise <young version>` is refused.
- `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow` lets one command through, for a security fix.

This deletes `xtask/src/cooldown.rs` (430 lines, with `curl`, a hand-written date conversion and a reader for the sparse index), the `crate-cooldown` hook, the `crate cooldown` CI job, and `.config/crate-cooldown.toml`.

**What is lost.** Cargo gates resolution, not the committed lockfile: a young version that is already locked, or one put there by hand, passes. The old check caught that. The recorded exclusions, each with its reason, are replaced by the override above and a reason in the commit message. Renovate's `minimumReleaseAge` still holds every update it proposes, and review catches a hand-edited lockfile. If a real gap shows up, a check over the lockfile can come back.

### Test directories are `tempfile`'s

Four tests each built a temporary directory by hand (process id and a counter, removed on `Drop`). They use `tempfile` 3.27.0 with default features off (it then uses `fastrand`, already in the tree): a dev-dependency of `aeri-cli` and `aeri-library`, and a dependency of `xtask`.

### The CLI walks directories with `jwalk`

`aeri-cli`'s directory search was a hand-written recursive `read_dir`. It uses `jwalk` 0.9.0 with `Parallelism::Serial`: one directory walker for the CLI and for the library's scan (Step 5 of the library phase), instead of two. `jwalk` brings `rayon` and `crossbeam`; the four build scripts that adds (`crossbeam-deque`, `crossbeam-epoch`, `crossbeam-utils`, `rayon-core`) were read in full and are pinned under ADR 0034.

### The files a build script reads come from the compiler

ADR 0034's first version listed a script's included files by hand and found them with a substring scan. `rustc --emit=dep-info` on the script, with its crate's edition, enabled features, and an empty stand-in for each build-dependency, writes the exact list (`include!`, `#[path]`, `mod name;`) before it stops at anything the script does with those dependencies. `xtask` compares that list with `.config/build-time-code.toml` and hashes each file, so a file listed wrongly by hand is now an error. It was probed on `target-lexicon`, `clang-sys`, `crossbeam-utils`, `libsqlite3-sys` and `rustversion` before it was built, and the two closures written by hand earlier matched what the compiler reported.

The dep-info is read with `rustc-dep-info` 0.3.0 (default features off), whose parser is strict and fails when rustc changes the format. 0.4.0 was two days old and the cooldown holds it back; the crate has had three releases in three weeks, so its API may still move. `depfile` was the alternative; it pulls in `logos`, a lexer generator with a procedural macro, which would grow the lists ADR 0034 keeps by name.

### Schema migrations are `rusqlite_migration`'s

ADR 0031 said "no migration crate" without evaluating one. `rusqlite_migration` 2.7.0 (default features off) is the release that requires `rusqlite ^0.41`, published 2026-11-10. It applies migrations in order inside one transaction, tracks them in `PRAGMA user_version`, reports a database that is ahead of the migrations, supports code hooks for later migrations, and has `validate()`, which the new test uses. Its only runtime dependency, `log`, was already in the tree, and its build script, which copies the README into the documentation, is pinned under ADR 0034. `aeri-library`'s hand-written runner (about 35 lines) is gone; a database ahead of this aeri still maps to `LibraryError::NewerSchema` with the same numbers. **Cost:** the crate moves in step with `rusqlite` (2.8.0 and 2.9.0 followed `rusqlite` 0.42 and 0.43 within days), so a `rusqlite` upgrade is two upgrades.

### The allocation guard is `nice-assert-no-alloc`'s

`nice-assert-no-alloc` 1.0.0 (default features off; `warn_debug` and `warn_release` on, so a violation is counted instead of aborting the process) replaces the `aeri-alloc-guard` crate: 85 lines, a `GlobalAlloc` implementation (the only `unsafe` outside `aeri-audio`), a workspace crate with its own `deny.toml` wrapper rule, and ADR 0021's trade-offs. The tests keep their `assert_no_alloc(|| …)` call sites; a four-line wrapper checks `violation_count()` and fails the test, and each test binary that uses it declares the crate's `AllocDisabler` as its global allocator. Its own tests show that an allocation and a free inside the guard both fail. The crate checks per thread, nests, restores its counter on panic, and has `permit_alloc` for code that may allocate.

BSD-1-Clause is not on the licence allowlist, which holds MIT, Apache-2.0, Unicode-3.0 and Zlib and takes any other licence as a per-crate exception (`symphonia`'s MPL-2.0, `bindgen`'s BSD-3-Clause, `libloading`'s ISC). ADR 0018 recorded that as a fact, not an objection: BSD-1-Clause only asks that source redistributions keep the notice. The crate is a dev-dependency that never ships, so it gets the same per-crate exception. **Risk:** one release (2026-05-17) by one maintainer, forking an upstream that has not changed since August 2021.

### Where a FLAC file's audio starts comes from `symphonia`

After probing, `symphonia`'s reader stands exactly at the end of a FLAC file's metadata blocks (checked on all four FLAC fixtures), so `aeri-library` takes the audio start from `into_inner().pos()` and the hand-written walk over block headers is gone, along with a FLAC file's leading `ID3v2` tag being miscounted as audio. An MP3 reader stands one frame past the start (417 bytes in every fixture), so the `ID3v2` header skip stays. No crate gives it more cheaply: `id3::locate_id3v2` pulls in a decompression crate and through it `crc32fast`, whose build script was the objection that ended `lofty`; `metaflac::Tag::skip_metadata` returns the whole rest of the file as a `Vec<u8>`; `mpeg-audio-header` reads every frame and was last released in 2023.

### Procedural macros and build-dependencies are pinned by version

The two lists in `.config/build-time-code.toml` are now `name@version`. Their 15 crates were reviewed for what they can do at compile time (processes, network, file writes, environment, `unsafe`, by scanning the source and reading every site): none touches the network, and the processes are the ones their names say (`rustc`, the C compiler, `pkg-config`, `clang`, `rustfmt`). It is not a line-by-line audit, and `bindgen`'s parser and code generator were not read. A new version of any of them fails `check-deps` until the change is read.

### Not adopted: `indicatif`

A spike (outside the repository) showed that with a 15-line `TermLike` that ends lines with `\r\n` and clears with `\r\x1b[2K`, `indicatif` rewrites one status line in raw mode and keeps log lines from `println` whole, with no bare line feed in the byte stream on a 100-column pty. It was not looked at in a terminal emulator, and it adds `console`, `portable-atomic` (a 629-line build script to read) and `unit-prefix`. The owner expects aeri may grow a full-screen terminal interface, which would draw the whole screen itself and make a status-line library the wrong layer, so the current `output.rs` and `log.rs` stay until that is decided.

## Consequences

- Fewer lines of ours to maintain and test: about 430 for the cooldown, 60 across the four temp-directory helpers, 20 for the search, 35 for migrations, a 25-line FLAC walk, the 85-line guard crate, and the substring scan.
- New tools: `rustc-dep-info` and `tempfile` in `xtask`; `jwalk` (and through it `rayon`) and `rusqlite_migration` in the product; `tempfile` and `nice-assert-no-alloc` in tests. Licences: `MIT OR Apache-2.0`, `MIT`, `Apache-2.0`, and `BSD-1-Clause` for the guard.
- `check-deps` now runs `rustc` once per build script (about 25) and builds one empty crate each time. It takes a few seconds.
- **Not verified:** that `rustc` writes the dep-info before failing for every script shape. It did for the 25 scripts in this graph and the cases in the tests; a script that fails to parse, or whose edition rustc rejects, is reported as an error naming the crate, not skipped.
- **Not verified:** a Linux run of any of this.
