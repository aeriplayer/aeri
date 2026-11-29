# ADR 0047 — GPUI comes from `gpui-kit`, pinned exactly and kept current

- **Status:** Proposed
- **Date:** 2026-11-29

## Context

[ADR 0011](0011-gpui-and-layout-as-data.md) chose GPUI and required it to be verified before any screen. The Phase 7 brief (D1) proposed `gpui-kit` as the one dependency. Step 1 built a throwaway crate on `spike/gpui`, never merged, with `gpui-kit` `=0.11.0` (`default-features = false`, features `component`, `assets`, `x11`; `test-support` in dev-dependencies), on macOS 15 with rustc 1.100.0. `gpui-kit` 0.11.0 and `gpui-pre` 0.3.14 were younger than the seven-day cooldown, so the spike resolved them with the cooldown off in one shell only; `.cargo/config.toml` was not touched.

**It builds, and it fails our dependency policy.**

- The lockfile grows from 230 to 906 crates. A clean release build takes 2 min 30 s; a binary that only starts GPUI is 4.3 MB, a floor, since the linker dropped what was unused.
- `cargo deny check`: advisories and sources pass. Licences fail on two MPL-2.0 crates: `cbindgen`, a build dependency of `gpui-pre-apple` that is not linked, and `option-ext`, reached through `dirs-sys`, which is linked. 46 build scripts are not allowed, and two pinned checksums no longer match (`getrandom` 0.3.4, `thiserror` 1.0.69). 42 crates appear in two or more versions.
- `cargo xtask check-deps` finds 46 proc macros and 15 build dependencies missing from `.config/build-time-code.toml`, and 9 build scripts that read files `deny.toml`'s checksum does not cover (`xcb` reads 15). `gpui-fast` and `gpui-fast-apple` are among them although D1 keeps that feature off.
- None of this depends on age: the same lockfile fails after the cooldown passes.

**What GPUI does, measured on the owner's Mac, release build.**

- A `DataTable` over 50,000 synthetic tracks, five columns each rendered by `aeri_script::Format::render_into`, draws headless in p50 0.95 ms, p99 1.06 ms, max 1.18 ms after a 100-row jump. This is CPU-side layout and paint; GPU time and real text shaping are not shown.
- Typing into a live filter ran `aeri_script::search` in 26 to 33 ms per query over 50,000 tracks, and refreshing the table took under 0.4 ms, on the UI thread, repaint excluded.
- In a real window, frame intervals were a flat 33.3 ms with the table and with an empty `div`, so that run says nothing about the table.
- The brief's layout file, parsed with `serde` and `toml`, drew as nested resizable splits and tabs without a panic. No one has looked at it.
- `#[gpui_kit::test]` runs the table headless under `cargo test` with no window server. A test module must not `use super::*` over `gpui_kit::*`: its `test` shadows the attribute and the macro hits the recursion limit.
- The brief's `Application::new()` does not exist; the entry point is `gpui_kit::application()`.

## Decision

- **`aeri-gui` depends on `gpui-kit` alone, from crates.io, at an exact `=` version,** with `default-features = false` and `component`, `assets`, `x11`, and `test-support` as a dev-dependency. It is the one crate allowed to name it.
- **Each `gpui-kit` release is taken once it clears the cooldown,** at the latest when a step that touches `aeri-gui` begins, in a `build(gui)` commit of its own with the full gate. A weekly pin keeps each upgrade small.
- **The policy is met, not relaxed,** in Step 4's commit that adds the dependency: each proc macro, build dependency and build script is read and listed, each extra file pinned, each duplicate accepted by name. A crate that cannot be read is a reason to stop and raise it.
- **MPL-2.0 enters as two per-crate exceptions,** `cbindgen` and `option-ext`, each with its reason, not as an allowlist entry for the licence ([ADR 0036](0036-the-licence-allowlist-holds-the-permissive-licences.md)). It is file-level copyleft and aeri modifies neither crate. This needs the owner's agreement (AGENTS rule 3).

## Alternatives

- **`gpui` 0.2.2 from crates.io:** last published 2025-10-22, no AccessKit, no components.
- **`gpui` from Zed's git at a pinned revision:** needs an `allow-git` exception in `deny.toml` and leaves the text input, slider, splitters, tabs and table to be hand-built. The spike does not show these cheaper.
- **`gpui-component` and `gpui-pre` listed by hand:** two versions to keep matched, which `gpui-kit` pins together.
- **Another toolkit** (`iced`, `slint`, `egui`, `floem`, `xilem`): none was evaluated, and ADR 0011 chose GPUI for virtualised text tables, which this spike supports.

## Consequences

- **One publisher** (`huacnlee`) provides `gpui-kit`, `gpui-pre` and `gpui-component`, on top of Zed.
- **A one-off review** of about 55 build-time crates in Step 4, then a smaller one with each weekly pin, since every new proc macro or build script needs the same reading. This is the largest cost, and it falls on the owner's review time.
- 676 more crates to vet and keep patched, 42 duplicate versions, and a slower clean build.
- Search runs on the UI thread in the spike; D8 moves it to the background executor, and the budget is re-measured there.
- Revisit when: a `gpui-kit` release stops the weekly cadence, a pin cannot clear the policy, or a budget is missed on the real window.

## Currently unverifiable

- **Frame times in a real window.** The spike's loop is capped at 33.3 ms by its own cadence. A drag-scroll measured with GPUI's frame timing or Instruments settles it.
- **The splitter layout on screen.** The owner runs the spike with `SPIKE_HOLD=1`.
- **VoiceOver announcing a row.** Only the owner can hear it; GPUI's debug accessibility tree was empty in the headless test.
- **Linux builds.** The six `apt` packages added to the spike's setup action (`libwayland-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libfontconfig-dev`, `libfreetype-dev`) are inferred from the `-sys` crates; a CI run on both Linux jobs settles it, and needs the owner's yes to push.
