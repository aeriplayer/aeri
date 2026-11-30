# aeri — Testing and verification

How aeri earns confidence in its code. Every tool here runs from `.pre-commit-config.yaml`, locally and in CI, so there is one definition of each check.

## The toolchain, for someone who knows Python's

| Concern | Python | aeri (Rust) | Notes |
| --- | --- | --- | --- |
| Lint | ruff | `clippy` (pedantic + nursery + a curated restriction set) | Levels in `Cargo.toml` `[workspace.lints]` |
| Format | ruff format | `rustfmt`, `taplo` (TOML), `rumdl` (Markdown) | |
| Type check | ty / mypy | the compiler | Types are not optional in Rust; the borrow checker also proves memory and data-race safety |
| Test runner | pytest | `cargo-nextest` | Each test in its own process; hung tests are killed; no retries |
| Doc examples | doctest | `cargo test --doc` | Every rustdoc example is compiled and run |
| Property tests | hypothesis | `proptest` | Shrinks failures to a minimal case and saves them as regressions |
| Mutation tests | mutmut | `cargo-mutants` | Proves the tests would notice a bug |
| Coverage | coverage.py | `cargo-llvm-cov` | Source-based, exact |
| Fuzzing | atheris | `cargo-fuzz` (libFuzzer) | For anything that parses untrusted bytes |
| Undefined behaviour | — | Miri | Interprets the program and detects UB in `unsafe` code |
| Concurrency model check | — | `loom` | Explores thread interleavings exhaustively |
| Dependency audit | pip-audit | `cargo-deny` | Advisories, licences, banned edges, sources, build-script checksums |
| Dependency policy | — | `cargo xtask check-deps` | Explicit features; no stale build-script permissions; files build scripts include; known proc-macros and build-dependencies |
| Unused dependencies | deptry | `cargo-shear` | Also finds misplaced and unused dev-dependencies |
| Feature matrix | tox | `cargo-hack` | Every combination of cargo features compiles |
| Spelling | codespell | `typos` | |

The last three rows of "verification" have no everyday Python counterpart, and they matter most here: aeri has `unsafe` FFI and a lock-free bridge to a real-time thread, which are exactly the things ordinary tests cannot see into.

## What runs when

| When | What | Command |
| --- | --- | --- |
| Every commit | format, lint, clippy, typos, unused deps, dependency policy, workflow lint | `prek run --all-files` |
| Every push | nextest, doctests, rustdoc, feature powerset, `cargo deny` | `prek run --all-files --stage pre-push` |
| Every pull request (CI) | all of the above on three targets, plus coverage, mutation testing of the changed lines, Miri, and `dist plan` when release inputs change; documentation-only changes skip the build jobs | see `.github/workflows/ci.yml` |
| Daily (CI) | `cargo deny` against new advisories | `.github/workflows/audit.yml` |
| Every pull request touching the decoder, the playlist parser, the tag reader or the format parser (CI) | 60 seconds of fuzzing each | `prek run fuzz --stage manual --all-files` |
| Every pull request touching `aeri-audio` (CI) | the `loom` model of the real-time bridge | `prek run loom --stage manual --all-files` |
| Daily (CI) | 10 minutes of fuzzing each | `.github/workflows/fuzz.yml` |
| On demand | coverage, mutants, Miri, `loom`, fuzzing locally | `prek run <hook> --stage manual --all-files`; `FUZZ_SECONDS` sets the fuzzing time |

Install the tools once with `cargo xtask install-tools`.

## Which technique for which code

| Code | Required | Why |
| --- | --- | --- |
| Pure logic with invariants (playlists, newtypes, position maths, the script evaluator) | Unit tests **and** property tests | Hand-picked examples miss the sequence of operations that breaks an invariant; `proptest` finds it |
| Anything parsing bytes we did not write (decoders, tags, playlist files, scripts) | Fixture tests **and** a fuzz target | Media files in the wild are malformed; a decoder must never panic or loop forever |
| `unsafe` code and its safe wrappers | Unit tests run under Miri | Miri catches use-after-free, bad aliasing, and uninitialised reads that pass normal tests |
| Lock-free and atomic code (the ring-buffer bridge, flush generation) | A `loom` model test | Races depend on interleavings that never occur on a developer machine |
| The real-time callback body | Unit tests under an allocation guard | An allocation on the audio thread is a glitch, not a test failure, unless a test makes it one |
| The engine | Integration tests against `FakeSink` | Deterministic; no device, no timing |
| Device sinks | Manual listening, plus the above for their callback | CI runners have no audio hardware |
| The layout file and its pixel arithmetic (`aeri-layout`) | Unit tests, property tests, and the default file parsed in a test | Pure, so it carries a 100% line floor ([ADR 0054](adr/0054-gpui-free-layout-code-lives-in-aeri-layout.md)); the default file cannot ship broken |
| GUI views (`aeri-gui`) | Pure tests for startup and loading; GPUI's headless test context for the shell and the models, no window server | The scheduler is deterministic and refuses to run beside the player's thread, so a model is tested against a plain channel and not a live player, and a widget's commands are recorded and not carried out; no coverage floor until the first measurement, set with the owner. What the window looks like is checked by use |
| Hot paths (decode throughput, DSP nodes, library load and scan) | Benchmarks (`cargo bench -p aeri-dsp`, run in CI under CodSpeed; `cargo bench -p aeri-library` and its `measure` example, run by hand) | A regression needs a number to be noticed |

