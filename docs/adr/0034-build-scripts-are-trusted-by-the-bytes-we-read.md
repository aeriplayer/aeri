# ADR 0034 — A build script is trusted by the bytes we read, not by its crate's name

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

A build script runs arbitrary code on the developer's machine during compilation, so `deny.toml` limits which crates may have one. A list of crate names trusts every future version of a named crate, treats a script that prints one `cfg` line like one that compiles C, and leaves no record of what was read. The rule should make a safe script cheap and keep a dangerous one expensive, and a changed script should be noticed.

### Checked on 2026-11-27

- **All 27 build scripts in the graph, read at the locked versions**, and the four that `jwalk` and `rayon` bring (`crossbeam-deque`, `crossbeam-epoch`, `crossbeam-utils`, `rayon-core`). Every script falls into one of three shapes, below.
- **`cargo-deny` 0.22.1, by running it:** with `allow-build-scripts = []`, a `[[bans.build.bypass]]` entry whose `build-script` equals the SHA-256 of the crate's `build.rs` lets it through; with any other checksum the run fails with `build-script-not-allowed` and prints the new checksum. `required-features` turns a bypass off when one of those features is enabled. The checksum covers `build.rs` alone: `bypass.allow = [{ path, checksum }]` did not verify an ordinary included file (a wrong checksum passed).
- **`rustc --emit=dep-info`** on a build script lists exactly the files it reads (`include!`, `#[path]`, `mod name;`), before rustc stops at anything the script does with its build-dependencies or `env!` variables. A stand-in crate per build-dependency is needed for `extern crate` to expand. It was probed on `target-lexicon`, `clang-sys`, `crossbeam-utils`, `libsqlite3-sys` and `rustversion`.

## Decision

**A crate's build script is allowed when its SHA-256 is recorded in `deny.toml`, and for no other reason.**

- `allow-build-scripts` is `[]`; each allowed script has a `[[bans.build.bypass]]` entry with its checksum. The checksum is the trust: a new release with the same bytes passes with no edit, and one whose script changed fails until the new script is read.
- **Every entry's comment names its tier and what the script does.** *Probe*: reads environment variables and prints `cargo:` directives, perhaps writing one file under `OUT_DIR`. *Compiler*: also runs the compiler on a snippet. *Native*: compiles or links C, runs other programs, searches the system, or generates bindings, and says why aeri needs it. Tiers are a convention for the reader; the checksum is the boundary.
- **`required-features`** on an entry whose script has code behind a feature that was not read, so enabling the feature turns the bypass off (`libsqlite3-sys`, `signal-hook`).
- **Files a script reads are pinned too.** `cargo xtask check-deps` runs `rustc --emit=dep-info` on each build script, with its crate's edition and enabled features, reads the result with `rustc-dep-info`, and requires every file other than the script to be listed in `.config/build-time-code.toml` with its SHA-256 (computed with `sha2`). A file the compiler reads but the list lacks, a listed file it no longer reads, a changed file, and an entry for a crate with no script all fail.
- **Procedural macros and build-dependencies run code at compile time without a build script.** They are listed in the same file as `name@version`; a new crate or a new version fails the check until the change is read and the entry updated. The 15 in the graph were reviewed on 2026-11-27 for what they can do at compile time (processes, network, file writes, environment, `unsafe`, by scanning the source and reading every site): none touches the network, and the processes are the ones their names say. It was not a line-by-line audit; `bindgen`'s parser and code generator were not read.
- **Adding a target** to `deny.toml`'s `[graph]` pulls in other paths through the scripts (`libc` runs `freebsd-version` and `emcc` for FreeBSD and Emscripten only): the scripts are read first.

`cargo-vet` was tried and not adopted: its imported audits covered 39 of the 165 third-party package versions, the rest would be exemptions (a by-version "not looked at"), and every bump of an exempt crate would fail until re-exempted.

## Consequences

- **Updating a dependency whose script changed fails CI** until the script is read and its checksum recorded. A script that did not change costs nothing.
- Each entry's comment replaces prose about what was read.
- `check-deps` runs `rustc` once per script and takes about five seconds warm.
- **Not covered:** a closure that lists files the compiler cannot see (a script that computes a path); a script that is changed in a way that keeps its checksum, which a hash rules out; and any build script in a graph for a target `deny.toml` does not list. `rustversion`, `valuable` and `generator` have scripts but are not in this graph.
- **Not verified:** a build on Linux (the checksums come from `cargo-deny` over the three targets in `deny.toml`, but only the macOS one was compiled here), and that `cargo-deny` computes the checksum the same way on every platform.
- Revisit if scripts change often enough that the friction outweighs the protection.
