# ADR 0036 — The licence allowlist holds the permissive licences

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

`deny.toml` allowed four licences (MIT, Apache-2.0, Unicode-3.0, Zlib) and took any other as a per-crate exception. An exception costs a line, a comment and a review, and protects nothing when the licence is plainly compatible with shipping `MIT OR Apache-2.0` binaries. Using the ecosystem's crates is the project's stance (pillar 8 of [`ARCHITECTURE.md`](../ARCHITECTURE.md)), and the file watcher the Phase 5 brief expects needs `CC0-1.0` and `ISC`.

## Decision

- **The allowlist** is `0BSD`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD-1-Clause`, `BSD-2-Clause`, `BSD-3-Clause`, `BSL-1.0`, `CC0-1.0`, `ISC`, `MIT`, `MIT-0`, `Unicode-3.0`, `Unlicense` and `Zlib`. Each asks at most that a notice be kept with copies of the code.
- **`unused-allowed-license = "allow"`:** the list says what is welcome, not what is in use today.
- **`MPL-2.0` stays a per-crate exception** (`symphonia`, ADR 0014). It is copyleft at the level of the file, a different kind of obligation from a notice, so it stays visible.
- **Not welcome, and so a failure until the owner agrees:** the GPL, LGPL and AGPL families, SSPL, the OpenSSL licence (an advertising clause), licences with field-of-use or non-commercial terms, and any crate whose licence `cargo-deny` cannot identify.
- **The notices these licences ask for ship with every release** ([`TOOLING.md`](../TOOLING.md#third-party-notices)).

`CC0-1.0` is a public-domain dedication, not an OSI-approved licence, and it says that it grants no patent rights. It is on the list because crates under it (the file watcher among them) are otherwise ordinary.

## Consequences

- A crate under any listed licence needs no ceremony. A crate under another needs the owner's agreement.
- This ADR is not a legal opinion. The list is the permissive set that crates in this ecosystem commonly use.
