# Writing and verifying code

How Rust is written and tested here: the parts that need judgment. What a machine checks is in `[workspace.lints]`, `clippy.toml` and the hooks, and their failures say what to do.

## Types

- **Make invalid states unrepresentable.** Two `bool`s that cannot both be true are an `enum`. An `Option` that is "always `Some` when X" belongs inside X's variant. A value with a rule (non-zero, in range, non-empty) is a newtype with a private field and one checked constructor: parse once at the boundary, and everything inside trusts the type. Two arguments of the same primitive type want newtypes, so they cannot be swapped.
- **Match our own enums exhaustively.** No `_` arm, so a new variant makes the compiler list every place that must decide what it means. Wildcards are for foreign `#[non_exhaustive]` enums and open sets such as integers.
- **Implement the standard traits** rather than inventing methods: `From`/`TryFrom`, `Display`, `FromStr`, `Default`, `Iterator`. Derive `Clone`, `PartialEq`, `Eq`, `Hash` and `Copy` only when they are true; `Copy` on a type that may grow a heap field is a future breaking change.
- **Static dispatch by default.** `Box<dyn Trait>` when the type is chosen at run time, or when a generic parameter would spread through every caller for nothing. Async trait methods are native (`fn f(&self) -> impl Future<Output = T> + Send`); no `async-trait`.
- `#[non_exhaustive]` on public types that will grow; `#[must_use]` where the result is the point.

## Errors

- Library crates define an error `enum` with `thiserror`, named for what failed (`DecodeError`), `#[non_exhaustive]`, keeping its cause with `#[source]` or `#[from]`. Binaries and `xtask` use `anyhow` with `.context("what we were doing")`.
- A variant exists for a failure a caller would handle differently. If no caller could tell two apart, they are one.
- A corrupt file, a missing device and a full disk are ordinary results, never panics. Panics are for broken invariants in our own code. `expect("…")` states why failure is impossible; if that sentence is not true, return an error.
- Messages are lowercase, unpunctuated, and do not repeat their source: `"failed to open output device"`.

## Ownership and concurrency

- Take the weakest thing that works (`&str`, `&[T]`, `&Path`); take ownership only to keep the value. A `.clone()` added to please the borrow checker is a question: who should own this?
- Return iterators rather than collecting a `Vec` the caller may not need.
- **Share by communicating.** State has one owner thread, reached through channels. A mutex is for small, rarely contended data, with a comment saying why.
- Blocking work (files, decoding, SQLite) never runs on async workers. Never hold a lock across `.await`.
- Threads are named and joined. Shutdown happens by dropping the handle or closing the channel, not by a method callers must remember.
- Atomics are `Relaxed` for independent flags and counters. If two atomics must agree, make them one value.

## `unsafe` and the callback

`unsafe` lives only in `aeri-audio` (the invariant in [`ARCHITECTURE.md`](ARCHITECTURE.md)). Each block holds one operation; each FFI resource is wrapped in a small safe type whose constructor establishes the invariant and whose `Drop` releases it, so `unsafe` never reaches a signature. The callback's rules are in [`AGENTS.md`](../AGENTS.md#the-real-time-audio-callback); review a change to it against them line by line.

## Modules

- A crate's `lib.rs` re-exports its public surface, so users write `aeri_core::Track`. No glob re-exports, no `prelude`.
- Third-party types stay out of public signatures unless they are the point (`std`, `tokio::sync` channel ends). symphonia, rusqlite and FFI types are implementation details.

## Comments

**Write no comment unless deleting it would let a reader make a mistake they cannot see coming**, in one or two lines. What earns one: a hidden constraint a tidy-up would break, a workaround and what it works around, a surprising choice and the obvious alternative that lost, a `// SAFETY:`, or a pointer to where the long reason lives. Never narration, history ("was X before" is `git log`), banners, or an orphaned TODO.

| To say | Write it in |
| --- | --- |
| What an item is, how to call it, what it returns | `///` rustdoc: a summary sentence, then what the signature cannot say, with `# Errors` and `# Panics` |
| How a module fits together | `//!` at the top of the module |
| A rule the whole design keeps | An invariant in [`ARCHITECTURE.md`](ARCHITECTURE.md) |
| Why a change was made, and what it ruled out | The pull request's description |
| Why a tool is configured as it is | [`TOOLING.md`](TOOLING.md), when the config cannot say it in a line |

