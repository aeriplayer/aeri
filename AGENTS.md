# AGENTS.md

How work is done on aeri, a music player in Rust built mostly by agents working with one maintainer, the owner. The general rules come from the bushido plugin, injected at every session start; these are aeri's own.

## House rules

1. **No suppression, ever, without the owner.** That covers `#[allow]`, `#[expect]`, `cfg_attr(…, ignore)`, `deny.toml` relaxation, and mutant exclusion. A check that fails is usually pointing at a better design, so find what it says first. The one standing exception: a test that calls C is `#[cfg_attr(miri, ignore = "reason")]`, because Miri cannot run it.
2. **Ask the owner first** before breaking an invariant in [`ARCHITECTURE.md`](docs/ARCHITECTURE.md), adding a crate to the workspace, changing a public trait that crosses a crate boundary (`OutputSink`, `Decoder`, `DspNode`) or an existing method of the `Player` handle, or changing anything on GitHub other than issues and milestones. Once agreed, the pull request's description says what was decided and what it rules out; if it changes an invariant, the same pull request updates `ARCHITECTURE.md`.
3. **Device sinks are checked by listening,** which only the owner can do. Say that it still needs doing.
4. **The README stays short.** Update it when what aeri is, how to build it, or how to start it changes. It is not a feature list or a status log, which every branch would edit at once: a command or flag is documented in its `--help`, and progress in the issues. An issue that asks for a README Status line means the old README; skip that line.
5. **American English** in code, docs, issues, and pull requests. The `typos` hook catches spelling, not phrasing.

## Before you start

Read your task's issue and its feature's issue, [`ARCHITECTURE.md`](docs/ARCHITECTURE.md), and the rustdoc of the crates you touch.

## Commands

```sh
cargo xtask install-hooks                  # once per clone
cargo xtask install-tools                  # once per clone: every tool in .config/cargo-tools.toml
just check                                 # the gate: both hook stages
just fix <files>                           # format and autofix the given files
prek run <hook> --stage manual --all-files # coverage, mutants (MUTANTS_SHARD), miri, loom, fuzz (FUZZ_SECONDS)
```

The `mutants` hook diffs committed history against `origin/main`; to test uncommitted work, run `git diff HEAD > target/mutants.diff && cargo mutants --in-diff target/mutants.diff`.

## Tests

`/bushido:test` picks the technique. What it cannot know about aeri:

- The engine is tested against `FakeSink`, and frontends against the real `Player` over it.
- The real-time callback is tested under `aeri-audio`'s `no_alloc` guard. A change to `aeri-audio` also passes the `loom` and `miri` hooks.
- GUI views are tested in GPUI's headless context, over a plain channel, not a live player.
- The tests of a GUI view find what it shows by role and name, and do with keys what they do with the pointer.

## Pull requests

Titles are scoped by crate, such as `fix(decode): skip corrupt packets instead of ending the track`. Every pull request closes an issue, small fixes, chores, and docs included: file one first if there is none, and end the description with `Closes #<issue>`. The `title` check fails without it.
