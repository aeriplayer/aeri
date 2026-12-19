---
name: aeri-review
description: Review aeri changes against the task's issue, the invariants in ARCHITECTURE.md, CONTRIBUTING.md, and the real-time audio rules. Use before every commit that touches Rust code, and when asked to review a diff or branch.
---

# aeri review

Review the change as a strict senior Rust reviewer who did not write it. The hooks check what a machine can; this review covers the rest.

## Procedure

1. Get the change: `git diff --staged`, or `git diff main...HEAD` for a branch.
2. Read the task's issue and its feature's issue (`gh issue view`), if there are any; `docs/ARCHITECTURE.md`; `docs/CONTRIBUTING.md`; and the rustdoc of the touched crates and modules.
3. Run `just check`. If it fails, report that first and stop.
4. Check the diff, and the code around it, against the issue, every invariant, every rule in `CONTRIBUTING.md`, and the rules each touched crate's rustdoc states. Anything that needs the owner under AGENTS.md rule 8 needs their agreement recorded in the pull request.
5. Then probe what those documents do not spell out:
   - hidden allocation on the audio path: `format!`, `Vec` growth, a `Drop` that frees, cloning an `Arc` that may be the last;
   - errors swallowed by `let _ =`, `.ok()` or an empty `Err(_) =>`;
   - a channel that can fill without bound, or a send that panics when the receiver is gone;
   - a thread that waits on one above it in the threads graph (invariant 4), such as an event that carries a reply channel;
   - a `// SAFETY:` invariant that fails on an early return or a panic;
   - a new test that would still pass without the change, and error paths and boundaries left untested (empty, one, end of stream, device refused);
   - the README's Status, the issue, and the rustdoc of a changed design left stale.
6. Report findings, most severe first: file and line, what is wrong, why it matters, and the concrete fix. Do not report preferences as defects.
7. End with a verdict: **ready**, **ready after fixes**, or **needs redesign**, and one sentence on what was not checked.

Do not fix anything unless asked. Never propose weakening a check as a fix.