## Standards

- **Mutation testing is the measure of test quality, not coverage.** Coverage says a line ran; a surviving mutant says no test would notice if that line were wrong. Every mutant in changed code must be caught, or explicitly justified in `.cargo/mutants.toml` with a reason.
- **Coverage is a floor, not a target.** The gate is 85% of lines across the workspace, and 100% for crates that are pure logic with no I/O (`aeri-core`, `aeri-script`, `aeri-layout`), where every line is reachable from a test. Do not write tests to move the number; write them to pin behaviour, and let the number follow.
- **No flaky tests.** No retries, no sleeps as synchronisation, no dependence on test order or wall-clock time. A test that fails one run in a hundred is failing.
- **A bug fix starts with a failing test** that reproduces it.
- **Property tests commit their regressions.** `proptest` writes failing cases to `proptest-regressions/`; those files are checked in.
- **Miri runs where it can find something**: every crate with `unsafe` or floating-point arithmetic ([ADR 0029](adr/0029-the-engine-opens-tracks-through-an-opener.md)). In those crates only a test Miri cannot execute is marked `#[cfg_attr(miri, ignore = "reason")]`: C code, or the real decoder, which Miri interprets for over a minute per file. Everything else runs, property tests included. Never assert that two evaluations of `powf`, `log10` or similar are bit-equal: Miri perturbs them, and the contract is only that they agree to within rounding.
- **Fixtures are small, committed, and reproducible:** the generating command sits in a `README.md` beside them.

## Not yet in place

Recorded here so the gap is visible rather than assumed away.

