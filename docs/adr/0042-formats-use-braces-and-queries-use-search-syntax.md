# ADR 0042 — Formats use braces and queries use search syntax, in one hand-written language

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

[ADR 0010](0010-one-script-language.md) decided that one language formats tracks and queries them, in its own crate, and that its syntax follows foobar2000's. This ADR keeps the first two decisions and replaces the third, now that the syntax has to be written down.

Four forces bear on it:

- **foobar2000's syntax is two languages.** Title formatting is `%field%` and `$function()`. Queries are a separate keyword grammar (`artist HAS x AND rating GREATER 3 SORT BY %date%`) that reaches into title formatting through `%…%` and quotes. A field is spelled differently in each.
- **Its field names hide fallbacks.** `%artist%` is the first present of artist, album artist, composer and performer, and `%title%` falls back to the file name. A query or a sort inherits that chain without saying so.
- **Nothing off the shelf does this.** `titleformat-rs` 0.2.0 has five stars on GitHub, and `titlefmt` 0.4.0 was last published in 2019. General embedded languages (`rhai`, `mlua`, `rune`, `starlark`) can loop forever on one row, are verbose for a one-line column, and make every missing tag the author's problem. `mlua` also brings C. `minijinja` has no query form and takes three tags for a conditional section. `cel` is safe, but it is programmer syntax and not a search box.
- **The owner's library has names that plain case folding misses.** That is decided by [ADR 0043](0043-text-is-compared-by-a-folded-key.md), and this ADR only assumes it: text the language compares is compared by a folded key.

