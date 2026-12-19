# ADR 0060 — The plan lives in issues and milestones, not in the repository

- **Status:** Accepted
- **Date:** 2026-12-18

## Context

[ADR 0058](0058-work-is-tracked-as-github-issues-with-sub-issues-and-dependencies.md) moved the work into GitHub issues but kept the plan half in the repository: milestones named after numbered phases, a `later` label, and a design note in `docs/design/` per feature that its issues pointed to. An issue that says "planned in a file" is two places to read and two to keep in step, and the file drifts once the issue moves on. GitHub already has a place for each part: a milestone for what ships together, an issue's description for what it does and when it is done, sub-issues for its steps, and `no:milestone` for what is not yet scheduled.

## Decision

- **An issue holds its own plan.** Its description says what it does, what it leaves out, and when it is done. It cites ADRs for reasons; it never points to a file for its plan.
- **A feature's design is its `Feature` issue's description.** It is refined there, with each step a sub-issue, one pull request each, before the first step starts. Refining it is not a task of its own: a `Task` is one pull request, and editing an issue makes none. A decision that later work cites is its own task, ending in an ADR in `docs/adr/`.
- **There are no phases.** Milestones are named for what they deliver (`Features`, `Verification spike`). One that ends in a release names the version first (`v1.0 — Platform integration`). Its description states the goal.
- **The backlog is every open issue without a milestone.** Scheduling an issue means giving it a milestone. There is no label for "later".
- **Order is as in ADR 0058:** "blocked by" between issues, and the README's Status for which milestone comes next.
- **History keeps its words.** Merged ADRs, the closed briefs in `docs/design/`, and the code that cites those briefs by name are not rewritten.

This supersedes ADR 0058's milestone-per-phase naming, its `later` label, and its design note per feature. The rest of ADR 0058 stands.

## Alternatives

- **A design note per feature in `docs/design/`, as ADR 0058 had it.** Reviewed in pull requests, but the issue and the note each describe the feature, and the note is stale as soon as a step is re-scoped on GitHub.
- **A design task per feature that writes the plan into the issue.** It would be a `Task` with no pull request, and it only delays the steps it blocks.
- **Phases as milestone names.** The number adds an order that "blocked by" and the README already give, and renumbering touches every place a phase is named.
- **A `later` label.** It says what a missing milestone already says, and an issue could carry both at once.
- **Rewriting the closed briefs and their citations.** Churns history for no reader, and breaks links in merged ADRs and closed issues.

## Consequences

- A plan's history is the issue's edit history, not `git log`. A change to a plan is not reviewed in a pull request; the owner reads it on GitHub.
- The plan is readable only with GitHub access. The reasons, in the ADRs, stay in the repository.
- An issue filed without a milestone lands in the backlog, which is the right default.

Revisit when: aeri supports more than one released version at once, or a plan needs review in a pull request before work starts.
