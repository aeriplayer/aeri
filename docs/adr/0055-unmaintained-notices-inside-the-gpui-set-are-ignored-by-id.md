# ADR 0055 — Unmaintained notices inside the GPUI set are ignored by id

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

`cargo deny check` runs in the push gate at 0.20.2, whose default is to fail on an "unmaintained" RustSec notice for any crate in the graph, direct or transitive. Adding `gpui-kit` ([ADR 0047](0047-gpui-comes-from-gpui-kit-pinned-exactly.md)) brings eight such notices. They are checked on 2026-11-30 against the RustSec database the gate fetched:

| Crate | Notice | Where the notice points |
| --- | --- | --- |
| `chrono` | RUSTSEC-2026-0543 | no replacement named in the gate output |
| `instant` | RUSTSEC-2024-0384 | no safe upgrade |
| `paste` | RUSTSEC-2024-0436 | no longer maintained |
| `rustybuzz` | RUSTSEC-2026-0206 | unmaintained |
| `ttf-parser` | RUSTSEC-2026-0192 | unmaintained |
| `zbus_names` | RUSTSEC-2026-0371 | folded into `zbus` 6 |
| `zvariant` | RUSTSEC-2026-0370 | folded into `zbus` 6 |
| `zvariant_derive` | RUSTSEC-2026-0372 | folded into `zbus` 6 |

None is a vulnerability. Each is reached through `gpui-kit` from `aeri-gui` only (`cargo tree --workspace -i`, every target), and none was in the lockfile before it. aeri cannot upgrade them: `gpui-kit` pins the set. The same `deny.toml` passes under `cargo-deny` 0.22.2, whose default counts an unmaintained notice only on a direct dependency of the workspace; with `unmaintained = "all"` that version reports the same eight.

## Decision

- **`deny.toml` ignores these eight advisory ids,** each in `[advisories] ignore` with a reason that names the crate and says it is reached through `gpui-kit` only. Nothing else in the graph is relaxed: an unmaintained notice on any other crate still fails the gate.
- **Each ignore is revisited when `gpui-kit` is bumped,** the weekly step of ADR 0047. `cargo-deny` warns about an ignore that no longer matches, and that entry is then deleted.
- **A vulnerability advisory in the set is not covered** and fails the gate until it is decided on its own.

## Alternatives

- **`unmaintained = "workspace"`, or moving the hook's `cargo-deny` to 0.22.x.** It would stop the gate from seeing an unmaintained crate anywhere below a direct dependency, including in the tree aeri chooses, for the price of eight notices it cannot act on.
- **Replacing the GPUI set or patching these crates.** The first is ADR 0047's decision; the second would carry a fork of eight crates for notices about maintenance.

## Consequences

- If a notice becomes a vulnerability, the advisory gets a new id and the gate fails again.
- A reader can find every exception to the advisory check in one list, each with its reason.
- Revisit when: a `gpui-kit` release drops or replaces one of the eight, or the gate's `cargo-deny` moves to a version with a different default.
