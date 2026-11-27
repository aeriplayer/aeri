# ADR 0034 — A build script is trusted by the bytes we read, not by its crate's name

- **Status:** Accepted; it replaces the by-name `allow-build-scripts` list that ADRs 0012, 0013, 0016, 0019 and 0032 each added a crate to. Their readings stand as history; the list they extended no longer exists
- **Date:** 2026-11-27

## Context

A build script runs arbitrary code on the developer's machine during compilation, so `deny.toml` limited which crates may have one. The limit was a list of crate names, and each name was added after someone read the script (ADRs 0012, 0013, 0016, 0019). Three weaknesses showed up when the scan step wanted `jwalk` and `rayon`, which bring four more crates with build scripts:

- **A name trusts every future version.** `libc` is on the list, so a `libc` release with a different build script passes unnoticed. The reading protects only the version that was read.
- **Every entry costs the same.** A script that prints one `cfg` line and one that compiles C are the same one line in the list, and neither records what it does.
- **Nothing in the repository says what was read.** The claim lives in an ADR's prose, if anywhere.

The effect was to steer a performance decision (whether to use `jwalk` and `rayon`) by the cost of the ritual instead of by measurement. The rule should make a cheap, safe script cheap and keep a dangerous one expensive.

### What was checked (2026-11-27)

