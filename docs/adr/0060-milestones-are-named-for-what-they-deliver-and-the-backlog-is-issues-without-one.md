# ADR 0060 — Milestones are named for what they deliver, and the backlog is issues without one

- **Status:** Accepted
- **Date:** 2026-12-18

## Context

[ADR 0058](0058-work-is-tracked-as-github-issues-with-sub-issues-and-dependencies.md) moved the plan into GitHub but kept the vocabulary of the roadmap file it replaced: a milestone per numbered phase, and a `later` label for what is wanted but not scheduled. Both duplicate what GitHub already has. A milestone is GitHub's unit of "what ships together", and an open issue with no milestone is, by GitHub's own filter (`no:milestone`), not yet scheduled. Two names for each concept means each must be kept in step with the other.

## Decision

- **There are no phases.** Work is planned in milestones, issues and sub-issues only. A milestone is named for what it delivers (`Daily driver`, `Verification spike`), and one that ends in a release names the version first (`v0.1 — Platform integration`, `v1.0 — The customisable player`). Its description states the goal.
- **The backlog is every open issue without a milestone.** Scheduling an issue means giving it a milestone. There is no label for "later".
- **Order is as in ADR 0058:** "blocked by" between issues, and the README's Status for which milestone comes next.
- **History keeps its words.** Merged ADRs, the closed design briefs (`docs/design/phase-*.md`), and the code that cites those briefs by name are not rewritten.

This supersedes ADR 0058's milestone-per-phase naming and its `later` label. The rest of ADR 0058 stands.

## Alternatives

- **Keep phases as milestone names.** A number adds an order the milestones do not need: "blocked by" and the README already give it, and a renumbering would touch every place a phase is named.
- **Keep a `later` label.** It says what a missing milestone already says, and an issue could carry both a milestone and the label at once.
- **Rename the closed briefs and their citations.** It churns history for no reader's benefit, and breaks links in merged ADRs and closed issues.

## Consequences

- An issue filed without a milestone lands in the backlog, which is the right default.
- The older documents still say "Phase 7". A reader meets it only in history, where it names a brief.

Revisit when: aeri supports more than one released version at once, and milestones need to name release lines.
