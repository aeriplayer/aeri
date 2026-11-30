# ADR 0052 — The layout is a TOML file, read in two passes

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

[ADR 0011](0011-gpui-and-layout-as-data.md) makes the window a tree read from a file. The Phase 7 brief (D2, accepted by the owner on 2026-11-29) proposes `layout.toml` beside `config.toml`. The workspace's `toml` 1.2.1 implements TOML 1.1, whose inline tables may span lines, so a tree nests readably; it reports a message and a byte span for text it cannot read, and with `#[serde(deny_unknown_fields)]` for an unknown key ([ADR 0044](0044-settings-live-in-a-toml-file-the-player-reads-at-open.md)). The brief recorded two probes: plain structs report an unknown key at its line, and a serde internally tagged enum reports every error at line 1 and cannot hold `toml::Spanned`.

## Decision

- **One file, `layout.toml`, in the directory of `config.toml`,** written once with the default layout (`create_new`, never overwritten) and never written again by aeri. This phase's splitter drags are not saved. A file that cannot be used is an error naming the file, the line and the key.
- **The window has a size and may have a `title`,** a format the window title is made from while a track plays (`[window] title = "{title} — {artist}"`), parsed like every other format in the file. Without one the title is `[{artist} — ]{title}`.
- **Three kinds of node.** `split` has an `axis` (`row` or `column`), `children` and one relative size per child. `tabs` has `children`, each a page, and one title per child. `widget` has a registry id and that widget's own `settings`, which may be left out.
- **Two passes.** The text is read into plain structs with every table rejecting unknown keys, `kind` a field like any other and each `settings` a `toml::Spanned<toml::Table>`. A pure function then converts them into the typed tree, checking `kind`, the lengths of `sizes` and `titles`, and that each widget id is one the caller knows. Settings are nested and not flattened, because serde cannot reject unknown keys in a flattened table.
- **Everything the file says is checked when it is read:** an unknown id, an unknown key, a wrong `sizes` or `titles` length, and each widget's own settings, including every format and query in them, parsed with the player's fallback table ([ADR 0053](0053-widgets-are-a-trait-with-typed-settings-and-a-registry.md)). Nothing is ignored, so a misspelt setting cannot silently do nothing.
- **A broken file opens a window that shows the error and nothing else,** with the path to fix. aeri does not guess a layout, as it does not guess settings.

## Alternatives

- **A serde internally tagged enum for the nodes.** Probed and rejected by the brief: every error points at line 1.
- **RON.** It nests more naturally, and is one more format and crate beside the TOML the player already reads.
- **JSON or YAML.** No comments, or a larger and less careful grammar.
- **A layout built in code.** ADR 0011 rules out a hard-coded screen.

## Consequences

- A user who edits the file wrongly gets a window with an error until they fix it or delete the file, the same price ADR 0044 accepts for `config.toml`.
- Resizing a splitter in the window is lost at exit, until the layout editor of a later phase writes the file.
- The parser takes the list of widget ids as an argument, so it needs no GPUI and no registry.
- Revisit when: the in-app editor needs to write the file, and with it a printer, a comment-keeping writer and a migration story.

## Currently unverifiable

- That every error the two passes make points at the right line of a file a user writes, beyond the cases in the crate's tests.