- **`loom`** models aeri's bridge protocol against a stand-in ring, not `rtrb` itself, which uses `std` atomics `loom` cannot see ([ADR 0018](adr/0018-real-time-verification.md)).
- **Fuzzing** covers the decoder, the M3U parser, the tag reader and the format parser (`fuzz/`, [ADR 0015](adr/0015-fuzzing-with-cargo-fuzz.md)). Each parser added later gets its own target. The corpus is not kept between runs.
- **Benchmarks** run in CI for the DSP nodes only. The library's 100,000-track load and scan are measured by hand ([below](#library-at-100000-tracks)), because they are too slow under CodSpeed's simulation. Decode throughput has none yet ([`TOOLING.md`](TOOLING.md#what-ci-runs-and-for-how-long)).
- **Device sinks on Linux** cannot be exercised in CI and need a real machine.
- **Coverage on macOS-only code** is not measured: the coverage job runs on Linux.

## Library at 100,000 tracks

The budgets of [ADR 0038](adr/0038-the-writer-keeps-a-catalogue-and-publishes-a-pointer-per-track.md) (D11 of the Phase 5 brief). Measured on 2026-11-27 on an Apple M5 with 32 GB and macOS 27.2.1, with `cargo run --release -p aeri-library --example measure -- <empty directory>`; `cargo bench -p aeri-library` repeats the load. The database is generated rows: 100,000 tracks of twelve tags each (`TITLE`, `ARTIST`, `ALBUMARTIST`, `ALBUM`, `DATE`, `GENRE`, `TRACKNUMBER`, `TOTALTRACKS`, `DISCNUMBER`, `TOTALDISCS` and two `ReplayGain` values), 2,000 artists, 8,000 albums, and a title and two `ReplayGain` values that differ from track to track.

| Measure | Budget | Result |
| --- | --- | --- |
| Start-up load | under 1 s | 462 ms (`cargo bench`: median 399 ms, fastest 383 ms, five samples) |
| Resident memory after the load | under 300 MB | 122 MB, up 116 MB from a 6 MB process |
| First scan of 100,000 files | recorded | 3.38 s, including about 390 publishes |
| Second scan, nothing changed | recorded | 287 ms, none of the files opened |
| Resident after those scans | not budgeted | 130 MB, then 157 MB |

- **Resident memory is the whole process,** read from `ps`, so it includes SQLite's page cache and the writer's connection.
- **The scan reads 100,000 copies of one fixture:** every file has the same tags and its own path, so the scan's write cost is measured and the interning of varied tags is not (the generated rows are the varied case). Copying took 13.4 s, on a warm filesystem.
- **The 27 MB growth over the second scan is not explained.** It is probably the table of known rows and the list of candidates, freed but not returned to the operating system; nothing here checked for a leak.
- **Folded keys** ([ADR 0043](adr/0043-text-is-compared-by-a-folded-key.md)) changed these on 2026-11-28, measured on the same machine and example before and after: start-up load 539 to 646 ms (was 434 to 475 ms), resident after the load 171 MB (was 126 MB), first scan 3.49 s, second scan 295 ms. Both budgets hold. The generated tags are ASCII, so ICU's slow path is not in these numbers.
- **There are no Linux numbers yet.**

## Search at 100,000 tracks

The budgets of the Phase 6 brief (D8), on one thread. Measured on 2026-11-29 on an Apple M5 with 32 GB and macOS 27.2.1, with `cargo bench -p aeri-script`, over 100,000 tracks generated in memory: twelve tags each, 2,000 artists (a quarter of them with accented names), 8,000 albums, folded keys included. Median of ten samples. Re-measured the same day with foobar2000's fallback table in place (Step 8), so `artist` is a chain of four tags: 30 ms, 6 ms, 12 ms, 106 ms, 27 ms, 33 ms and 21 ms in the order of the table.

| Measure | Budget | Result |
| --- | --- | --- |
| Three-term query (`metallica -live date:1990..1999`) | under 50 ms | 31 ms |
| Render `[{artist} — ]{title}` for every track | under 50 ms | 6 ms |
| Sort by a format (`sort:{caps(title)}`) | under 150 ms | 12 ms |
| Sort by three tags (`sort:artist sort:album sort:tracknumber`) | none | 107 ms |
| A bare word against every default field and the path | none | 28 ms |
| A word that matches nothing (every field and the path searched) | none | 36 ms |
| Facet by artist | none | 9 ms |

- **The first run missed the query budget** (58 ms): the path of every track was folded through ICU on each search. An ASCII fast path in `fold` halved it. See [ADR 0043](adr/0043-text-is-compared-by-a-folded-key.md).
- **Sorting by three tags is the slowest case** and is under the sort budget, but not by much; the cost is rendering and folding three keys per track and comparing them.
- The names are mostly ASCII, so these numbers understate a library of non-ASCII names, which take ICU's slow path.

## Playlist view at 50,000 entries

The budgets of the Phase 7 brief (Step 6). Measured on 2026-11-29 on an Apple M5 with 32 GB and macOS 27.2.1, in a release test build, in GPUI's headless test window, over a playlist of 50,000 generated entries (six tags each, 12 tracks to an album, 2,000 artists) with five columns and the group `[{albumartist} — ][{date} — ]{album}`. The measuring test was thrown away after the run, so these numbers are not repeated by any command in the repository.

| Measure | Budget | Result |
| --- | --- | --- |
| Regroup after an edit (render the group format for every entry, compare, find the rows) | under 50 ms | 4.7 ms median of ten (4.4 to 5.1) |
| One frame of layout and paint after a jump of the scroll position | no frame over 16 ms | p50 0.51 ms, p99 0.59 ms, max 0.63 ms over 600 jumps |

- **The frame times leave out the GPU and the display.** The headless window does the layout and the paint's CPU side, as ADR 0047's spike did, so they show that a frame is cheap to build, not that a frame reaches the screen in time. Scrolling by trackpad on the owner's Mac is owed.
- **Regrouping runs on the UI thread.** It is a tenth of its budget, so it stays there.

## Browsing at 100,000 tracks

The search budget of the Phase 7 brief (Step 9): under 100 ms from keystroke to redrawn selection. Measured on 2026-11-29 on an Apple M5 with 32 GB and macOS 27.2.1, in a release test build, on one thread, over 100,000 generated tracks (seven tags each, 2,000 artists, 8,000 albums, 25 genres). The measuring test was thrown away after the run, so these numbers are not repeated by any command in the repository.

| Measure | Budget | Result |
| --- | --- | --- |
| A search that picks 20,000 tracks (`date:1990..1999`), then ordered by artist, album, disc and track | under 100 ms | 8.6 ms, ordered 18.1 ms |
| A search that picks 64,000 tracks (a bare word in a genre), ordered | under 100 ms | 29.5 ms, ordered 68.7 ms |
| A search that picks 84,000 tracks, ordered | under 100 ms | 14.6 ms, ordered 64.7 ms |
| A search that picks all 100,000 tracks, ordered | under 100 ms | 9.5 ms, ordered 70.0 ms |
| A search that picks nothing | under 100 ms | 4.6 ms |
| The values of one key over all 100,000 tracks (a filter panel or the first tree level) | none | 10.9 ms |

- **The ordering is the larger part**: sorting what is chosen by four keys costs up to 60 ms of the 70. It runs on the background executor and a newer search replaces it, so a keystroke never waits for it; the numbers show a result still arrives inside the budget in the worst case, which is everything chosen.
- **The times are the searches alone.** The redraw of the playlist view after them was measured at under a millisecond for 50,000 rows (see the playlist view above); a repaint on screen is owed to the owner's use.
