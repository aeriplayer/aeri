---
name: aeri-review
description: aeri's own review checks, for the real-time audio rules, the threads and the invariants in ARCHITECTURE.md. Use alongside /code-review on any change to aeri's Rust code.
---

# aeri review

`/code-review` finds correctness bugs in general. This adds what only aeri's design documents say. Read the task's issue and its feature's issue (`gh issue view`), `docs/ARCHITECTURE.md`, and the rustdoc of the touched crates, then probe the diff and the code around it for:

- every invariant in `ARCHITECTURE.md`, and the rules each touched crate's rustdoc states;
- hidden allocation on the audio path: `format!`, `Vec` growth, a `Drop` that frees, cloning an `Arc` that may be the last;
- a channel that can fill without bound, or a send that panics when the receiver is gone;
- a thread that waits on one above it in the threads graph (invariant 4), such as an event that carries a reply channel;
- a `// SAFETY:` invariant that fails on an early return or a panic;
- anything AGENTS.md house rule 2 puts to the owner, without their agreement recorded in the pull request;
- the issue, the `--help` text, or the rustdoc of a changed design left stale, or the README growing a feature list.

Report each finding with file and line, what is wrong, why it matters, and the fix, most severe first. Do not fix anything unless asked, and never propose weakening a check.
