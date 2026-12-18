# ADR 0058 — Work is tracked as GitHub issues, with sub-issues and dependencies

- **Status:** Superseded by [ADR 0060](0060-milestones-are-named-for-what-they-deliver-and-the-backlog-is-issues-without-one.md) for milestone names and the backlog; the rest stands
- **Date:** 2026-12-17

## Context

Planning lived in `docs/ROADMAP.md` checklists and a design brief per phase, built on one branch per phase. A checklist cannot say that one item waits on another, cannot nest below one level, and cannot be claimed by one agent session while another works elsewhere. A brief for a whole phase designs every feature before any is built, and a branch per phase merges weeks of work in one pull request. Phase 8 has six features that share foundations (tag writing, a preview and dry run for every change to files), so their order matters.

Checked on 2026-12-17:

- GitHub has sub-issues, and issue dependencies ("blocked by", "blocking", searchable with `is:blocked`) have been generally available since 2025-08-21.
- `gh` 2.106.0 sets both from the command line: `gh issue create --parent N`, `--blocked-by`, `--blocking`.
- `aeriplayer/aeri` is public, has issues and projects enabled, and has no issues yet. The organisation defines the issue types `Task`, `Bug` and `Feature`.
- The local `gh` token has the scopes `repo`, `read:org`, `workflow` and `gist`. GitHub Projects needs `project` in addition.

## Decision

- **GitHub issues hold the work. The repository holds the reasons.** ADRs, design notes and the README's Status section stay in `docs/` and the README. An issue links to the note or ADR it carries out.
- **There are three levels.** A milestone per phase (`Phase 8 — Daily driver`, `Verification spike`, `Phase 9 — Platform integration`), which states a goal and no steps. A `Feature` issue per user-facing capability in a milestone. `Task` sub-issues under it, one pull request each. Defects are `Bug` issues.
- **Design is per feature, when the feature starts.** A feature's first task writes its note in `docs/design/`, and blocks the feature's other tasks. A decision that several features cite is its own task, ending in an ADR, and blocks those features.
- **Order is a dependency, never a list position.** "Blocked by" records that a task needs another's result. The next piece of work is an open, unblocked issue in the current milestone.
- **One task, one short-lived branch from `main`, one pull request into `main`,** which closes the task with `Closes #N`. There is no `develop` branch, and no branch per feature or phase. The main checkout stays on `main`, and each task is worked in its own `git worktree` under `../aeri-worktrees/`, made by `just worktree`, so sessions in parallel never share a working tree. Claude Code's own worktrees (`--worktree`, `EnterWorktree`, subagent isolation) are made by the same recipe, through a `WorktreeCreate` hook in `.claude/settings.json`.
- **Agents may create, edit, label, link and close issues and milestones.** Deleting issues, changing settings, and everything else on GitHub still needs the owner (AGENTS.md rule 8).
- **There is no roadmap file.** A phase's goal is its milestone's description; the README's Status gives the order of phases, and "blocked by" the order of work within and across them. A capability wanted but not scheduled is a `Feature` issue labelled `later`; one ruled out is an issue closed as not planned, so a request for it finds the answer. The README's Status says what is built and what comes next.

## Alternatives

- **Markdown checklists alone.** They cannot hold dependencies or nesting, and two sessions editing one file conflict.
- **A branch per feature or phase, or a `develop` branch (git-flow).** Each delays integration and grows a pull request too large to review or mutation-test. git-flow's `develop` and release branches pay off when several released versions are supported at once. aeri supports one, released by tag from `main`.
- **Beads (`bd`), an issue tracker in the repository built for agents.** It has dependencies and a ready queue, but it now needs a Dolt database, and contributors without the tool cannot see it.
- **Linear or Jira.** Another account and another source of truth, kept in sync with pull requests by an integration.
- **Issues as Markdown files under `docs/`.** Dependencies would be hand-maintained links with no query over them, which is a tracker that has to be rebuilt.

## Consequences

- The plan is outside the repository. It is not versioned with the code, it needs the network, and a clone does not carry it. The README's Status section stays the cold-start summary for that reason.
- Agent sessions write to a public tracker. A wrong or noisy issue is visible to everyone until it is fixed.
- The tree can drift from the notes. Whoever finishes a task closes its issue and updates the note in the same change.
- `main` holds features that are not finished. Before the first release that is harmless. After it, an unfinished feature must not be reachable by users, and that will need its own decision.
- Each task's merge into `main` is the owner's (AGENTS.md rule 8), so there are many more, smaller merges to approve.
- Each worktree has its own `target/`. `just worktree` clones the main checkout's built dependencies copy-on-write (APFS clones; reflinks on Linux, which fall back to a full copy on ext4), leaving out the workspace's own crates and incremental state, which depend on the checkout's path. Measured on 2026-12-17: 23 s to clone, then only the 12 workspace crates rebuild, in 15 s. The main checkout should be rebuilt after each pull, so clones start warm.
- A GitHub Project (a board or roadmap view over the issues) needs the owner to grant the `project` scope. Until then, milestones and issue search are the views.

Revisit when: GitHub drops or limits sub-issues or dependencies, or the project gains contributors whose work does not fit the milestones.
