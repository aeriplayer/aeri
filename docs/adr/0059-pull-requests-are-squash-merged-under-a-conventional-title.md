# ADR 0059 — Pull requests are squash-merged under a Conventional title

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

`main` should have a linear history, signed commits, and Conventional Commit subjects. ADR 0058 makes one task one pull request. Checked on 2026-12-17:

- GitHub's "Rebase and merge" rewrites each commit and cannot sign it, because GitHub does not hold the author's key. Pull request #10 landed 47 commits on `main` this way, and every one is unsigned (`verification.reason: unsigned`).
- The `main-2` ruleset requires signatures and linear history. The repository admin role bypasses it with `bypass_mode: always`, which is how #10's unsigned commits got through.
- A squash merge made on GitHub is committed and signed by GitHub. `astral-sh/uv`'s latest squash commit has the committer `GitHub` and `verified: true`.
- GitHub has no fast-forward merge for pull requests. A commit signed by its author reaches `main` unchanged only if it is pushed there, which skips the pull request.
- The repository allows merge commits, squash and rebase. Squash commits take their title from the commit or the pull request, and their message from the commit messages (`COMMIT_OR_PR_TITLE`, `COMMIT_MESSAGES`).

## Decision

- **Squash is the only merge method.** A pull request becomes one commit on `main`, signed by GitHub, so history is linear and every commit is signed.
- **The pull request's title is the commit's subject, and its description is the commit's body** (`PR_TITLE`, `PR_BODY`). The title is a Conventional Commit, scoped by crate, as AGENTS.md §6 says of subjects. A breaking change is marked with `!` in the title or a `BREAKING CHANGE:` footer in the description. The description ends with `Closes #N`.
- **CI checks the title** with the same `committed` configuration the `commit-msg` hook uses, and the description with the same trailer rules.
- **Commits inside a pull request are working history.** They are still signed and Conventional by the hooks, but only the squash commit is kept.
- **The admin bypass of `main-2` is removed.** A rule that one role always skips does not hold.

## Alternatives

- **Rebase and merge.** It keeps each commit's own subject, but drops every signature.
- **Merge commits.** They keep the authors' signatures and subjects, but history is not linear.
- **Rebase locally, then fast-forward `main` by push.** It keeps every property, but bypasses the pull request, its required checks and its record, and needs push rights to `main`.

## Consequences

- A pull request is one logical change. Two changes that should be reverted separately need two pull requests.
- `main`'s commits are signed by GitHub's key, not the author's. To check them locally, import GitHub's public key (`https://github.com/web-flow.gpg`) into `gpg`.
- A title can be edited after CI has run, so the check runs again whenever the title changes.

Revisit when: GitHub offers fast-forward merges for pull requests, or a release tool needs the commits within a pull request.
