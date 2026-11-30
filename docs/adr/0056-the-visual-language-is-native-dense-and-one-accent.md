# ADR 0056 — The visual language is native, dense and one accent

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

`ARCHITECTURE.md` left "GUI visual language" open until the first widgets, so that they are not restyled afterwards. The Phase 7 brief proposes native and dense: foobar2000's density, not a touch interface's. `gpui-component`'s `Theme` is built from a `ThemeConfig` per appearance, with numbers (`font.size`, `radius`) and colours as `#rrggbb[aa]` strings under keys such as `primary.background`; `Theme::change` reloads the registered config, so anything set by hand on the theme after a change is lost. The default configs are 16 px text, a 6 px radius and shadows on.

## Decision

- **One module, `aeri-gui/src/tokens.rs`, holds every value,** and is the only place that names one. Widgets read the constants it exports and the theme's colours, and write no literal size or colour. It installs two `ThemeConfig`s, one per appearance, made by copying `gpui-component`'s defaults and changing only the keys below, so a later theme file overrides in one place.
- **The window follows the system appearance, light or dark,** through `Theme::sync_system_appearance`, again whenever the system changes it. No setting this phase.
- **Type:** the system UI font (`.SystemUIFont`) at 13 px, 11 px for secondary text, the platform's monospace at 12 px. Line height is the theme's.
- **Rows:** one height for every list and table, 22 px, so a playlist, a tree and a filter line up.
- **Spacing:** a 4-point grid, `4, 8, 12, 16, 24` px.
- **Shape:** corner radius 4 px, 6 px for large surfaces; no shadows.
- **One accent colour,** a blue: `#2563eb` in light, `#60a5fa` in dark, with white text on it in light and `#0a0a0a` in dark. It paints the primary button, the focus ring, the selection and the active row and tab, the last three as the accent at 18% (`2e`). Everything else is `gpui-component`'s neutral greys.
- **Each widget step's review checks that it uses the tokens only.**

## Alternatives

- **`gpui-component`'s defaults.** 16 px text and 6 px corners make a roomy interface; a playlist of 50,000 tracks wants fewer pixels per row.
- **Per-widget styling.** Every widget would then be restyled when one changes.
- **A theme file the user edits.** The brief puts user theming out of this phase; the configs above are in the file format it would use, so it is cheap later.
- **The system accent colour.** GPUI offers no way to read it, and a single fixed blue is predictable in a screenshot.

## Consequences

- Denser than most toolkit defaults, which `gpui-component`'s own controls (inputs, buttons) were not designed for; where one looks cramped, the fix is a token, not a local override.
- Light and dark each need their accent checked for contrast on its own background.
- The owner looked at the window in dark on 2026-11-30, and the values were seen in light and dark the same day by running the app in a scratch bundle; the accent and the 22 px rows are first seen in use with the playlist view (Step 6).
- Revisit when: a widget cannot be made to look right at 22 px rows, or user themes are built.

## Currently unverifiable

- The accent and the row height in use: the placeholder window has no selection, no active row and no list. Step 6 shows them first.
- That the window follows a live change of the system appearance; a start in each appearance was seen.
