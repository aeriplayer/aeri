# Tooling

What the configuration files cannot say in a line, and would be "fixed" wrongly without. The reason for any other setting is in the pull request that added it (`git log -S`).

## Hooks and CI

Every check is defined once, in `.pre-commit-config.yaml`, and CI runs those hooks rather than restating them, so a green hook and a green CI cannot disagree. YAML, not `prek.toml`, because Renovate's pre-commit manager reads it.

| Stage | Runs | Where |
| --- | --- | --- |
| `pre-commit` | hygiene, formatting, lints, clippy, dependency policy | every commit; CI `checks` |
| `pre-push` | tests, doctests, rustdoc, feature powerset, `cargo deny` | every push; CI `checks` |
| `commit-msg` | Conventional Commits, forbidden trailers | not installed locally; CI runs it on each pull request's title and description, which the squash merge makes the commit |
| `manual` | coverage, mutants, Miri, `loom`, fuzzing | CI, on pull requests whose changes they cover |

- **Priorities.** Hooks sharing a priority run concurrently, so every fixer has a priority of its own.
- **The `target` group** (clippy, tests, docs, feature powerset) answers differently per platform, because the audio backends are `cfg(target_os)`. CI runs it on all three targets and everything else once.
- **A hook is one command.** Anything with a pipe, a variable or a second step is a `cargo xtask` task, so it is Rust and tested.
- **The `plan` job** skips the build jobs for changes confined to `docs/`, Markdown, `.claude/` and licences. A crate that `include_str!`s a Markdown file makes it code, and the exclusions must then be narrowed. Miri and `loom` run when `aeri-audio`, `aeri-core` or a manifest changes; fuzzing when a parser's crate does.
- **`ci` is the one required check,** with `squash message`. It needs every other job: a job missing from its `needs` is not gated.
- **The cache** is written only by runs on `main`, so a pull request cannot poison it.
- **`justfile`** exists for the Claude Code hooks of the owner's toolkit, which find the gate as `just check` and `just fix`. It holds no logic.

### Hook traps

- **`typos` never writes:** its autocorrect once renamed a dependency's method. A false positive goes in `_typos.toml` as the exact identifier, never a whole word.
- **`coverage`:** a crate with no code fails a 100% floor, so its line is added with its first code.
- **`mutants`** uses nextest's `mutants` profile, which kills a hung test after ten seconds; without it, a mutant that stops an event left every test waiting out its patience.
- **`fuzz`** passes the host triple as `--target`: the prebuilt Linux `cargo-fuzz` is musl and would build for musl, which AddressSanitizer refuses. `fuzz/` is its own workspace, so `fuzz-lock` fails when its lockfile is stale; fix it with `cargo metadata --manifest-path fuzz/Cargo.toml` and commit the result.
- **`loom`** builds into `target/loom`, so the instrumented build does not evict the normal one.
- **`cargo-shear`:** a false positive goes in `[package.metadata.cargo-shear] ignored`, with its reason.
- `check-hooks-apply` is left out: some hooks guard files that do not exist yet. `LICENSE-*` and `THIRD-PARTY-NOTICES.md` are excluded from every hook and stored with `-text`, because their texts carry trailing whitespace and CRLF.

## Dependencies

- **Pinned, then slow.** `Cargo.lock` pins every crate; hooks and actions are pinned by SHA, with the release in a `# frozen:` or `# v` marker that Renovate reads. Cargo's `global-min-publish-age` (`.cargo/config.toml`) refuses versions younger than seven days, for `fuzz/` too. To take a security fix sooner, run that one command with `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow` and say why in the pull request. Cargo does not audit a lockfile that already holds a young version, so a hand-edited `Cargo.lock` is caught only by review.
- **`deny.toml`** checks licences (permissive, with MPL-2.0 per crate by name), advisories for the platforms aeri ships on, sources, and the crate graph as `wrappers` bans. Build scripts are not pinned by hash: no peer project does, and pins nobody reads are not review.
- **`check-deps`** enforces `default-features = false` on every external dependency, which cargo-deny cannot.
- **Renovate** proposes every update as a Conventional Commit after the same cooldown, groups compatible crate bumps, and sends majors one by one. `.config/cargo-tools.toml` and `dist-workspace.toml`'s `cargo-dist-version` have custom managers that match one `name = "version"` per line, so keep those files to that shape. The toolchain is grouped with `rust-version`, so the two stay equal. Renovate runs as a GitHub App installed on the repository.

## Lints

`[workspace.lints]` is the machine half of [`CONTRIBUTING.md`](CONTRIBUTING.md), and CI runs with `-D warnings`. Suppress at one site with `#[expect(lint, reason = "…")]`, which fails once it is stale; `#[allow]` is rejected.

- `missing_const_for_fn` is off: it marks functions incidentally const today, and removing `const` later is breaking.
- `redundant_pub_crate` is off because it contradicts `unreachable_pub`: together they leave an item used by a sibling module with no legal visibility.
- `iter_over_hash_type` is on because `HashMap` order differs between runs; iterate a `BTreeMap` or sort.
- `clippy.toml` bans `std::thread::spawn` and `std::fs`. Clippy reads the nearest `clippy.toml` instead of the root one, so a per-crate file must repeat them.

## Build

- **`dev`** has line tables only, which builds faster (uv measured 20%); set `CARGO_PROFILE_DEV_DEBUG=full` to see variables in a debugger. Dependencies are built at `opt-level = 2`, because unoptimised decoding and DSP stutter.
- **`profiling`** is `release` with symbols and without LTO, for samply and Instruments; benchmarks use it.
- Panics unwind everywhere. Whether release should abort is the owner's open decision.
- `rust-toolchain.toml` pins an exact stable; bump it in its own pull request. `MACOSX_DEPLOYMENT_TARGET` in `.cargo/config.toml` and the macOS runners' version move together.

## Release

`release.yml` is written by hand, not generated, so it can pin actions by SHA and pass zizmor; `allow-dirty = ["ci"]` stops dist comparing it with its template, and the `release plan` job runs `dist plan` instead. The crate is `cargo-dist`, but the binary is `dist`.

`THIRD-PARTY-NOTICES.md` ships in every archive. `cargo xtask notices` regenerates it from `aeri-cli`'s graph for the release targets, offline and byte-reproducible; the release workflow runs `--check` before it plans, so regenerate it in the pull request that changes dependencies.

Secrets:

| Secret | Holds |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64 Developer ID Application `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | Its passphrase |
| `APPLE_SIGNING_IDENTITY` | `Developer ID Application: Name (TEAMID)` |
| `APPLE_NOTARIZATION_USERNAME` | Apple ID email |
| `APPLE_NOTARIZATION_PASSWORD` | App-specific password for `notarytool` |
| `APPLE_TEAM_ID` | Ten-character team identifier |
| `HOMEBREW_TAP_TOKEN` | PAT with `repo` scope on the tap repository |

Not verified: whether `dist build` copies the notices into the archive, and a release run on Linux.
