# ADR 0044 — Settings live in a TOML file the player reads at open

- **Status:** Accepted
- **Date:** 2026-11-29

## Context

`docs/ARCHITECTURE.md` left "Settings storage" open until the first setting existed, and the fallback table of [ADR 0042](0042-formats-use-braces-and-queries-use-search-syntax.md) is the first: a field name stands for a chain of other fields, foobar2000's chains by default, editable and deletable by the user. Every frontend must parse formats and queries against the same table, or one name would mean two things.

Checked on 2026-11-29: `toml` 1.2.1 (`parse`, `serde` and `std` features, which the workspace already uses in `xtask`) reports a message and a byte span for a document it cannot read, and with `#[serde(deny_unknown_fields)]` for a key it does not know. `toml::from_str` is the call used.

## Decision

- **One file, `config.toml`,** in `$XDG_CONFIG_HOME/aeri/`, falling back to `~/.config/aeri/` when that is unset or not an absolute path, on macOS and Linux alike: a file meant to be edited by hand goes where people look for one, and the database, which nobody edits, stays in each platform's data directory. `aeri-cli` resolves the path from the environment, as it resolves the database's, and `--config <path>` overrides it. This phase it holds one table, `[fallbacks]`, from a field name to the list of fields to try.
- **`aeri-player` reads it when it opens,** through `PlayerConfig::settings` (a change to a constructor of the `Player` handle, which `new` now takes in a second argument), and hands the result out as `Player::fallbacks()`. A frontend parses with that table. The player depends on `aeri-script` for it, and on `toml` and `serde`.
- **The file is written once and never again.** When there is none, the player creates the directory and writes the defaults with `create_new`, so a file that appears in between is left as it is. The defaults are written out in full, not merged from code at load, so the file is the whole truth: an entry the user deletes stays deleted, and deleting the file brings the defaults back.
- **A file that cannot be used stops `open`** with an error naming the path and, for text that is not valid, the line and what is wrong: `/path/config.toml:3: …; fix the file, or delete it to get the defaults back`. Unknown keys are errors, so a misspelt `[fallback]` is not silently ignored. An empty name is an error. aeri does not start on a guess.
- **Settings take effect at the next start.** Nothing watches the file.

## Alternatives

- **The settings in the library's database.** One store, but a user could not read or edit it with an editor, and the file is meant to be edited by hand.
- **The defaults in code, the file only for overrides.** Smaller file, but "delete an entry to switch it off" would need a second syntax for "none", and the file would not say what aeri does.
- **Serialising the table with `toml`'s writer.** It would add a feature to the dependency, and could not carry the comments that tell the user how to change the file. The text is written by hand and a property test reads it back.
- **macOS's `~/Library/Application Support/aeri/`.** It is the platform's place for state an application manages, hidden from the Finder and long to type, which is wrong for a file the user edits.
- **`~/.aeri/`.** A dotdir in the home directory is the older convention, and would hold the config beside data that is not meant to be edited or backed up as dotfiles.
- **A file in the music folder.** Settings are the user's, not the library's.

## Consequences

- **A user who edits the file wrongly cannot start aeri until they fix it or delete it.** The error says where. This is the price of never guessing.
- **A new default fallback reaches nobody who already has a file.** The file is not rewritten, so a future version that adds a remapping reaches new installations only. That is a gap to revisit when the table changes.
- **`aeri-player` gains `aeri-script`, `toml` and `serde`,** and its build gains the same proc-macro the workspace already lists.
- **Opening a player is no longer only a database open:** it creates a directory and a file on first run. `Player::with_fake_sink`, for tests, skips the file and uses the defaults.
- Revisit if settings need to change while aeri runs, if a second kind of setting makes one file unwieldy, or if a default fallback has to reach existing users.
