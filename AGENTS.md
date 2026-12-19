# AGENTS.md

How work is done on aeri: for coding agents, and for people, who follow the same rules. Users of aeri start at [`README.md`](README.md).

aeri is a music player for macOS and Linux in the tradition of foobar2000, written in Rust and built mostly by agents working with one maintainer, the owner. It is early: read the Status section of the README before anything else.

## House rules

1. **Verify, don't recall.** Before calling a third-party API or naming a version, read the docs or source for the version in `Cargo.lock`, or the one `cargo add` resolves. Memory of crate APIs is often out of date. Where behaviour matters, probe it, and record what you found.
2. **Follow the issue.** Build what your task's issue and its feature's issue specify; the plan is in their descriptions, never in a file. Do not add features, abstractions, or crates they do not ask for. When code and plan disagree after you have tried it, stop and raise it.
3. **A failing check means the code changes. We do not ignore, and we do not suppress.** No `#[allow]`, `#[expect]`, `cfg_attr(…, ignore)`, lint level, `--no-verify`, `deny.toml` relaxation, mutant exclusion, or excluded path. A check that fails is usually pointing at a better design, so find what it says first. An exception needs the owner's agreement, its reason written in the exception itself, and its narrowest scope.
4. **Report only what ran.** Say what you verified, what you did not run, and what you are unsure of. An unverified claim stated as fact is worse than a gap.
5. **Leave the tree green.** One task per pull request. Sessions end without warning; a passing tree and an honest Status section are how the next session picks up.
6. **Keep comments rare.** Write one only if deleting it would let a reader make a mistake they cannot see coming, in at most two lines ([CONTRIBUTING › Comments](docs/CONTRIBUTING.md#comments)).
7. **No agent attribution.** No `Co-authored-by`, "Generated with", or similar in commits, pull requests, or code. The `squash message` check rejects the common forms in a pull request's title and description.
8. **Ask the owner first** before any of the following. Once a decision is agreed, the pull request's description says what was decided and what it rules out; if it changes an invariant, the same pull request updates [`ARCHITECTURE.md`](docs/ARCHITECTURE.md).
   - weakening a check (rule 3);
   - breaking an invariant in [`ARCHITECTURE.md`](docs/ARCHITECTURE.md);
   - adding a dependency the issue does not name, or a new crate;
   - copying or translating code from another project;
   - writing `unsafe` outside `aeri-audio`, or allocating, locking, logging, or blocking in the real-time audio callback;
   - changing a public trait that crosses a crate boundary (`OutputSink`, `Decoder`, `DspNode`), or an existing method of the `Player` handle;
   - pushing, merging to `main`, rewriting history, tagging a release, or changing anything on GitHub other than issues and milestones.

## Orientation

Run `git status` and `git log -5`, then read:

| Read | Why |
| --- | --- |
| [`README.md`](README.md) › Status | Where the project is |
| Your task's issue, and its feature's issue | What to build, and what is left out |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | The codemap, the threads, and the invariants every change keeps |
| The rustdoc of the crates you touch (`cargo doc --open`) | Each crate's design, and the rules its code keeps |
| [`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md) | How Rust is written here, and which tests each kind of code needs |
| [`docs/TOOLING.md`](docs/TOOLING.md) | The traps in the hooks, CI, and dependency policy |

## The real-time audio callback

The callback is the most constrained code in aeri, and the tooling cannot fully guard it. Inside it there is no allocation or deallocation, no lock, channel, or `OnceLock` initialisation, no I/O or other syscall beyond the audio API's own, no logging, and nothing that can panic: no out-of-bounds indexing, no `unwrap`, no arithmetic that can overflow. Its inputs are the ring's consumer and the atomics described in `aeri-audio`'s `bridge` module.

Test the callback body as a plain function under `nice-assert-no-alloc` (`aeri-audio`'s `no_alloc` module), and run it under Miri. A guard only catches the paths a test reaches.

## Commands

```sh
cargo xtask install-hooks                  # once per clone
cargo xtask install-tools                  # once per clone: every tool in .config/cargo-tools.toml
just check                                 # the gate: both hook stages
just fix <files>                           # format and autofix the given files
just worktree <branch>                     # a task's worktree beside this checkout, dependencies prebuilt
prek run <hook> --stage manual --all-files # coverage, mutants, miri, loom, fuzz (FUZZ_SECONDS)
```

Formatters rewrite files and fail the commit; re-stage and commit again. The `mutants` hook diffs committed history against `origin/main`; to test uncommitted work, run `git diff HEAD > target/mutants.diff && cargo mutants --in-diff target/mutants.diff`. Building on Linux needs PipeWire's headers and libclang (README › Building from source).

## Before you finish

- `just check` passes. If you touched `aeri-audio`, the `loom` and `miri` hooks pass too.
- New behaviour has the tests [`CONTRIBUTING.md`](docs/CONTRIBUTING.md#tests) requires for that kind of code.
- The README's Status section, and the task's issue if it has one, say what is now true.
- Device sinks are checked by listening, which only the owner can do. Say that it is still owed.
- Your report says what you did not run or could not verify.

## Branches and pull requests

One task, one short-lived branch, one pull request into `main`, squash-merged: the title becomes the commit's subject and the description its body. Planned work has an issue: name the branch after it (`42-path-formats`) and close it with `Closes #42`. A fix, chore, or docs change nobody planned needs no issue. A feature lands as a series of tasks, each merged green, so `main` may hold a feature that is not finished yet.

The main checkout stays on `main`, clean and current. Each task gets its own worktree from `just worktree <branch>`, which fast-forwards `main` first; Claude Code's worktrees go through the same recipe. Start a task's session inside its worktree, and remove the worktree once its pull request is merged.

Titles follow Conventional Commits, scoped by crate, imperative, at most 72 characters, typed `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`, `ci`, `chore`, or `revert`:

```text
feat(engine): preload next track 5s before end of current
fix(decode): skip corrupt packets instead of ending the track
```

## Where things are tracked

- **README › Status:** what works now. Update it whenever a task changes what works.
- **[GitHub issues](https://github.com/aeriplayer/aeri/issues):** the work. A `Feature` issue per capability holds its plan; a `Task` sub-issue per planned pull request, ordered by "blocked by". The next piece of work is an open, unblocked task in the current milestone.
- **[Milestones](https://github.com/aeriplayer/aeri/milestones):** named for what each delivers, in the order the README's Status gives. An open issue with no milestone is in the backlog; one ruled out is closed as not planned.
- **[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md):** the invariants. A crate's own design is its rustdoc.
- **A pull request's description:** why the change was made and what it ruled out. Squash merge makes it the commit body, so `git log` is the record of decisions.

## Keeping this file useful

Every session reads this file, so it stays short. A new rule must be non-obvious (someone who knows the code would still get it wrong), have come up more than once, and be specific enough to act on. Rules are traps, not maps: layouts and data flow belong in rustdoc. Propose a rule in your report; the owner decides, and it lands in its own commit with its reason.