Configuration files follow the same rule. Version markers (`# frozen: v1.1.12`) and `#:schema` lines are data.

## Dependencies

Add one only when code needs it: `cargo add`, then move the version into `[workspace.dependencies]`. First ask whether it is maintained, whether its licence is in `deny.toml`, whether something in the tree already does it, and whether `std` could. Declare it with `default-features = false` and the features the code uses. Change the lockfile with `cargo update --precise <crate>@<version>`.

## Tests

The toolchain, for someone who knows Python's:

| Python | Rust here | |
| --- | --- | --- |
| pytest | `cargo-nextest` | Each test in its own process; hung tests killed; no retries |
| hypothesis | `proptest` | Shrinks a failure and saves it to `proptest-regressions/`, which is committed |
| mutmut | `cargo-mutants` | Whether the tests would notice a bug |
| coverage.py | `cargo-llvm-cov` | |
| atheris | `cargo-fuzz` | For anything that parses bytes we did not write |
| — | Miri | Undefined behaviour in `unsafe` code |
| — | `loom` | Every interleaving of a concurrent protocol |

Which technique each kind of code requires:

| Code | Required |
| --- | --- |
| Logic with invariants (playlists, newtypes, position maths, scripts, layout arithmetic) | Unit tests and property tests |
| A parser of outside bytes (decoders, tags, playlists, scripts) | Fixture tests and a fuzz target; it must never panic or hang |
| `unsafe` and its safe wrappers | Tests that pass under Miri |
| Lock-free code (the bridge, the flush generation) | A `loom` model |
| The real-time callback body | Tests under the allocation guard (`aeri-audio`'s `no_alloc`) |
| The engine | Integration tests against `FakeSink` |
| GUI views | GPUI's headless test context; models against a plain channel, not a live player |
| Device sinks | Listening, which only the owner can do |
| Hot paths | A benchmark, or a measured budget below |

- **Mutation testing measures the tests; coverage is a floor.** Every mutant in changed code is caught, or excluded in `.cargo/mutants.toml` with its reason. The floor is 85% of lines across the workspace and 100% for `aeri-core`, `aeri-script` and `aeri-layout`, which have no I/O. Write tests to pin behaviour, not to move the number.
- **A bug fix starts with a failing test.**
- **Deterministic or deleted:** no retries, no sleeps as synchronisation, no dependence on order or the clock.
- **Floats agree to within rounding,** never bit for bit: Miri perturbs `powf` and `log10`.
- **Fixtures are small and committed,** with the command that made them in a `README.md` beside them.
- A test Miri cannot run (one that calls C) is `#[cfg_attr(miri, ignore = "reason")]`.

### Budgets

Measured on an Apple M5 (macOS); no Linux numbers yet. A pull request that moves one re-measures it and says so.

| Measure | Budget | Last result | How |
| --- | --- | --- | --- |
| Library load, 100,000 tracks | under 1 s | 646 ms | `cargo run --release -p aeri-library --example measure -- <empty dir>` |
| Resident memory after that load | under 300 MB | 171 MB | the same |
| Three-term query over 100,000 tracks | under 50 ms | 30 ms | `cargo bench -p aeri-script` |
| Render a format for 100,000 tracks | under 50 ms | 6 ms | the same |
| Sort by a format | under 150 ms | 12 ms | the same |
| Regroup a 50,000-entry playlist | under 50 ms | 4.7 ms | by hand |
| A frame after a scroll jump | under 16 ms | 0.63 ms (CPU only) | by hand |
| Keystroke to redrawn selection, 100,000 tracks | under 100 ms | 70 ms | by hand |

### Known gaps

- `loom` models the bridge against a stand-in ring, not `rtrb`, whose `std` atomics it cannot see.
- The fuzz corpus is not kept between runs. Decode throughput has no benchmark.
- macOS-only code has no coverage: the coverage job runs on Linux.
- Frame times leave out the GPU and the display; scrolling on a real screen is owed.
