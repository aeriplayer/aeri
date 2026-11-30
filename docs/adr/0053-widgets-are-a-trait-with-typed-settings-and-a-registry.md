# ADR 0053 — Widgets are a trait with typed settings and a registry of ids

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

[ADR 0002](0002-compiled-in-extension-points.md) names "the GUI's widget trait" and a registry of string ids. The Phase 7 brief (D3, accepted by the owner on 2026-11-29) adds that a widget's settings are typed, so a bad one is an error at start. A slice cannot hold types, only values, and formats and queries in settings need the player's fallback table to be parsed, which a serde `Deserialize` cannot be given.

## Decision

- **A widget is a type implementing `Widget`:** a GPUI `Render` view with an associated `const ID`, an associated `type Settings`, `fn settings(table, fallbacks) -> Result<Settings, SettingsError>` and `fn new(settings, models, window, cx) -> Self`. `settings` reads the widget's table into its typed settings once, parsing every format and query with the fallback table, so the value `new` receives is already trusted. A helper reads plain settings with serde.
- **The registry is a `static` slice of `WidgetEntry` values.** `WidgetEntry::of::<T>()` turns a type into an id and two function pointers, one that reads settings and one that builds the view, so the layout loads every widget's settings before a window opens. The registry is compiled in.
- **The registry lists ids to the layout parser,** which has no other knowledge of widgets.

## Alternatives

- **A serde-tagged `enum` of widgets.** Shorter, and rejected because ADR 0002 names a trait and a registry for this, and because a closed enum puts every widget's settings type in one crate.
- **A `HashMap` filled at start.** It does the same job and can be forgotten; a `static` slice cannot.
- **`settings: DeserializeOwned` only.** The brief's shape. It cannot parse a format against the fallback table, so a typo would appear when the panel draws.
- **Dynamic plugins.** ADR 0002 rules them out.

## Consequences

- Every widget has two constructors, one fallible at load and one infallible at build.
- The registry's order does not matter; ids must be unique, and a test checks it.
- Revisit when: widgets need to be added without recompiling.
