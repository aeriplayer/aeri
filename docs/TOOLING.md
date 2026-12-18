# Tooling rationale

Why the repository's configuration files are shaped the way they are. The files themselves carry no prose beyond a line where a reader would otherwise "fix" something correct (see [`RUST_STYLE.md` §12](RUST_STYLE.md#12-comments)). Commands are in [`AGENTS.md`](../AGENTS.md#4-commands); which verification each kind of code needs is in
[`TESTING.md`](TESTING.md).

## One definition of "passes checks"

Every check is defined once, in `.pre-commit-config.yaml`. The file is YAML, not `prek.toml`, because Renovate's pre-commit manager reads that format and updates its `# frozen:` pins natively; prek's extensions (priorities, groups, `builtin` hooks, `update`) work in either format. CI runs the same hooks rather than restating their commands, so a green hook and a green CI cannot disagree. CI only decides *where* each group runs:

- **Commit-msg stage:** the message itself (Conventional Commits, forbidden trailers).
- **Pre-commit stage:** fast, on staged files: hygiene, formatting, lints, clippy.
- **Pre-push stage:** slow, whole workspace: tests, docs, feature powerset, dependency policy.
- **Manual stage:** coverage, mutation testing, Miri. Too slow for every push; CI runs them on every pull request.

Hooks that only make sense on a developer machine (signed commits, no commits to `main`) are skipped in CI: CI builds `main` itself, and merge commits created by GitHub are not signed with a contributor key.

One check exists only in CI, because it needs GitHub itself: the release plan (below).

### Priorities

Hooks run in ascending priority; hooks sharing a priority run concurrently. Anything that rewrites files has a priority of its own, because two fixers touching one file at once is undefined. Cargo hooks are serialised as well: they would only queue on the build-directory lock.

### The `target` group

`language = "system"` runs the cargo that `rust-toolchain.toml` selects, so hooks, CI and `cargo build` use one compiler. Hooks in the `target` group (clippy, tests, docs, feature powerset) give different answers per platform because the audio backends are `cfg(target_os)`. CI runs that group on every supported platform and everything else once.

### Pinning and cooldown

Hooks and actions are pinned to commit SHAs, because a tag can be moved and a SHA cannot. Nothing published in the last seven days is adopted, so a compromised release has time to be noticed. Renovate applies that cooldown to the updates it proposes. Cargo applies it to everything else: `[registry] global-min-publish-age = "7 days"` in `.cargo/config.toml` makes the resolver leave out any version younger than that, for the workspace and for `fuzz/`. `cargo add` and `cargo update` therefore pick the newest version that is old enough, transitive crates included, and say which newer one they skipped.

To take a release sooner, for a security fix, run that one command with `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow` and give the reason in the commit message. Cargo does not audit a lockfile that already holds a young version, so a hand-edited `Cargo.lock` is caught by review, not by a check.

Lockfile changes are made with `cargo update --precise <crate>@<version>`, never a bare `cargo update`, so a pull request changes only what it says it changes.

The `# frozen: vX` and `# vX` markers beside SHAs are data: Renovate reads them to know which release a SHA is. `prek update` writes the same format and remains usable by hand.

### What CI runs, and for how long

- **Planning.** A `plan` job compares a pull request with its base. Changes confined to `docs/`, Markdown, `.claude/`, licences and `.rumdl.toml` skip the target matrix, coverage, mutants and Miri; the `checks` job still runs every hook over them. A crate that includes a Markdown file into its rustdoc with `include_str!` makes that file code, and the exclusions must then be narrowed. Pushes to `main` run everything. Skipped jobs count as passing for branch protection.
- **One required check.** The `ci` job needs every other job and passes when each passed or was skipped. It is the check ruleset `main-2` requires, with the `squash message` job, so the ruleset need not name each job. A skipped matrix job reports under its unexpanded name, which no required check could match. A new job is gated only once it is added to `ci`'s `needs`.
- **Timeouts.** Every job has `timeout-minutes`. GitHub's default is six hours. The nextest timeout covers a hung test, not a hung build, a tool download or a Miri run.
- **Retries.** `CARGO_NET_RETRY` and `RUSTUP_MAX_RETRIES` absorb transient registry and toolchain download failures.
- **Cache.** `Swatinem/rust-cache` keeps the registry and compiled dependencies per job kind. Only runs on `main` write it, so a pull request can read the cache but cannot poison it.
- **Concurrency.** A new push cancels the older run for the same pull request. A re-run of an older commit gets its own group, so it cannot cancel the latest one.
- **Benchmarks.** The `benchmarks` job builds `aeri-dsp`'s `divan` benchmarks with the `profiling` profile and runs them under [CodSpeed](https://codspeed.io)'s simulation mode, which counts CPU instructions, so results are stable on shared runners where wall-clock timings are noise. It reports on the pull request through CodSpeed's GitHub app. The repository is public, so CodSpeed authenticates the job with GitHub's OIDC token (`id-token: write`, on this job only) and no secret is stored. The harness is `codspeed-divan-compat`, a dev-dependency of `aeri-dsp` renamed to `divan`; `codspeed`, `codspeed-divan-compat` and `nix` have build scripts, which `deny.toml` names after they were read.
- **Release plan.** When the release inputs change (`dist-workspace.toml`, `release.yml`, manifests, the lockfile, the toolchain), `dist plan` runs, so a broken release configuration fails on the pull request rather than on the first tag.

