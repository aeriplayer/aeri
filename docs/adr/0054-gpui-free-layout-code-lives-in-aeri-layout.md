# ADR 0054 — GPUI-free layout code lives in `aeri-layout`, and `aeri-gui` builds its own binary

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

The Phase 7 brief (D4 and D10, accepted by the owner on 2026-11-29) splits the interface in two. `xtask`'s coverage floors are per package, so a 100% floor on part of one crate would need an excluded path, which AGENTS rule 3 forbids; a crate draws the line without one. [ADR 0047](0047-gpui-comes-from-gpui-kit-pinned-exactly.md) puts GPUI in `aeri-gui` alone.

## Decision

- **`aeri-layout` holds what needs no GPUI:** the layout tree and its parsing ([ADR 0052](0052-the-layout-is-a-toml-file-read-in-two-passes.md)), and later the columns and grouping, the selection arithmetic, the keymap and how filters and search combine into one query. It depends on `aeri-script`, `aeri-core`, `serde` and `toml`. It takes `aeri-script`'s 100% line floor and the Miri exclusion for the same reason: no `unsafe`, no floating point, and property tests that Miri only slows.
- **`aeri-gui` keeps views,** depends on `aeri-layout`, `aeri-player`, `aeri-script`, `aeri-core` and `gpui-kit`, and is the only crate that names GPUI. It builds its own binary, `aeri-gui`; `aeri` stays the CLI. Phase 8 packages it as `aeri.app`. It is tested with GPUI's test context and left out of Miri, because its code runs over GPUI's foreign calls.
- **`deny.toml` enforces it:** `gpui-kit` has `aeri-gui` as its only wrapper, and the rest of the GPUI set may be named only by `gpui-kit` and each other.
- **CI builds both crates** with the rest of the workspace on every target, with GPUI's system packages installed on Linux.

## Alternatives

- **One crate, with an excluded path for the GPUI-free part.** It costs a suppression.
- **A lower floor for `aeri-gui` as a whole.** It would let untested logic hide in views.
- **The GUI as a mode of the `aeri` binary.** The CLI would then build and link GPUI for every user of it.

## Consequences

- One more crate whose public API is a boundary inside the GUI.
- `aeri-gui` has no coverage floor until its first measurement, when it is set with the owner.
- A toolkit switch costs `aeri-gui` alone (ADR 0011).
- Revisit when: `aeri-layout` grows code that does not belong with the layout, or the GUI is packaged as part of `aeri`.
