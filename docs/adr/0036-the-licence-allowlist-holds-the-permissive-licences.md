# ADR 0036 — The licence allowlist holds the permissive licences

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

`deny.toml` allowed four licences (MIT, Apache-2.0, Unicode-3.0, Zlib) and took any other as a per-crate exception. An exception costs a line, a comment and a review, and protects nothing when the licence is plainly compatible with shipping `MIT OR Apache-2.0` binaries: three of the four exceptions that were not `symphonia`'s (`bindgen` BSD-3-Clause, `libloading` ISC, `target-lexicon` Apache-2.0 with the LLVM exception) were of that kind, and the allocation guard added a fourth (BSD-1-Clause, ADR 0035). The Phase 5 brief (D6) already expects `CC0-1.0` and `ISC` for the file watcher. The owner asked on 2026-11-27 whether the list should be wider so that more existing crates can be used without ceremony (ADR 0035: use the ecosystem's tools).

## Decision

- **The allowlist** is `0BSD`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD-1-Clause`, `BSD-2-Clause`, `BSD-3-Clause`, `BSL-1.0`, `CC0-1.0`, `ISC`, `MIT`, `MIT-0`, `Unicode-3.0`, `Unlicense` and `Zlib`. Each asks at most that a notice be kept with copies of the code.
- **`unused-allowed-license = "allow"`.** The list says what is welcome, not what is in use today, so a licence no crate uses yet is not a warning.
- **`MPL-2.0` stays a per-crate exception** (`symphonia`, ADR 0014). It is copyleft at the level of the file: a file under it that is changed must be published under it. aeri does not change those files, but the obligation is a different kind from a notice, so it stays visible.
- **Not welcome, and so a failure until the owner agrees:** the GPL, LGPL and AGPL families, SSPL, the OpenSSL licence (an advertising clause), licences with field-of-use or non-commercial terms, and any crate whose licence `cargo-deny` cannot identify.
- The four per-crate exceptions that the wider list makes redundant are removed.

`CC0-1.0` is a public-domain dedication, not an OSI-approved licence, and it says that it grants no patent rights. It is on the list because crates under it (the Phase 5 file watcher among them) are otherwise ordinary; say so if you would rather it were an exception.

## The notices

These licences, and MIT and Apache-2.0 themselves, ask that their notice travel with the code. Before this ADR nothing did: a release archive held aeri's own `LICENSE-MIT` and `LICENSE-APACHE` and statically linked code from dozens of crates.

- **`cargo-about`** 0.9.3 (pinned in `.config/cargo-tools.toml`; installed like the other tools) reads the dependency graph of `aeri-cli`, the shipped binary, for the three release targets, ignoring build- and dev-dependencies, and renders `about.hbs` into `THIRD-PARTY-NOTICES.md`: 22 licence texts (eight Apache-2.0 variants, twelve MIT variants with their own copyright lines, MPL-2.0 and Unicode-3.0) and the 87 crates under them. `about.toml` accepts the allowlist plus MPL-2.0.
- **`cargo xtask notices`** writes the file; `--check` fails when it is stale. It runs `cargo fetch --locked` first and generates with `--frozen`, so the answer does not depend on the network: online and offline output were identical here, and two runs were byte-identical. A `notices` pre-push hook and the CI `checks` job run the check, so a dependency change that changes the notices fails until the file is regenerated.
- **`dist-workspace.toml`** lists the file under `include`; `dist plan` shows it in all three archives. `dist plan` does not check that the file exists.
- **The file is excluded from every hook**, as `LICENSE-*` is, so it stays byte-for-byte what `cargo about` wrote: licence texts carry trailing whitespace and line endings that the formatters would change, which would make the freshness check fail. This is an excluded path under AGENTS.md rule 3, for the same reason and with the narrowest scope; say so if you would rather it were not.

`aeri-cli` does not depend on `aeri-library` yet, so `rusqlite` and SQLite are not in the file. Step 8 adds them, and the check will fail until the file is regenerated.

## Consequences

- A crate under any listed licence needs no ceremony. A crate under another needs the owner's agreement, as before.
- `deny.toml` is shorter by four exceptions.
- Every release archive now carries the notices for what it contains.
- **Not verified:** a release build (`dist build`), which would show whether the archive step copies the file; a run on Linux; and that the notices are complete for crates that carry no licence file of their own, which `cargo about --fail` would have reported.
