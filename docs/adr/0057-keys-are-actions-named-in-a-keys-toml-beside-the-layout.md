# ADR 0057 — Keys are actions named in a `keys.toml` beside the layout

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

The Phase 7 brief (D11, accepted by the owner on 2026-11-29) gives the GUI keyboard shortcuts: space, the arrows with the platform's secondary modifier, and a few more. ADR 0052 chose a TOML file written once for the layout; the player's `config.toml` rejects unknown keys, and key bindings are a frontend's business.

Checked on 2026-11-30 against `gpui-pre` 0.3.14:

- A GPUI action has a stable name (its namespace and type), and `KeyBinding::load` returns an error for a keystroke it cannot read, where `KeyBinding::new` panics.
- A context predicate evaluated against no context is false, so `!Input` matches nothing while no element with a key context is in the focus path. The window therefore needs a context of its own and something focused.
- `gpui-component`'s text input has the key context `Input` and takes a typed space as text unless a binding claims it first.

## Decision

- **Every command a key can do is a GPUI action with a stable id** (`toggle-pause`, `seek-forward`, `focus-search`, …) in `aeri-gui`'s `actions.rs`, one table for the ids and for making them.
- **`keys.toml` sits in the directory of `config.toml`,** written once with the default keys and never written again, as the layout is (ADR 0052). A binding is a `[[binding]]` table with `key`, `action` and `context`. `secondary` stands for cmd on macOS and ctrl elsewhere, in any stroke.
- **Three contexts:** `global`, which is anywhere but a text box (`!Input`), so that a space is typed in the search box and pauses everywhere else; `playlist`, while the playlist view has focus; and `text`, while a text box has focus.
- **`aeri-layout` parses the file** and checks what needs no toolkit: the shape, that each action and context is one the caller names, and that no key is bound twice in a context. `aeri-gui` turns each binding into a GPUI binding, which says whether the key is spelt in a way GPUI reads. Any failure is a window naming the file, line and column, as for the layout.
- **The window is a key context and a focus.** The shell has the context `Aeri` and keeps a focus handle it takes when nothing else holds focus, so `global` bindings have something to be true of.
- **Keys that belong to no widget are handled by the app:** play or pause, next, previous and the volume steps (by `step_volume`, so the CLI and the GUI step alike). Focusing the search box and making a playlist are asked of the widgets that can do them, through a model they observe.

## Alternatives

- **Bindings in code.** The first steps did this; it cannot be changed without a rebuild and cannot say which key does what.
- **Bindings in `config.toml`.** The player reads that file with `deny_unknown_fields`, and the keys are not its business.
- **`global` with no predicate.** A space would then be taken from the text box.

## Consequences

- A key typed in a text box that is also bound in `global` is the text box's; the user cannot reach `global` actions from the search box by key, only by leaving it.
- Chords (`secondary-k secondary-c`) are accepted by the parser and by GPUI but are not used by the defaults and are untested.
- An action added to the table without a default key is bindable by the user but has none until they add one; a test requires a default for every action.
- Revisit when: the layout editor of a later phase wants to write these files, or users want per-widget contexts.

## Currently unverifiable

- **The keys in a real window on macOS and on Linux:** the tests send keystrokes in GPUI's headless window, which does not go through the operating system's input.