### Deliberate gaps

- `check-hooks-apply` (prek's meta hook) is omitted: several hooks guard things the repository does not contain yet, such as symlinks.
- `LICENSE-*` files and the generated `THIRD-PARTY-NOTICES.md` are excluded from every hook so they stay byte-for-byte as published or generated.

## The `justfile`

`just check`, `just fix <files>` and `just test` exist for one reader: the Claude Code hooks of bushido, a personal toolkit kept outside this repository. They run a project's `check` after a turn that changed files and its `fix` after each edit, and they find the gate by those names. The recipes carry no logic. `check` runs both prek stages, so it says what [`AGENTS.md`](../AGENTS.md#5-before-you-finish) says; `fix` runs prek on the given files; `test` runs the workspace tests the pre-push hook runs. Nothing else calls them, so removing the file removes nothing from CI or the hooks below. A second task runner is otherwise unwanted: repository logic lives in `xtask` ([ADR 0028](adr/0028-repository-logic-lives-in-xtask.md)).

## Hooks that need explaining

A hook entry is one command. Anything with a pipe, a redirect, a variable or a second command is a `cargo xtask` task, so it is Rust, unit tested, and the same in the hook and in CI: `coverage`, `mutants`, `miri`, `loom`, and `fuzz` ([ADR 0028](adr/0028-repository-logic-lives-in-xtask.md)). Their settings keep the old names (`MUTANTS_BASE`, `FUZZ_SECONDS`).

| Hook | Why it exists in this form |
| --- | --- |
| `typos` | Reports misspellings in prose, comments and identifiers, and never rewrites a file: its default `--write-changes` once "corrected" a dependency's method name and broke the build. A false positive goes in `_typos.toml` as the exact identifier, never a whole word. |
| `cargo-nextest` | One process per test, hung tests killed, no retries (`.config/nextest.toml`). A run that finds no tests fails. |
| `cargo-doctest` | nextest does not run documentation examples. |
| `cargo-hack` | Every feature combination must compile alone, so a gated boundary such as `aeri-audio`'s `test-util` feature cannot rot unnoticed. |
| `coverage` | Runs the tests once, then reports per floor: the workspace, and each pure-logic crate at 100% (`--package`). A crate with no code fails a 100% report, so each crate's line is added with its first code. Excludes `xtask/` and `build.rs`: build automation, not product code. The floor is a tripwire, not a goal ([`TESTING.md`](TESTING.md)). |
| `mutants` | Mutates only the lines that differ from the base branch, then requires the tests to notice every mutation. Excluded mutants are named in `.cargo/mutants.toml` with the reason. Runs nextest's `mutants` profile (`.config/nextest.toml`): the first failing test ends the run, and a test the mutant leaves hung is killed after ten seconds and counts as failing. Without it a mutant that stops an event from arriving left every test waiting its full patience, in waves of as many as the runner has cores, and cargo-mutants reported a timeout. |
| `miri` | `cargo xtask miri`; needs `rustup toolchain install nightly --component miri`. Runs every crate except `xtask`, `aeri-engine`, `aeri-player`, `aeri-cli`, `aeri-library`, `aeri-script`, `aeri-layout` and `aeri-gui`, which have no `unsafe` of their own, so Miri has nothing to find there ([ADR 0029](adr/0029-the-engine-opens-tracks-through-an-opener.md)); the GUI's tests also run GPUI and SQLite, which Miri cannot execute ([ADR 0047](adr/0047-gpui-comes-from-gpui-kit-pinned-exactly.md)). Isolation is off so tests can read the committed fixtures; proptest's regression files are off and its case count is lowered, so property tests run rather than being skipped. Only a test Miri cannot execute opts out, with `#[cfg_attr(miri, ignore = "reason")]`. |
| `loom` | Builds with `--cfg loom` into `target/loom`, so the instrumented build never evicts the normal one from the cache, and runs only the `loom_model` tests, in release mode because `loom` explores every interleaving ([ADR 0018](adr/0018-real-time-verification.md)). |
| `fuzz` | Runs `cargo fuzz` from `fuzz/`, whose own `rust-toolchain.toml` pins the nightly libFuzzer needs (`rustup toolchain install` there once). It passes the host triple as `--target` because the prebuilt Linux `cargo-fuzz` is a musl binary and would otherwise build for musl, which AddressSanitizer refuses. `FUZZ_SECONDS` sets the run length; CI uses 60 on pull requests and 600 daily. `fuzz/` is its own workspace, outside cargo-deny and cargo-shear ([ADR 0015](adr/0015-fuzzing-with-cargo-fuzz.md)), so a dependency added to a crate it uses leaves `fuzz/Cargo.lock` stale; the `fuzz-lock` hook runs `cargo metadata --locked` on it whenever a manifest or lockfile changes, and fails with the lock file it would have written. Fix it with `cargo metadata --manifest-path fuzz/Cargo.toml` and commit the result. |
| `cargo-deny` | Runs at push because it reads the advisory database over the network. |
| `cargo-shear` | Finds unused and misplaced dependencies from source references, across every `cfg` at once, including dev-dependencies, which Cargo's own `unused_dependencies` lint does not check. A false positive goes in `[package.metadata.cargo-shear] ignored` with a reason beside it. |
| `check-deps` | `cargo xtask check-deps`: the dependency rules cargo-deny cannot express (below). |

## Test runner policy

`.config/nextest.toml` encodes three decisions:

- Run everything and report every failure rather than stopping at the first.
- A hung test is a failure, not a stuck terminal. The engine tests join threads; if a join never returns, the timeout ends the run.
- No retries. A test that passes on the second attempt is flaky, and a flaky test is a bug in the test or in the code.

The `ci` profile applies the same rules and keeps output from passing tests out of the log.

## Dependency policy (`deny.toml`)

The mechanical half of the "defensible dependencies" pillar in
[`ARCHITECTURE.md`](ARCHITECTURE.md).

- **Targets** are only the platforms aeri ships on; a Windows-only advisory is not ours to chase.
- **Licences** are the permissive ones in `deny.toml`'s allowlist, compatible with shipping `MIT OR Apache-2.0` binaries; anything else, `MPL-2.0` included, is a per-crate exception ([ADR 0036](adr/0036-the-licence-allowlist-holds-the-permissive-licences.md)). Their notices are generated into `THIRD-PARTY-NOTICES.md` and shipped in every archive.
- **Bans** enforce the crate graph: a listed crate may only be depended on directly by its `wrappers`. Only the engine composes the audio and decode layers. Frontends reach the application through `aeri-player`, the engine's one permitted dependant (ADR 0006).
- **Build scripts** run arbitrary code at compile time, so a crate may have one only if `deny.toml` records the SHA-256 of that script in a `[[bans.build.bypass]]` entry ([ADR 0034](adr/0034-build-scripts-are-trusted-by-the-bytes-we-read.md)). The checksum is the trust: an update whose script has the same bytes passes unchanged, and one whose bytes changed fails until the new script is read. Each entry's comment names its tier (probe, compiler, or native) and says what the script does. `allow-build-scripts` stays empty, and `check-deps` fails on entries that no longer match a crate. What `deny.toml` cannot pin is in `.config/build-time-code.toml`, checked by `check-deps`: the files a build script includes (by SHA-256), and the procedural macros and build-dependencies, which are known by name so that a new one is noticed.
- **Features are explicit.** Every external dependency a workspace crate declares sets `default-features = false` and names the features it uses (`check-deps`). Defaults are the crate author's guess at a typical user; this way nothing is compiled that our code did not ask for, and a new default in an upstream release does not arrive unannounced.
- `publish = false` on every crate keeps them off crates.io (aeri ships as binaries) and lets cargo-deny tell the workspace's own path dependencies from wildcard requirements.

## Lint policy (`Cargo.toml`)

Every rule in `AGENTS.md` that a compiler can check is checked in `[workspace.lints]`, and CI runs with `-D warnings`, so each `warn` is a hard failure. Suppress at one site with `#[expect(lint, reason = "…")]`, never `#[allow]`: `expect` fails once the code stops triggering the lint, so suppressions cannot go stale
([`RUST_STYLE.md` §10](RUST_STYLE.md#10-suppressing-a-lint)).

| Group | Intent |
| --- | --- |
| `unsafe_code`, `unsafe_op_in_unsafe_fn`, `undocumented_unsafe_blocks`, `multiple_unsafe_ops_per_block` | `unsafe` is denied everywhere. `aeri-audio` opts in item by item with `#[expect(unsafe_code, reason = …)]`, never crate-wide (ADR 0016). Every block states its invariant and holds one operation. |
| `missing_docs`, `missing_debug_implementations`, `unreachable_pub`, `unnameable_types` | Public means public API, documented and printable. Anything else is `pub(crate)` or private. |
| `unwrap_used`, `get_unwrap`, `todo`, `unimplemented`, `dbg_macro`, `print_stdout`, `print_stderr` | No panicking shortcuts or stray output outside tests (`clippy.toml` exempts test code). `expect("why this cannot fail")` stays allowed. Logging is `tracing`; binaries opt in to printing where output is the product. |
| `allow_attributes*`, `unfulfilled_lint_expectations` | Suppressions are `#[expect]` with a reason, and a stale one is an error. |
| `clone_on_ref_ptr` | Shared ownership is spelled `Arc::clone(&x)`, so a pointer copy is never mistaken for a deep clone. |
| `lossy_float_literal` | A float literal that cannot be represented exactly is a bug in audio code. |
| `mem_forget`, `error_impl_error`, `tests_outside_test_module`, `mod_module_files`, `unused_trait_names` | Leaking is never the fix; error types are named for what failed; tests live in `tests`; `foo.rs` plus `foo/`, never `foo/mod.rs`; trait-only imports are `use Trait as _`. |
| `exit`, `empty_drop`, `empty_structs_with_brackets`, `rc_buffer`, `rc_mutex`, `rest_pat_in_fully_bound_structs` | No process exit outside `main`'s return, no meaningless `Drop` or `{}` structs, no `Rc` shapes that are almost always a mistake, no `..` that hides a field a reader needs to see. |
| `iter_over_hash_type` | Iterating a `HashMap` gives a different order on every run. Output that a user or a test sees must be deterministic, so iterate a `BTreeMap` or sort first. |

`clippy.toml` bans what a lint cannot express: `std::thread::spawn`, because long-lived threads are named (RUST_STYLE §5), and the `std::fs` functions and types, because file access goes through `fs_err` ([ADR 0012](adr/0012-filesystem-through-fs-err.md)). Each ban's message says what to use instead. Clippy reads the nearest `clippy.toml` *instead of* the root one, not merged with it: a per-crate file must repeat these entries.

`pedantic` and `nursery` sit at priority −1 so the individual levels win. `missing_const_for_fn` is allowed: it fires on functions that are incidentally const-able today but would become breaking changes to un-const later. `redundant_pub_crate` is allowed because it contradicts `unreachable_pub`: inside a private module one rejects `pub(crate)` and the other rejects `pub`, so with both on an item used by a sibling module has no legal visibility. `unreachable_pub` is the one the visibility rule above depends on.

`clippy.toml` sets `too-many-arguments-threshold = 5`: beyond five positional arguments, use a struct.

## Build profiles

| Profile | Settings | Why |
| --- | --- | --- |
| `dev` | `debug = "line-tables-only"` | Backtraces keep file and line; dropping type and variable debug information makes builds markedly faster (uv measured 20%). The cost is that a debugger shows no variable values: set `CARGO_PROFILE_DEV_DEBUG=full` for a debugging session. |
| `dev`, dependencies | `opt-level = 2` for every non-workspace crate | Decoding and DSP run in third-party code. Unoptimised, they can run slower than real time and make a debug build stutter for reasons that are not ours. Dependencies are compiled once and cached, so the cost is a slower first build. Our own code stays unoptimised and debuggable. |
| `release` | `lto = "fat"`, `codegen-units = 1`, `strip = true` | Smallest, fastest binary; the slow link is paid in CI, not in the edit loop. |
| `profiling` | `release` with `debug = "full"`, no strip, no LTO | Real symbols for samply or Instruments without waiting on LTO. Benchmarks build with it. |
| `dist` | inherits `release` | The profile `dist build` uses. |

Panics unwind in every profile. Whether a release build should abort on panic is undecided; it affects how the engine reports a crashed thread and needs an ADR.

## Toolchain

`rust-toolchain.toml` pins an exact stable so CI cannot break on an unrelated release. Bump it in its own commit with every check green. `llvm-tools` is there for `cargo-llvm-cov`.

The minimum macOS version is `MACOSX_DEPLOYMENT_TARGET` in `.cargo/config.toml`, which cargo passes to every compile and link. The macOS CI and release runners are pinned to that same version, so the floor is what gets tested. Raise both together.

## Release workflow

`.github/workflows/release.yml` is maintained by hand rather than generated, as uv's is, so it can pin actions by SHA and pass zizmor. `allow-dirty = ["ci"]` in `dist-workspace.toml` tells dist not to compare it with its own template; the `release plan` CI job runs `dist plan` instead. cargo-dist is installed like every other tool, from `.config/cargo-tools.toml` through the setup action, so its version is pinned in one place and fetched as a prebuilt release. The crate is `cargo-dist` but its binary is `dist`, not a cargo subcommand, so the workflows call `dist plan`, `dist build` and `dist host`. It needs these repository secrets:

| Secret | Holds |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64-encoded Developer ID Application `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | Passphrase for the `.p12` |
| `APPLE_SIGNING_IDENTITY` | `Developer ID Application: Name (TEAMID)` |
| `APPLE_NOTARIZATION_USERNAME` | Apple ID email |
| `APPLE_NOTARIZATION_PASSWORD` | App-specific password for `notarytool` |
| `APPLE_TEAM_ID` | Ten-character team identifier |
| `HOMEBREW_TAP_TOKEN` | GitHub PAT with `repo` scope on the tap repository |

The Sigstore / build-provenance step, when added, needs `id-token: write` and `attestations: write` on the build job and nowhere else.

### Third-party notices

The licences in the allowlist ask that their notice travel with the code, so every release archive carries `THIRD-PARTY-NOTICES.md`. `cargo-about` reads the dependency graph of `aeri-cli`, the shipped binary, for the three release targets (build- and dev-dependencies ignored; `about.toml`) and renders `about.hbs` into it: one section per distinct licence text, with the crates under it.

- **`cargo xtask notices`** writes the file; `--check` fails when the committed file is stale. It runs `cargo fetch --locked` first and generates with `--frozen`, so the result does not depend on the network (online and offline output were identical, and two runs were byte-identical). A pre-push hook and the CI `checks` job run the check, so a dependency change that changes the notices fails until the file is regenerated.
- **`dist-workspace.toml` lists it under `include`;** `dist plan` shows it in all three archives, and does not check that the file exists.
- **The file is excluded from every hook** (as `LICENSE-*` is) and stored byte for byte (`.gitattributes`: `-text`): the licence texts carry trailing whitespace and CRLF line endings that formatters and Git would change, which would make the freshness check fail on another machine.
- `aeri-cli` does not yet depend on `aeri-library`, so `rusqlite` and SQLite are not in the file; adding them makes the check fail until the file is regenerated.
- **Not verified:** `dist build`, which would show whether the archive step copies the file; a run on Linux.

## Pull request messages

Pull requests are squash-merged, so a pull request's title becomes the subject of its commit on `main` and its description the body ([ADR 0059](adr/0059-pull-requests-are-squash-merged-under-a-conventional-title.md)). `pull-request.yml` checks them with the same hooks as a local commit message: `committed` on the title, and the trailer rules on the title and description. It runs again when either is edited. The 100-column line limit is not applied to descriptions, which GitHub shows as Markdown.

## Scheduled audit

A security advisory can be published against a dependency on a day when nobody pushes. `audit.yml` runs the dependency policy daily so that is still noticed.

## Renovate

Keeps every pinned version current, so the project never again sits months behind without anyone deciding that it should. Renovate replaces Dependabot because it can follow pins Dependabot cannot see:

- crates and `Cargo.lock` (lockfile only; manifests keep their ranges);
- GitHub Actions, pinned by SHA with the release in a comment;
- the toolchain in `rust-toolchain.toml`, grouped with `rust-version` in `Cargo.toml` so the two stay equal;
- the prek hook repositories in `.pre-commit-config.yaml`, through its built-in pre-commit manager;
- the cargo tools in `.config/cargo-tools.toml` and the matching `cargo-dist-version` in `dist-workspace.toml`.

The last two have no Renovate manager of their own, so each has a small custom one. Both files are data and nothing else, one `name = "version"` per line, which is what the patterns match.

Every update waits out the seven-day cooldown, refuses a release with no publication timestamp, and arrives as a Conventional Commit (`build(deps): …`, `ci(deps): …`) that passes the same hooks as any other change. Compatible crate updates are grouped into one pull request; majors arrive one by one because each needs reading. Security fixes skip the cooldown. A dependency dashboard issue lists everything pending.

Renovate runs as a GitHub App, which has to be installed on the repository once.

## Editor files

`.editorconfig` gives editors the settings the formatters enforce (UTF-8, LF, final newline, indent widths), so a file is right before a hook rewrites it. `.gitattributes` stores every text file with LF and marks audio fixtures binary, so Git never converts line endings inside a FLAC or MP3.
