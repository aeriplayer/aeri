# ADR 0048 — Build-time code from a trusted set is pinned and diffed, not read

- **Status:** Proposed
- **Date:** 2026-11-29

## Context

[ADR 0034](0034-build-scripts-are-trusted-by-the-bytes-we-read.md) trusts a build script by its SHA-256 and lists proc macros and build dependencies by `name@version`, on the premise that each was read. It was written for 27 build scripts in a graph of 165 packages, and ends "Revisit if scripts change often enough that the friction outweighs the protection."

Step 1 of Phase 7 ([ADR 0047](0047-gpui-comes-from-gpui-kit-pinned-exactly.md)) put `gpui-kit` in a spike: 46 build scripts not allowed, 46 proc macros and 15 build dependencies unlisted, and 9 scripts reading files the checksum does not cover, 67 distinct crates. The owner will not read them, and a summary written for the owner by an agent is not evidence that they were read: it states what the code does, not that anyone checked. `cargo-vet` was tried in 0034 and not adopted for the same reason, imported audits covering 39 of 165 versions.

**What a scan shows.** A keyword scan of the 46 scripts at their locked versions (comments dropped; looking for `Command::new`, `cc::`, `bindgen`, `pkg_config`, `fs::write` and similar, `http`, `include!`) sorted them into 8 native (`freetype-sys`, `gpui-pre-apple`, `khronos-egl`, `mac-notification-sys`, `objc-sys`, `wayland-backend`, `wayland-sys`, `yeslogic-fontconfig-sys`), 8 compiler (a `rustc` probe: `crc32fast`, `getrandom`, `heapless`, `paste`, `ref-cast`, `rustversion`, `thiserror`, `zerocopy`) and 30 probe. A regex is triage, not analysis: it flags `network` on `rustversion` and `markup5ever`, probably from URLs in strings, and it cannot see what a script reaches through a build dependency.

**What a diff shows.** The `gpui-pre*` crates, the largest part of the set, were diffed against Zed's source: 17 of 21 are unchanged and four carry marked modifications, all read (ADR 0047).

## Decision

- **A fourth tier, `unread`, beside probe, compiler and native.** Its entry comment says `unread: imported with <root> <version>` and nothing about what the code does. The mechanism is 0034's, unchanged: the script's SHA-256 in `deny.toml`, proc macros and build dependencies as `name@version` and included files by SHA-256 in `.config/build-time-code.toml`. A change is noticed exactly as before; only the claim of having read it is dropped.
- **Only a named root may bring `unread` entries, and only this ADR names one: `gpui-kit`.** A crate reached through it qualifies when the scan puts it in probe or compiler, or when it is a proc macro or build dependency that no other tier covers. A second root needs its own ADR.
- **Read first, as 0034 requires, when:** the scan puts a script in native, or flags it for network use or file writes (here `cbindgen`, `crunchy`, `gpui-kit-assets`, `markup5ever`, `mime_guess`, `rustversion`, `target-features`); the crate is not reached through a named root; or a file the Zed diff finds changed is involved. These are about 15 scripts, read at Step 4.
- **Each `gpui-kit` bump** fails `check-deps` on every new or changed entry. The delta is run through the scan and sorted: new native or flagged code is read, the rest is recorded as `unread` with the new version, and ADR 0047's Zed diff is re-run.
- **The scan is a command, not a procedure in prose.** Step 4's brief adds it to `xtask`, so each bump classifies by the same rules.

## Alternatives

- **Read all 67.** The owner declines, and an agent's summary would be false assurance, which is worse than an honest `unread`.
- **Allow `gpui-kit`'s crates by name,** or `allow-build-scripts`. This trusts every future version of a name; 0034 rejected exactly that.
- **`cargo-vet`.** Imported audits cover a small share of the set and the rest would be exemptions that fail on every bump, as 0034 found.
- **Relax the checks for the workspace,** or exclude the GUI crate. It would drop protection from the existing 230 crates for no gain, and excluding a path breaks AGENTS rule 3.
- **`gpui` from Zed's git with our own widgets.** Considered in ADR 0047: the build-time set shrinks by about a third, GPUI itself stays most of it, and the widgets must be built by hand.

## Consequences

- **A crate in the `unread` tier that is already malicious when pinned gets through.** What remains against it: the seven-day cooldown, the exact pin, the hash that notices any later change, the delta read on each bump, the Zed diff for 21 crates, and 0034's reading for everything outside the set.
- **The owner can no longer read an entry as "someone looked".** `unread` is greppable, so the exposure is countable: about 50 entries at the start, from this root alone.
- **The first pass is mechanical** for the `unread` entries (hash and list) and a real read for about 15 scripts. Each weekly bump costs the delta.
- **0034 stays accepted:** this ADR adds a tier and narrows where it may be used. Its tiers, checksum rule and `required-features` are unchanged.
- Revisit when: a bump's delta is routinely more than a handful of entries, a second root wants the tier, a crate in the tier is found abusing its script, or the scan misses something a read catches.

## Currently unverifiable

- **That the scan finds everything.** It is keywords over source. A script can reach the same effects through a build dependency or an included file; the second is covered by pinning the files, the first by listing build dependencies.
- **The counts on Linux and on the other targets in `deny.toml`.** They come from `cargo deny` over the spike's graph, compiled and scanned on macOS only.