Checked on 2026-11-28 and recorded in [the phase 6 brief](../design/phase-6-scripting.md#what-this-brief-verified): foobar2000's Title Formatting Reference (Hydrogenaudio wiki, revision of 2024-11-19) and Query syntax page (revision of 2018-09-02, which may predate newer releases), and fooyin's published scripting, search and autoplaylist pages. No fooyin code was read. foobar2000's own documentation was not.

## Decision

**What stands from ADR 0010.** `aeri-script` is a crate that depends only on `aeri-core`. It does no I/O, holds no global state, and never panics on any input. A script is parsed once into a tree and evaluated many times. Both forms share one lexer family, one field model ([ADR 0031](0031-track-metadata-shape-names-and-schema.md)) and one function library. Property tests and a fuzz target land before another crate uses it.

**What replaces ADR 0010's syntax decision.**

- **A format uses braces.** Text is literal. `{…}` holds an expression in which a field is a bare name. `[…]` is foobar2000's conditional section: it renders only when every `{…}` directly inside it is present. Functions are `name(args)`, with no `$`. `a ?? b` is `a` when `a` is present, else `b`. `{{` and `}}` write a literal brace anywhere. `[[` and `]]` write a literal bracket outside every section; inside one a bracket always nests, and a literal bracket is a string, `{"]"}`. Doubling brackets everywhere would make `[[{a}]]` ambiguous between a literal and a nested section.
- **A query uses search-box syntax.** Bare words, `field:value`, `field:=value`, `field:>n`, `field:a..b`, `-` to negate, `OR`, parentheses, `has:field`, and the directives `sort:field`, `sort:-field` and `limit:n`. Keywords are upper case where a word could be confused with one (`OR`). Field names are the same bare names formats use, and a key may be a format expression in braces.
- **The grammar is the contract.** The formats and queries users write are a compatibility surface from the first release. The grammar and the function and property tables are in [`SCRIPTING.md`](../SCRIPTING.md), which is the specification as well as the user's reference. A change to what they accept or mean is a new ADR.
- **A field is its tag, or the fallback table says otherwise.** A table in the user's `config.toml` maps a field name to the fields to try when it is missing. A new settings file is written with foobar2000's remappings, and the user edits or deletes any of them. A bare name applies its chain wherever it appears: formats, query keys, sorts and facets. `raw(field)` is exactly the tag. Chains are flat, so they cannot loop. The table and the settings file get their own ADR when they are built (phase 6 brief, Step 9).
- **Parsing takes the fallback table as an argument**, and not through `FromStr`. What `{artist}` means depends on the table, and `FromStr` takes text alone. Until the table exists (phase 6 brief, Step 8) a format parses with `FromStr`, and the step that adds the table replaces it. No wrapper type carries the table: it would hold one value, and a reference does the same job.
- **Names resolve at parse time.** An unknown function, or the wrong number of arguments to a known one, is a `ParseError` with a byte span, and never text in the output. Fields resolve to a property enum or a `FieldName` and functions to a closed enum, so evaluation does no string dispatch.
- **The parser is hand-written recursive descent**, one lexer per form, with a bounded nesting depth. Errors carry byte spans on `char` boundaries so that a search box can underline them.
- **Numbers are whole numbers.** Text converts through its leading integer (`1995-03-01` is 1995, `3/12` is 3), and text without one is not a number. Arithmetic saturates and division by zero is missing, so no input can panic.
- **Sorting is natural.** Runs of digits compare as numbers, and a missing key sorts last in both directions. Ties keep the snapshot's order.

**Deliberate differences from foobar2000**, so that a user who knows it is not surprised:

| foobar2000 | aeri | Why |
| --- | --- | --- |
| `%field%`, `$func()` | `{field}`, `func()` | One delimiter for a field, and none for a call |
| Fields silently remap | A fallback table the user owns; `raw()` bypasses it | One meaning per name, and no hidden chain behind a sort |
| `$put`, `$get` variables | None | `??` and nesting cover what they are used for |
| `$rand()` | None | A format is a pure function of a track |
| An error is printed into the output | An error is a `ParseError` | A column that shows an error is a column nobody reads |
| `x HAS a AND y IS b` | `x:a y:=b` | Familiar in a search box |
| `ALL` | The empty query | |
| `$strcmp` for case-sensitive match | Not offered | Matching is by folded key |
| `ALBUM ARTIST`, `%year%` | `ALBUMARTIST`, `year(date)` | ADR 0031 |
| Relative-time operators | Not in this phase | They need play statistics |

## Alternatives

- **foobar2000's syntax, as ADR 0010 said.** Familiar to its users and nothing to design, but it is two languages, its keywords need upper case in a search box, and `%field%` costs two delimiters for the commonest token.
- **An embedded language (`rhai` and the like).** No parser to write or fuzz, but a column that can loop, no search-box syntax, and every missing tag is handled by the author. The sandboxing needed to make it safe costs about what the parser does.
- **`minijinja` for formats and our own parser for queries.** Two languages again, which is what ADR 0010 set out to avoid.
- **A parser combinator crate (`winnow` 1.0.5).** Less cursor code, but a format's lexer switches between literal text and expressions, and both forms report errors as spans, and fitting that onto a combinator crate costs about what writing it by hand does. It would also be a new dependency.
- **`$name` for fields**, as in shells. Shorter, but `$artist(live)` and `${title}s` are ambiguous without a second form.
- **Fallbacks written into the field names by default.** Simpler, and the same hidden behaviour as foobar2000's. Rejected for the table.

## Consequences

- aeri writes and owns a language. Its grammar is the largest piece of pure logic in the project, and it is a compatibility surface from the first release.
- A foobar2000 user's scripts do not run unchanged. `SCRIPTING.md` carries a translation table for the common idioms, and importing foobar2000 scripts is not planned.
- A bare field name is not self-explanatory: what `{artist}` shows depends on the settings file. `raw()` is the escape, and the file is the whole truth.
- Evaluation speed bounds library search (ADR 0008): the budgets are in the phase 6 brief, D8. Measured on 2026-11-29 at 100,000 tracks, one thread, they hold with room (table in [`TESTING.md`](../TESTING.md#search-at-100000-tracks)): a three-term query takes about 31 ms of 50, rendering a two-field format for every track 6 ms of 50, and a sort by a format 12 ms of 150.
- Both forms are fuzzed, so a nesting bound has to exist in every recursive rule.
- Revisit if users routinely need foobar2000 syntax, if the budgets fail, or if a query needs what the grammar cannot say without a second spelling.

## Currently unverifiable

- foobar2000's behaviour beyond its published pages, including how a plain `%field%` displays several values. The reference does not say, and aeri joins values with `", "` as `$meta` does.
- The fuzz target ran for minutes, not hours, and the benchmark generates ASCII-heavy names with a quarter of the artists accented. A library that is mostly non-ASCII will search slower, because ICU folds it at load and per match for the path.
