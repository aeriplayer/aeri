# AGENTS.md

How work is done on aeri. Users of aeri start at [`README.md`](README.md).

aeri is a music player for macOS and Linux in the tradition of foobar2000, written in Rust and built mostly by agents working with one maintainer, the owner. It is early: read the Status section of the README before anything else.

## House rules

The general rules (verify, don't recall; a failing check changes the code; report only what ran; rare comments; follow the issue; leave the tree green; the issue and branch workflow) come from the bushido plugin's principles, injected at every session start. These are aeri's own:

1. **No suppression, ever, without the owner.** That covers `#[allow]`, `#[expect]`, `cfg_attr(…, ignore)`, `deny.toml` relaxation, and mutant exclusion. A check that fails is usually pointing at a better design, so find what it says first.
2. **Ask the owner first** before breaking an invariant in [`ARCHITECTURE.md`](docs/ARCHITECTURE.md), adding a crate to the workspace, changing a public trait that crosses a crate boundary (`OutputSink`, `Decoder`, `DspNode`) or an existing method of the `Player` handle, or changing anything on GitHub other than issues and milestones. Once agreed, the pull request's description says what was decided and what it rules out; if it changes an invariant, the same pull request updates `ARCHITECTURE.md`.
3. **Device sinks are checked by listening,** which only the owner can do. Say that it is still owed.

## Orientation

Run `git status` and `git log -5`, then read:

| Read | Why |
| --- | --- |
| [`README.md`](README.md) › Status | Where the project is |
| Your task's issue, and its feature's issue | What to build, and what is left out |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | The codemap, the threads, and the invariants every change keeps |
| The rustdoc of the crates you touch (`cargo doc --open`) | Each crate's design, and the rules its code keeps |
| [`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md) | aeri's own Rust rules, and which tests each kind of code needs. General Rust judgment is `/bushido:rust` |

A setting that would be "fixed" wrongly carries its reason in a comment beside it; anything longer is in the pull request that made it (`git log -S`).

## Commands

```sh
cargo xtask install-hooks                  # once per clone
cargo xtask install-tools                  # once per clone: every tool in .config/cargo-tools.toml
just check                                 # the gate: both hook stages
just fix <files>                           # format and autofix the given files
just setup-worktree <main checkout>        # run by bushido's worktree hook: clone main's prebuilt dependencies
prek run <hook> --stage manual --all-files # coverage, mutants, miri, loom, fuzz (FUZZ_SECONDS)
```

The `mutants` hook diffs committed history against `origin/main`; to test uncommitted work, run `git diff HEAD > target/mutants.diff && cargo mutants --in-diff target/mutants.diff`. Building on Linux needs PipeWire's headers and libclang (README › Building from source).

## Before you finish

- `just check` passes. If you touched `aeri-audio`, the `loom` and `miri` hooks pass too.
- New behaviour has the tests [`CONTRIBUTING.md`](docs/CONTRIBUTING.md#tests) requires for that kind of code.
- The README's Status section, and the task's issue, say what is now true.

## Branches and pull requests

Titles are scoped by crate:

```text
feat(engine): preload next track 5s before end of current
fix(decode): skip corrupt packets instead of ending the track
```

Every pull request closes an issue, small fixes, chores and docs included: file one first if there is none, and end the description with `Closes #<issue>`. The `title` check fails without it.

A feature lands as a series of tasks, each merged green, so `main` may hold a feature that is not finished yet.

## Where things are tracked

- **README › Status:** what works now.
- **[GitHub issues](https://github.com/aeriplayer/aeri/issues):** the work. Features are `Feature` issues, tasks are `Task` sub-issues and bugs are `Bug` issues.
- **[Milestones](https://github.com/aeriplayer/aeri/milestones):** named for what each delivers, in the order the README's Status gives. The next piece of work is an open, unblocked task in the current milestone. An open issue with no milestone is in the backlog; one ruled out is closed as not planned.
- **[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md):** the invariants. A crate's own design is its rustdoc.
