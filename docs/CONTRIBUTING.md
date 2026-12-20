# Writing and verifying code

aeri's own rules for writing and testing Rust: the parts that need judgment. The general ones (types, errors, ownership, concurrency, `unsafe`, modules, comments, dependencies) are bushido's `/bushido:rust`, and testing techniques are `/bushido:test`. What a machine checks is in `[workspace.lints]`, `clippy.toml` and the hooks, and their failures say what to do.

## The callback

Review a change to the real-time callback line by line against its invariant in [`ARCHITECTURE.md`](ARCHITECTURE.md). Each FFI resource is a small safe type whose constructor establishes the invariant and whose `Drop` releases it.

## Library crates

Library crates use `thiserror`; binaries and `xtask` use `anyhow`. symphonia, rusqlite and FFI types stay out of public signatures. A dependency's version goes in `[workspace.dependencies]`.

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
| Start-up to a drawn window, session restored | under 1 s | not measured | by hand (#51) |

### Known gaps

- `loom` models the bridge against a stand-in ring, not `rtrb`, whose `std` atomics it cannot see.
- The fuzz corpus is not kept between runs. Decode throughput has no benchmark.
- macOS-only code has no coverage: the coverage job runs on Linux.
- Frame times leave out the GPU and the display; scrolling on a real screen is owed.