- **All 27 build scripts in the lockfile's graph, read at the locked versions**, with the four new ones: `crossbeam-deque` 0.8.8, `crossbeam-epoch` 0.9.21, `crossbeam-utils` 0.8.23 and `rayon-core` 1.13.0. `rayon` 1.12.0 and `jwalk` 0.9.0 themselves have none (`build = false`). Every script falls into one of three shapes, below.
- **`cargo-deny` 0.22.1, by running it**, not from its documentation page, which is incomplete and inconsistent about this section:
  - With `allow-build-scripts = []`, a `[[bans.build.bypass]]` entry whose `build-script` equals the script's SHA-256 lets that crate through.
  - With the same entry and a different checksum, the run fails with `build-script-not-allowed` (and prints the new checksum). It also prints a `checksum-mismatch` warning, which is not what fails the run.
  - The checksum is the SHA-256 of `build.rs` alone (`shasum -a 256` matched `cargo-deny`'s value for two crates).
  - `allow-build-scripts` also accepts `name@version`; a different version fails.
  - `crossbeam-deque` and `crossbeam-epoch` have byte-identical scripts, so two entries share one checksum.

## Decision

**A crate's build script is allowed when its SHA-256 is recorded in `deny.toml`, and for no other reason.**

- `allow-build-scripts` is `[]`. An entry in `[[bans.build.bypass]]` carries `crate` and `build-script`, and nothing is allowed by name. `cargo xtask check-deps` fails if `allow-build-scripts` is not empty, and fails on a `bypass` entry whose crate has no build script in the graph, so the list cannot hold stale permissions.
- **The checksum is the trust.** A new release whose script has the same bytes passes with no edit. A release whose script changed fails until someone reads the new bytes and records the new checksum.
- **Every entry has a comment naming its tier and what the script does.** The tiers describe what a reviewer must read:
  - **probe**: reads environment variables and prints `cargo:` directives; it may write a file under `OUT_DIR`. No process, no other filesystem access.
  - **compiler**: a probe that also runs the compiler (`RUSTC`, its wrappers, or through a build-dependency such as `autocfg`) on a snippet and reads the answer. It writes only under `OUT_DIR`.
  - **native**: anything else: it compiles or links C, runs other programs, searches the system for libraries, or generates bindings. A native entry also says why aeri needs it and cites the ADR that accepted the dependency.
- **An entry that is only correct under a feature says so.** `required-features` makes the bypass stop applying when that feature is enabled, which turns the check back on for the new behaviour. It was probed on `signal-hook`: naming a feature that is enabled made its bypass stop applying and the run failed with `build-script-not-allowed`; naming `extended-siginfo-raw`, which is not enabled, passes.
- **Tiers are a convention in comments, not machine-checked.** The checksum is the boundary; the tier only tells the reader how much to read.

The rule loosens nothing: the old list allowed any version of a named crate, and this one allows exactly one script per entry.

### Entries

All 27 existing crates move to the new form, and the four new ones are added when the dependency that brings them is added (Step 5 of the library phase), so a stale-entry check never sees a crate that is not yet in the graph.

## Consequences

- **Updating a dependency whose script changed fails CI** until the script is read and its checksum recorded. That is the intended friction; scripts rarely change.
- **A script that did not change costs nothing.** The common case, a patch bump of `libc` or `serde`, needs no edit to `deny.toml`.
- **One reading, in one place.** The comment on each entry replaces prose scattered across ADRs.
- **Dependabot-style or Renovate PRs that change a script show the new checksum in the failing check.**

### Closing the gaps `deny.toml` leaves

`cargo-deny` pins `build.rs` and nothing else the build runs. Three things sit outside it, and `cargo xtask check-deps` covers them from `.config/build-time-code.toml`:

- **Files a script includes.** `target-lexicon` includes three of its own source files, and `clang-sys` loads four from `build/`; `crossbeam-utils` (when added) includes two. A script that reads other files (`include!`, `#[path]`, `mod name;`) must have an `[[included]]` entry listing every one of them, each with its SHA-256. Which files those are comes from the compiler, not from a scan or a hand-written closure: `rustc --emit=dep-info` on the script ([ADR 0035](0035-use-the-ecosystems-tool-where-one-exists.md)). A file the compiler reads but the entry lacks, a file the entry pins but the compiler no longer reads, an entry for a script that reads nothing else, and an entry for a crate with no script all fail.
- **Procedural macros and build-dependencies.** They run code at compile time without a build script. The two lists in the file are known crates, not reviewed ones: a new proc-macro crate or build-dependency fails the check until it is read and listed, and a bump of a listed one does not. This is a tripwire for new arrivals, not an audit.
- **Features that switch on code that was not read.** `libsqlite3-sys`'s bypass has `required-features = ["loadable_extension"]`, because the generator behind that feature was skimmed and not read. Enabling the feature turns the bypass off.

Targets matter as well: `libc` runs `freebsd-version` and `emcc` only for FreeBSD and Emscripten, which aeri does not build. `deny.toml` carries a note at `[graph] targets` that adding a target means reading the scripts it brings in.

### The hashing dependency

`sha2` 0.11.1 with default features off is a new dependency of `xtask`, which ships nowhere. The owner chose it on 2026-11-27 over keeping audited copies of the files and comparing bytes, and over calling `shasum`/`sha256sum`, because a library is the ordinary Rust way to hash and the same code runs on macOS and Linux. Its tree is `cfg-if`, `cpufeatures` (which uses `libc`), `digest`, `block-buffer`, `crypto-common`, `hybrid-array` and `typenum`, all `MIT OR Apache-2.0`; the only build script among them is `libc`'s, already pinned. 0.11.2 was 51 hours old and the seven-day cooldown refused it, so the lock holds 0.11.1.

### Alternatives considered

- **`cargo-vet` 0.10.3**, run in a scratch copy with the nine public audit sources imported: 39 of 165 third-party package versions were covered, 126 stayed exempt, and of the build-script crates 7 of 30 were. For several popular crates only a small delta was missing (`anyhow` 10 lines, `serde` 36), but most had no base to diff from (`fs-err` 3,145 lines, `serde_json` 24,522, `libc` 135,905). An exemption is a by-version "not looked at", so the tool would repeat the weakness this ADR removes across 165 crates, and every bump of an exempt crate would fail until re-exempted. Not adopted. `cargo vet diff` and `cargo vet inspect` remain useful for reading a changed script; that was not tried against this repository.
- **`bypass.allow = [{ path, checksum }]`** in `cargo-deny`, to pin the included files natively: probed, and a wrong checksum on an included `.rs` file passed. The documented checksum check applies to executables it flags, not to ordinary files.
- **Sandboxing build-time code** (Cackle, from memory a Linux-only tool) was not tried.

### What this rule does not cover

- **Reviewing the listed proc-macros and build-dependencies.** Their entries mean "known". None was read in this change.
- **Parts of the scripts not read.** `libc`'s FreeBSD and Emscripten paths, as above. `valuable`, `generator` and `rustversion` have scripts but are not in the graph for the targets in `deny.toml`; `rustversion` and `valuable` also trip the include scan, so they need entries if they ever join it.
- **Not verified:** a build on Linux (the checksums come from `cargo-deny` over the three targets in `deny.toml`, but only the macOS one was compiled here), and that `cargo-deny` computes the checksum the same way on every platform (the two values compared were both from macOS).
- Revisit if scripts change often enough that the friction outweighs the protection.
