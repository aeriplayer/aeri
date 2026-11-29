# ADR 0046 — A section missing from `config.toml` takes its defaults; a section present is the whole truth

- **Status:** Accepted
- **Date:** 2026-11-29

## Context

[ADR 0044](0044-settings-live-in-a-toml-file-the-player-reads-at-open.md) writes `config.toml` once, with every default spelled out, and never again, so the file is the whole truth: an entry the user deletes stays deleted. It does not say what a section means when the file has none. That happens as soon as a later phase adds a section, because every file written by an older aeri lacks it.

Checked on 2026-11-29: `aeri-player`'s `File` marks `fallbacks` `#[serde(default)]`, and `Fallbacks::default()` is the empty table, "every name its own tag and nothing else" (`aeri-script/src/fallbacks.rs`). Today a file without `[fallbacks]` therefore silently turns off every remapping that ADR 0044 wrote as defaults. The code does not yet follow the rule below.

## Decision

- **A section absent from the file takes that section's defaults**, the same ones a new file is written with.
- **A section present is the whole truth.** Within it ADR 0044 stands: an entry deleted stays deleted, and `[fallbacks]` with no entries means none.
- A section's defaults live in one place in code, and the text written to a new file is built from it, so the two cannot drift.
- The first section added after this one is written with this rule; `[fallbacks]` is brought in line in a `fix(player)` commit of its own, test first.

## Alternatives

- **A missing section means empty**, today's behaviour. An upgrade would quietly strip behaviour the user never chose to remove.
- **Merge defaults into every section at load.** An entry the user deleted would come back, breaking ADR 0044.
- **Rewrite the file on upgrade.** aeri would edit a file the user owns, and could clobber comments and edits.

## Consequences

- To switch a whole section off, the user writes it empty: absence cannot say "none".
- A new section's defaults reach existing users without touching their file, at the cost that the file no longer lists everything in force.
- Refines ADR 0044 and does not supersede it.

Revisit when: a section needs per-entry defaults that merge, or settings can change while aeri runs.
