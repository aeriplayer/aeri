# Design brief — Phase 6: scripting

This is the specification for giving aeri its script language. The language has two forms over one field model. A **format** turns a track into text, for the CLI's progress line now and for playlist columns, grouping and the status bar later. A **query** picks and orders tracks, for search, library filters and autoplaylists. The brief is written to be executed step by step. Where it gives a type or a grammar, build that shape. Where code and brief disagree after you have tried it, stop and raise it (see "When to stop and ask").

Read first: [`ARCHITECTURE.md`](../ARCHITECTURE.md) › Scripting and Library, [`RUST_STYLE.md`](../RUST_STYLE.md), [`TESTING.md`](../TESTING.md), ADRs
[0002](../adr/0002-compiled-in-extension-points.md),
[0006](../adr/0006-frontends-use-the-player-handle.md),
[0008](../adr/0008-library-sqlite-and-in-memory-store.md),
[0010](../adr/0010-one-script-language.md),
[0023](../adr/0023-engine-events-and-dsp-chain.md),
[0030](../adr/0030-aeri-changes-nothing-it-was-not-told-to.md),
[0031](../adr/0031-track-metadata-shape-names-and-schema.md),
[0040](../adr/0040-the-player-owns-the-library-and-is-opened-from-a-config.md),
[0041](../adr/0041-the-players-state-is-stored-as-edits-and-restored-stopped.md).

## Outcome

```bash
cargo run -p aeri-cli -- search 'radiohead -live date:1995..2000 sort:date'
cargo run -p aeri-cli -- search 'genre:ambient' --format '{num(tracknumber, 2)}. [{artist} — ]{title}'
cargo run -p aeri-cli -- search 'dodheimsgard'
cargo run -p aeri-cli -- autoplaylist 'Recent ambient' 'genre:ambient date:>2015 sort:-date limit:100'
cargo run -p aeri-cli -- play --format '{artist} — {title} ({length})'
```

The first prints every matching library track, one per line, in the default format. The second prints the same matches in a format given on the command line. The third finds `Dødheimsgard`: matching ignores case, accents and letter variants. The fourth creates a playlist whose entries are the query's result, makes it active, and keeps it current as the library changes. The fifth plays the restored session and shows the progress line in the given format. A malformed query or format is reported with a caret under the offending text, and the command exits non-zero.

Every step lands with its tests. `just check` stays green.

## Rules for this work

- **Signatures here are shapes, not gospel.** None of the code in this brief has been compiled. If the compiler or clippy objects, fix the signature in the idiomatic direction and keep the intent.
- **The grammar is the contract.** The formats and queries users write are a compatibility surface from the first release (ADR 0010). Any change to what the grammar below accepts or means is a question for the owner, even when it looks like a fix.
- **Add each dependency with the first line of code that uses it.** The only new external crates this brief names are in D6 and D11. `aeri-script` itself is `std` plus `thiserror`. Its tests use `proptest`, its benchmark `divan`, and its fuzz target `cargo-fuzz`, all of which are already in use. Check each new crate against `deny.toml`, Cargo's seven-day cooldown, and its build script when it is added (ADR 0034). Anything else is a question for the owner.
- **ADR first.** Step 1 (the language), Step 2 (folded keys: new dependencies in `aeri-core`, a change to `Tags`), Step 9 (settings storage) and Step 10 (autoplaylists: a new channel, a dependency-rule change, a migration) each need an ADR ([`adr/README.md`](../adr/README.md)).
- **One step per commit**, on the `phase-6` branch.

## Decisions

D1 to D6 and D11 were agreed with the owner on 2026-11-28. D7 to D10 were proposed by this brief and accepted by the owner on 2026-11-29, D9 as built: the library's event follows any job that published a snapshot, not only a scan (ADR 0045). Step 1's ADR records D1 to D5, Step 2's records D6, and Step 9's records D11.

| | Question | Decision | Applies in |
| --- | --- | --- | --- |
| D1 | Write a language, or embed one? | **Write one, in `aeri-script` (ADR 0010).** No maintained Rust crate implements a tag-formatting language: `titleformat-rs` 0.2.0 has five stars, and `titlefmt` 0.4.0 was last published in 2019. General embedded languages (`rhai` 1.27, `mlua` 0.12, `rune`, `starlark`) are Turing-complete, so a column could loop forever on one row. They are verbose for a one-line format and need explicit handling of missing tags. `mlua` also brings C. Templates (`minijinja` 3.1) are mature but have no query form, and a conditional section takes three tags. The Common Expression Language (`cel` 0.16) is safe but programmer syntax, not a search box. | Step 1 |
| D2 | How formats refer to fields | **Braces, not percent signs.** Text is literal. `{…}` holds an expression in which a field is a bare name, as in Rust's `format!` and Python's f-strings. foobar2000's `[…]` conditional section is kept, because it is the best device there is for sparse tags. Functions are called as `name(args)`, without foobar2000's `$`. | Steps 1, 3–5 |
| D3 | Do fields fall back to other fields (foobar2000's remapping)? | **Yes, by a table the user owns.** The settings file (D11) holds a fallback table, written on first run with foobar2000's remappings: `artist` → `albumartist`, `composer`, `performer`; `albumartist` → `artist`, `composer`, `performer`; `album` → `venue`; `title` → `filename`. The user edits or deletes any entry. A bare field name applies its chain everywhere it appears: formats, query keys, sorts and facets, so a name means one thing throughout. **`raw(field)` is the local override**: exactly the tag, with no fallback. A format writes its own chain as `{raw(artist) ?? conductor}`. A chain lists tags and properties and is never expanded further, so `artist` → `albumartist` → `artist` cannot loop. | Steps 8, 9 |
| D4 | Query syntax | **Search-box syntax, not foobar2000's keyword grammar.** Bare words, `field:value`, comparisons and ranges, `-` for negation, `OR`, parentheses, and `sort:` and `limit:` directives, in the style of Gmail, GitHub and beets. Field names are the same bare names formats use. This supersedes the part of ADR 0010 that says queries follow foobar2000's syntax. | Steps 1, 6, 7 |
| D5 | The parser | **Hand-written recursive descent, one lexer per form.** A format's lexer switches between literal text and expressions, and both forms report errors as byte spans for a search box to underline. Writing that by hand is simpler than gluing it onto a combinator crate, and it adds no dependency. | Steps 3, 6 |
| D6 | Case, accents and letter variants | **Text is matched and sorted by a folded key, from the start.** Field names and query keywords are case-insensitive. To fold text: apply Unicode full case folding (`icu_casemap`), decompose it compatibly (NFKD, `icu_normalizer`), drop nonspacing marks (General_Category `Mn`, `icu_properties`), then map the Latin letters that have no decomposition through a table of our own: `ø`→`o`, `ł`→`l`, `æ`→`ae`, `œ`→`oe`, `þ`→`th`, `ð`→`d`, `đ`→`d`, `ħ`→`h`, `ı`→`i`, `ŀ`→`l`, `ŧ`→`t`. A probe on 2026-11-28 showed decomposition alone leaves `Dødheimsgard`, `Mgła`, `Ævangelist`, `Þursaflokkurinn` and `Ðrudkh` unchanged. The three ICU4X crates are the Unicode Consortium's own, `Unicode-3.0`, which the allowlist holds. The fold lives in `aeri-core`, so the library and the script language share one definition. **The library computes each tag value's key once**, when it interns the value, as ADR 0031 planned. Text in other scripts is not transliterated: `arkona` does not find `Аркона`. | Steps 2, 6, 7 |
| D7 | Where search, sort and filter run | **Pure functions in `aeri-script` over `&[Arc<Track>]`.** A frontend takes the snapshot from `Player::library()` and calls them, so `Player` gains no search method. Each runs single-threaded until D8's measurement says otherwise. `rayon` is the planned fallback (ADR 0008), already in the workspace. | Step 7 |
| D8 | The 100,000-track budget | **On the owner's Mac, one thread:** a three-term query in under 50 ms; rendering a two-field format for every track in under 50 ms; a sort by a format in under 150 ms. If a budget is missed, stop and raise it before parallelising or indexing. | Step 7 |
| D9 | How an autoplaylist stays current | **The library reports one event per committed scan or rescan**, not per batch, on a channel the caller owns (ADR 0023's pattern). The player re-evaluates its autoplaylists then. The player thread still never wakes for a scan batch (ADR 0040). An autoplaylist therefore lags a long scan until the scan finishes. | Step 10 |
| D10 | What an autoplaylist is | **A playlist with a stored query, whose entries the player computes.** A refresh keeps the `EntryId` of every track that still matches, keyed by path, so the queue and the current entry survive it. Entries are read-only: `append`, `remove` and `move_before` on an autoplaylist are errors. Order follows the query's `sort:` directives, or the snapshot's order if it has none. Entries are stored as edits like any playlist's (ADR 0041), because the queue's rows refer to them. | Step 10 |
| D11 | Where settings live (`ARCHITECTURE.md`'s open decision, forced by D3) | **A TOML file, `config.toml`,** in `$XDG_CONFIG_HOME/aeri/` (falling back to `~/.config/aeri/`) on macOS and Linux alike, because it is edited by hand. `--config <path>` overrides it. The binary resolves the path, as it does the database's (Phase 5, D7). aeri writes the file with its defaults when it does not exist and never writes it again, so a user's edits and deletions stand. A file that does not parse is an error naming the file, line and key: aeri does not start on a guess. `aeri-player` reads it, with `toml` and `serde`, which the workspace already uses in `xtask`. Changes take effect at the next start this phase. | Step 9 |

## The language

This section is the specification that Step 1's ADR records and `docs/SCRIPTING.md` explains to users. Steps 3 to 8 implement it.

### Shared by both forms

- **A field name** is an identifier, `[A-Za-z_][A-Za-z0-9_]*`, matched without regard to case. Any other tag name is quoted in backticks: `` `musicbrainz album id` ``. Inside the backticks, a backtick is written twice.
- **A bare field name applies its fallback chain** from the settings (D3), when the chain has one. `raw(name)` is exactly the tag called `name`, with no fallback.
- **A property** is a value aeri computes from the file, not a tag. Properties have reserved lower-case names, and a property wins over a tag of the same name. `raw(bitrate)` reaches such a tag. The properties:

  | Property | Value |
  | --- | --- |
  | `path` | The full path, displayed lossily if it is not UTF-8 |
  | `filename` | The file name without its extension |
  | `ext` | The extension, lower case |
  | `directory` | The name of the parent directory |
  | `length` | `m:ss`, or `h:mm:ss` from an hour up |
  | `length_seconds` | Whole seconds |
  | `samplerate`, `channels`, `bitdepth`, `bitrate`, `codec` | From `AudioProperties`; `bitrate` in kbps, `codec` as `FLAC` or `MP3` |

  A property is missing when it is unknown.
- **A value** is either missing, or present with one or more text values. A tag with several values is a field with several values. A present field displays its values joined with `", "`.
- **Text is compared by its folded key** (D6) wherever the language compares text: query matches, `eq`, and sorting. Display always uses the text as tagged.
- **Numbers** are whole numbers, `i64`. Text becomes a number through its leading integer, so `1995-03-01` is 1995 and `3/12` is 3. Text with no leading integer is not a number. Arithmetic saturates, and division by zero is missing, so no input can panic.

### Formats

```text
format     = { text | "{" expr "}" | "[" format "]" }
text       = any characters but { } [ ], or one of "{{" "}}" "[[" "]]" for the character itself
expr       = term { "??" term }
term       = field | property | string | integer | call
call       = name "(" [ expr { "," expr } ] ")"
string     = '"' { any character but " and \, or \" or \\ } '"'
```

- **`a ?? b`** is `a` when `a` is present, otherwise `b`. It chains: `{title ?? filename ?? path}`.
- **A section `[…]` is shown** when it contains at least one `{…}` and every `{…}` directly inside it is present. Otherwise it is hidden, and it counts as present itself when it is inside another section. `[{album} - ]{title}` shows the album and the dash only when there is an album. A section with no expression is a parse error, because it could never be hidden.
- **A missing expression outside any section** renders as nothing.
- **Whitespace inside `{…}`** is insignificant. Outside, it is text. A line break is text.
- **An unknown function**, or the wrong number of arguments to a known one, is a parse error, not text in the output. foobar2000 prints the error into the output instead.

### Functions

Every name is resolved when the format is parsed, to a closed `enum`. There is no string dispatch at evaluation time. A function's result is missing where foobar2000's would be "false".

| Group | Functions |
| --- | --- |
| Logic | `if(cond, then)`, `if(cond, then, else)`; `and(…)`, `or(…)`, `not(x)`; `eq(a, b)` (text, by folded key); `gt(a, b)`, `lt(a, b)` (numbers). The condition functions return the empty text when true and missing when false. A condition is true when it is present. |
| Multiple values | `join(field, sep)`, `join(field, sep, last_sep)`; `first(field)`; `nth(field, n)` (from 1); `count(field)` |
| Text | `upper`, `lower`, `caps` (first letter of each word upper, the rest lower), `trim`; `left(s, n)`, `right(s, n)`; `pad(s, n)`, `pad(s, n, char)`, `pad_left(s, n)`, `pad_left(s, n, char)`; `replace(s, from, to)`; `len(s)`; `strip_prefix(s)` (default prefixes `A` and `The`) and `strip_prefix(s, p…)`; `swap_prefix(s)` and `swap_prefix(s, p…)`; `abbr(s)` |
| Numbers | `num(n, width)` (zero-padded); `add`, `sub`, `mul`, `div`, `mod`, `min`, `max` |
| Dates | `year(d)`, `month(d)`, `day(d)` over a date written `YYYY`, `YYYY-MM` or `YYYY-MM-DD`; missing when the part is not there. There is no `YEAR` field (ADR 0031). |
| Tags | `raw(name)`: exactly the tag called `name`, with no fallback chain, even when a property has that name (D3; Step 8) |

Lengths and positions count Unicode scalar values (`char`s), not bytes. Left out on purpose: foobar2000's variables (`$put`, `$get`), which `??` and nesting make unnecessary; `$rand`, which would make a format impure; display-width and transliteration functions (`$len2`, `$ascii`), which need further Unicode data; and colour and font functions, which are GUI concerns (ADR 0010).

### Queries

```text
query      = { clause }
clause     = directive | filter
directive  = "sort:" [ "-" ] key | "limit:" integer
filter     = and
and        = or { or }
or         = unary { "OR" unary }
unary      = [ "-" ] atom
atom       = "(" and ")" | key ":" match | word | string
key        = field | property | "{" expr "}" | "has"
match      = [ "=" | ">" | ">=" | "<" | "<=" ] value | value ".." value
value      = word | string
word       = a run of characters that are not whitespace, ( ) or ", and do not start with -
```

- **Terms side by side must all match.** `OR` (upper case) binds tighter than juxtaposition, so `a b OR c` means `a AND (b OR c)`. Use parentheses for anything else. `-` negates one atom.
- **A bare word or a quoted phrase** matches when its folded key (D6) appears in the folded key of any value of the default search fields: `artist`, `title`, `album`, `albumartist`, `performer`, `composer`, `genre`, `comment` and `path`. The list is a constant this phase. It can move into the settings file (D11) once someone needs to change it.
- **`key:value`** matches when any value of `key` contains `value`, compared by folded key. `key:=value` matches when any value's folded key equals it.
- **`key:>n`, `>=`, `<`, `<=`, and `key:a..b`** (inclusive) compare numbers, by the leading-integer rule. Values that are not numbers do not match. `date:1990..1999` is therefore "released in the 1990s".
- **`has:key`** matches when the field is present. `-has:key` matches when it is missing. `has:artist` follows `artist`'s fallback chain; `has:{raw(artist)}` does not.
- **A key can be a format expression** in braces: `{year(date) ?? 0}:<1970`, `{raw(artist)}:metallica`.
- **`sort:key` and `sort:-key`** order the result by `key`, ascending or descending. A key may be a format expression. Several sorts apply in order of priority. **`limit:n`** keeps the first `n` after sorting. Both are directives: they may appear anywhere at the top level, and inside parentheses or after `-` they are parse errors.
- **The empty query** matches every track. foobar2000 spells that `ALL`.
- **Sort order** compares the folded keys of the rendered sort keys, with runs of digits compared as numbers (`2` before `10`, so track numbers need no padding), and then the rendered text, so that `Ö` and `O` sort together and then in a fixed order. A missing key sorts last in both directions. Ties keep the snapshot's order, so the sort is stable.

Left out this phase, and each addable later without breaking a query that works today: full-date comparison (`date:>2008-05`), relative time (`added:<7d`, which needs an added time and play statistics), regular expressions, `XOR`, and matching across scripts by transliteration (D6).

## Step 0 — close Phase 5's last item

Phase 5's roadmap still shows "Fixtures covering edge-case tag encodings; scan idempotency tests" unchecked. Each fixture Phase 5 Step 4 lists is in `crates/aeri-library/tests/fixtures/` and is referenced by tests. `a_second_scan_with_nothing_changed_writes_nothing_and_publishes_nothing` is in `scan/tests.rs`. Confirm that those tests assert what the item asks for, then tick it. If anything is missing, add the tests before ticking. While there, record in the README's Status whether the owner has done Phase 5's Step 11 (verification by use), or that it is still owed.

Done when: the roadmap and the Status say what is true.

## Step 1 — the language ADR, and the user reference

Documentation only.

- **A new ADR that supersedes ADR 0010.** It restates what stands (one crate, `aeri-script`, depending only on `aeri-core`, pure, never panicking, parsed once and evaluated many times). It records D1 to D5 and the grammar above, and lists every deliberate difference from foobar2000: braces, fallbacks as an editable table with `raw` as the override, no `$`, search syntax, no variables, errors instead of inline error text, natural and accent-folded sort. It records the sources read under "What this brief verified". Set ADR 0010's status to `Superseded by ADR 00NN`.
- **`docs/SCRIPTING.md`**, the user reference: both forms, every property and function, the fallback table, and a table that translates the common foobar2000 idioms. It is written for users, not contributors, and each later step that adds to the language updates it.
- In `ARCHITECTURE.md`, move "Script compatibility" from Open decisions to Resolved, and rewrite the Scripting section to describe formats and queries.

Done when: the ADR, the reference and the grammar in this brief agree, and the owner has read the reference's examples.

## Step 2 — `aeri-core` and `aeri-library`: folded keys

ADR first: D6, the three ICU4X dependencies in `aeri-core`, the letter table, and the change to `Tags`. It implements the normalised comparison key that ADR 0031 reserved, which is not superseded.

```rust
/// `text` folded for matching and sorting: case folded, decomposed, marks dropped, and the
/// letters without a decomposition mapped (ADR 00NN). Borrowed when `text` is already folded.
pub fn fold(text: &str) -> Cow<'_, str>;

impl Tags {
    /// The folded keys of `name`'s values, index for index with `get(name)`.
    pub fn folded(&self, name: &str) -> &[Arc<str>];
}
```

- **The fold is in `aeri-core`** because the library computes keys and the script language folds queries, and both must agree byte for byte. A difference would make a track unfindable by its own title.
- **The library folds once per distinct value.** The interner keeps each value's key beside it, so `Metallica` is folded once however many tracks carry it, and the start-up load folds each distinct string once. The key is derived data held in memory only. It is not stored in the database, so changing the table needs no migration.
- **When the key equals the value**, the two are one `Arc`, so already-folded text costs a pointer.
- **Re-measure** Phase 5's 100,000-track load and memory (ADR 0038) with keys, and record the new numbers beside the old ones. The budgets remain 300 MB and one second.
- Add `icu_casemap`, `icu_normalizer` and `icu_properties` with `default-features = false` and the features that give compiled data only. Read which features those are, and whether any of them has a build script, at the version `cargo add` resolves.

Idiom note: **`Cow<'_, str>`** ("clone on write") is either a borrowed `&str` or an owned `String`. `fold` returns the input itself, borrowed, when there is nothing to change, so ASCII lower-case text costs no allocation. The caller turns it into an owned value only when it needs to keep it.

Done when: unit tests fold every name in the D6 probe, plus `Weiß`, `Motörhead`, `Mötley Crüe`, `Sólstafir`, `ﬁ` and Greek final sigma, to the expected keys. Property tests show that folding is idempotent (`fold(fold(s)) == fold(s)`), that it ignores case (`fold(s.to_uppercase()) == fold(s)`), and that `Tags::folded` is always as long as `Tags::get`. The measurement is recorded and within budget, or the owner has been told it is not.

## Step 3 — create `aeri-script`: parsing formats

Create the crate (ADR 0010; the dependency rules in `ARCHITECTURE.md` already allow it). Update AGENTS.md § 2.

```rust
/// A format, parsed once and rendered per track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format { /* nodes: Box<[Node]> */ }

impl FromStr for Format { type Err = ParseError; /* … */ }
impl fmt::Display for Format { /* the canonical text, which parses back to an equal format */ }

/// Why a format or query could not be parsed, and where.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind} at bytes {}..{}", span.start, span.end)]
pub struct ParseError { pub span: Range<usize>, pub kind: ParseErrorKind }

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseErrorKind { /* UnclosedBrace, UnclosedSection, SectionWithoutExpression, UnknownFunction(Box<str>), … */ }
```

- **`FromStr` now, and the table as an argument later.** What `{artist}` means will depend on the fallback table (D3), which `FromStr` cannot take, because it receives text alone. There is no table until Step 8, so Step 3 parses with `FromStr`, and Step 8 replaces it with `Format::parse(source, &Fallbacks)`. Only this crate's own tests call it until then. A wrapper type to carry the table was considered and dropped: it would hold one value and nothing else, and a reference to the table does the same job with one concept less.
- **Calls are checked at parse time.** A function resolves to a closed `Function` enum, so an unknown name is `UnknownFunction` and a wrong argument count is `Arity` (Step 5); `raw` stays unknown until Step 8.
- **Brackets.** `{{` and `}}` are a literal brace anywhere. `[[` and `]]` are a literal bracket outside every section, and inside a section a bracket always opens or closes one, so a literal bracket there is a string, `{"["}`. Doubling brackets everywhere would make `[[{a}]]` ambiguous between a literal and a nested section. This settles what the grammar above left open; `docs/SCRIPTING.md` and ADR 0042 say so.
- **A section needs an expression of its own**, directly inside it: a section whose only content is another section could never be hidden either.
- **`Display` is the test oracle.** Nothing reads the tree until Step 4 renders it, and unread fields are dead code, so the canonical printer reads all of it, and the property tests and the fuzz target check that the printed text parses to an equal format.
- **The tree is private.** Its public face is `Format`, so its shape can change without breaking any caller. Fields resolve at parse time to a property (an enum) or a `FieldName` (ADR 0031), a quoted name resolving like a bare one.
- **Spans are byte ranges into the source**, always on `char` boundaries. Tests check this for every error kind, with a multi-byte character before and inside the span.
- **The fuzz target lands here:** `fuzz/fuzz_targets/script.rs` parses arbitrary text as a format, from Step 6 as a query too, and checks the round trip. Seeds are `crates/aeri-script/tests/fixtures/`. It is in the fuzz workspace, in `xtask`'s target list, and in CI's path filter ([ADR 0015](../adr/0015-fuzzing-with-cargo-fuzz.md)).
- **Coverage and Miri.** `aeri-script` joins `aeri-core` and `aeri-dsp` under a 100% line floor, and, having neither `unsafe` nor floating-point arithmetic, joins the crates Miri leaves out (`xtask`'s `MIRI_EXCLUDED`).

Idiom notes:

- **A parser that cannot panic.** It moves by whole characters (`char::len_utf8`) and reads with `str::get`, which returns `Option`, never `[..]`, which panics on a bad boundary and so breaks the crate's promise (ADR 0010). Sections sit on an explicit `Vec` stack, so no input can overflow the call stack. **Depth is bounded** (64) all the same, because everything that later walks the tree, and dropping it, recurses.
- **`starts_with` takes a pattern.** `"…".starts_with(['[', '['])` means "starts with either character", not "starts with `[[`". The first version of the parser made exactly that mistake and the tests caught it, which is why the tests assert lone brackets.

Done when: unit tests cover every grammar rule and every error kind. Property tests show that parsing never panics on arbitrary strings, that every error's span lies inside the input on `char` boundaries, that a string with no `{`, `}`, `[` or `]` parses to its own text, and that a format parses back from its canonical text. The fuzz target runs.

## Step 4 — rendering formats

```rust
impl Format {
    /// Appends the rendering of `track` to `out`. Never fails: a missing value renders as nothing.
    pub fn render_into(&self, track: &Track, out: &mut String);
    pub fn render(&self, track: &Track) -> String;
}
```

- Fields, properties, `??`, sections and the display of several values, by the grammar. The functions arrive in Step 5. Until then, a call is still a parse error, so no half-built function is reachable.
- **A section is decided before it is written.** It shows when every `{…}` directly in it is present, found by a presence check that writes nothing. Text and nested sections never hide the section around them, and a hidden section hides everything in it, nested sections included.
- **A value is present or missing, never empty-but-present by accident.** A tag with no values, and a property the track does not state, are missing. A string and a number are always present, so `{""}` keeps its section shown.
- **`length` and `length_seconds` round to the nearest second**, both the same way, so they cannot disagree (foobar2000 rounds too). A half second rounds up.
- **`aeri-core` gains `Source::file()` and `Codec::name()`.** Both enums are `#[non_exhaustive]`, so matching on them from another crate forces a wildcard arm that can never run, and that arm would be a permanent hole in the 100% floor. Inside the crate that owns them the match is exhaustive, and a new variant fails to compile there instead of silently reading as "missing" here.
- **`render_into` appends to a buffer the caller owns.** A playlist view renders thousands of rows per frame and can reuse one `String`. Fields and text are copied straight into it with no allocation. A property that must be computed (`ext`, lower-cased) or that is not UTF-8 (`path`, `filename`, `directory`) may allocate once. Step 7's benchmark measures this at 100,000 tracks; nothing here has.

Done when: unit tests cover each property over tracks built in the test, a section inside a section, and a field with several values. Property tests show that `{a ?? b}` renders `a` when `a` is present and `b` otherwise, that a section renders as its contents or as nothing, that text without delimiters renders as itself, and that printing a format and parsing it again does not change what it renders.

## Step 5 — the function library

Every function in the table above except `raw` (Step 8), each with unit tests, including the edge cases (empty text, a missing argument, a negative or huge count, a combining character, division by zero). `abbr`, `caps`, `strip_prefix` and `swap_prefix` follow foobar2000's descriptions in spirit; their rules are written out in `SCRIPTING.md`, and were not checked against foobar2000. `eq` compares folded keys.

As built:

- **Semantics the brief left open** are in `docs/SCRIPTING.md`: a missing argument makes a call missing (but for the logic functions); `if` is lazy; widths above 4096 are missing; a `length` is a number of seconds; dates tolerate a trailing time; prefixes are whole first words. The foobar2000 descriptions for `abbr`, `caps` and the prefixes were not recorded in ADR 0042 as this step said, and were not checked against foobar2000: aeri's rules are written out in `SCRIPTING.md` instead.
- **Numbers are `i64` throughout**, so `length_seconds` of an absurd duration saturates at `i64::MAX` (Step 4's assertion changed to say so).
- **Calls nest at most 64 deep**, counted apart from sections.
- A section that contains a call evaluates it twice (once to decide, once to write); Step 7's benchmark says whether that matters.

Done when: each function has tests and an entry in `docs/SCRIPTING.md`. Property tests show that `upper`, `lower` and `caps` keep the number of words, that `left(s, n)` followed by `right(s, len(s) - n)` gives back `s`, that `pad` reaches its width, and that no function panics on arbitrary arguments.

## Step 6 — queries

```rust
/// A query, parsed once and matched per track. Keeps its source text, for storage.
#[derive(Debug, Clone)]
pub struct Query { /* source: Box<str>, filter: Filter, sorts: Box<[Sort]>, limit: Option<NonZeroUsize> */ }

impl FromStr for Query { type Err = ParseError; /* … */ }

impl Query {
    pub fn matches(&self, track: &Track) -> bool;
    pub fn source(&self) -> &str;
}
```

- Keys reuse Step 3's field and expression parser. A key in braces is a format expression.
- **Matching compares folded keys** (D6). Each query value is folded once, when it is parsed. Tag values come with their keys from Step 2. Properties (`path` among the default fields) are folded per match. Step 7's benchmark says whether that is within D8's budget.
- `sort:` and `limit:` are parsed and stored here, and applied in Step 7.

As built:

- **The grammar above was inverted.** It had `OR` looser than the space, and the prose under it (and `SCRIPTING.md`) says `OR` binds tighter. The grammar now matches the prose.
- `Query` equals another when the conditions, sorts and limit are equal, not the source text. `Display` is the canonical text and the test oracle, as for `Format`; a bare word prints quoted and folded (`"motorhead"`), a key prints in braces with its name in upper case (`{ARTIST}:"x"`).
- **A key resolves like a format name**, so a bare `artist:` is `{artist}`. Comparisons use the value's number (a `length` is its seconds) and folded matching uses `Tags::folded` without allocating for a plain tag.
- **Repeated `limit:` is an error** (the brief left it open); `limit:0` and a needle that folds to nothing (`"\u{301}"`) are errors. A `sort:` or `limit:` inside parentheses, after `-` or beside `OR` is `DirectiveNotAllowed`.
- Parentheses nest at most 64 deep, which bounds the recursive descent. Nested `And`s and `Or`s are flattened when parsed.
- Matching is evaluated, not benchmarked: Step 7 measures it at 100,000 tracks.

Done when: unit tests cover each operator, `OR` and juxtaposition, negation, parentheses, a directive in an illegal place, a multi-value field, and every name in the D6 probe found by its ASCII spelling. Property tests show that `a b` matches exactly when `a` and `b` both match, that `a OR b` matches when either does, that `-a` matches exactly when `a` does not, that `-has:x` matches exactly when `has:x` does not, and that changing the case of a track's values never changes whether it matches. The fuzz target parses queries too.

## Step 7 — search, sort, filters, and the measurement

```rust
/// The tracks `query` matches, sorted and limited by its directives.
pub fn search(query: &Query, tracks: &[Arc<Track>]) -> Vec<Arc<Track>>;

/// The distinct values of `key` across `tracks`, each with how many tracks have it, for a filter
/// panel. A field with several values counts once under each value; values whose folded keys are
/// equal count as one, shown as the first spelling seen.
pub fn facet(key: &Key, tracks: &[Arc<Track>]) -> Vec<(Arc<str>, usize)>;
```

- **Sort keys are rendered and folded once per track**, then sorted, never re-rendered inside the comparator. The comparison follows the sort order in "The language".
- **`facet`** is what library filter widgets will need. A filter is then a query (`genre:=Jazz`), and a chain of filters is the conjunction of their queries. `Key` is the parsed key of `key:value`, public so that a GUI can build one from a column definition.
- **The benchmark** goes in `aeri-script` (the `divan` harness, as in `aeri-library`). It runs over 100,000 tracks generated in memory with realistic tags, folded keys included: 2,000 artists, 8,000 albums, a dozen fields each, and a share of non-ASCII names. `aeri-script` cannot depend on `aeri-library`, so generate `Track`s directly. Measure D8's three cases, plus a bare word against all the default fields. Record the numbers and the machine in Step 1's ADR and in [`TESTING.md`](../TESTING.md) › Benchmarks.

As built:

- `Key` is `FromStr` (a field name or a `{…}` expression, and nothing else) and prints canonically. `search` evaluates each sort key once per matching track, as a folded key and its text, and compares digit runs as numbers of any size; a tie falls to the text, then to input order. Without a `sort:`, a `limit:` stops at the first matches.
- `facet` lists values by folded key, digits as numbers, and counts a track once per distinct value.
- **Measured (2026-11-29, `TESTING.md`):** every D8 budget holds on one thread, after one fix: `fold` gained an ASCII fast path, because the first run (58 ms for the three-term query) spent half its time folding paths through ICU. No parallelism or index is needed.

Done when: property tests show that `search` returns a subset of its input, in sort order, stable, at most `limit` long, and equal to filtering with `matches` when there are no directives. The facet counts sum to the number of values. The numbers are recorded and within D8's budgets, or the owner has been told they are not.

## Step 8 — fallback chains and `raw`

```rust
/// Field name → the fields to try, in order, when it is missing (D3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fallbacks { /* BTreeMap<FieldName, Box<[FieldRef]>> */ }

impl Fallbacks {
    /// foobar2000's remappings, the table a new settings file is written with.
    pub fn defaults() -> Self;
}

impl Format {
    pub fn parse(source: &str, fallbacks: &Fallbacks) -> Result<Self, ParseError>;
}

impl Query {
    pub fn parse(source: &str, fallbacks: &Fallbacks) -> Result<Self, ParseError>;
}
```

- **The table arrives as an argument, and replaces `FromStr`.** Step 3 parsed with `Format::from_str`, because nothing yet needed context. Now `{artist}` means a chain, so parsing takes the table, and the tests of Steps 3 and 6 move onto the new functions. `Fallbacks::default()` is empty, which is what `FromStr` assumed. clap takes a closure as the value parser for `--format`.
- **A chain resolves at parse time.** `{artist}` parses to "the first present of `ARTIST`, `ALBUMARTIST`, `COMPOSER`, `PERFORMER`". Format, query keys, bare-word search, sort keys and facets all go through the same resolution, so a name means one thing everywhere.
- **Chains are flat.** An entry lists tags and properties, and an entry's own chain is not consulted, so there is no cycle to detect. `title = ["filename"]` falls back to the property.
- **`raw(name)`** parses to the tag alone, bypassing both the chain and any property of that name.
- `Fallbacks` is plain data with no I/O. Step 9 reads it from the settings file.

As built:

- **`FromStr` is gone** from `Format`, `Query` and `Key`; each has `parse(source, &Fallbacks)`. A tag name resolves to the same tree as `{raw(name) ?? c1 ?? c2 …}`, so there is no new kind of node and the property in the brief's "Done when" holds by construction.
- **`Display` prints a tag as `raw(NAME)`.** A printed tree has already been resolved, so printing a chain bare would expand it a second time under a non-empty table. `{raw(ARTIST) ?? raw(ALBUMARTIST) …}` is the canonical form of `{artist}` under foobar2000's table, and it parses back to an equal format under any table.
- **`Fallbacks` has `defaults()`, `Default` (empty) and `insert(name, chain)`**; an empty chain deletes the entry, and a chain never lists its own name. Step 9 adds the iteration it needs to write the file.
- **`raw(name)` is parsed, not a function:** it takes one field name (bare or in backticks), because an expression there would have no meaning.
- **A bare word searches the default fields and the tags their chains add**; a chain's properties need no entry, since the path is always searched.
- A chain key takes the general evaluation path, not the allocation-free one a single tag has. I tried a fast path for chains of tags, found it saved only 6 ms on a facet by artist (21 ms to 15 ms) and nothing elsewhere, and removed it. With foobar2000's table the Step 7 benchmark stays within budget: three-term query 30 ms, facet by artist 21 ms, sort by three tags 106 ms.

Done when: unit tests cover each default chain, a chain to a property, `raw` beside a chain, and a table with an entry deleted. Property tests show that for any table, `{f}` renders as `{raw(f) ?? c1 ?? c2 …}` does, and that the empty table makes `{f}` and `{raw(f)}` identical.

## Step 9 — settings: `config.toml`

ADR first: D11, which resolves "Settings storage" in `ARCHITECTURE.md`'s Open decisions, and `toml` and `serde` in a shipped crate.

```rust
#[derive(Debug)]
#[non_exhaustive]
pub struct PlayerConfig { pub database: PathBuf, pub settings: PathBuf }

impl Player {
    /// The fallback table the settings define, for frontends to parse formats and queries with.
    pub fn fallbacks(&self) -> Fallbacks;
}
```

```toml
# Written by aeri on first run; aeri never writes this file again. Delete an entry to switch
# that fallback off; delete the file to get the defaults back.
[fallbacks]
artist      = ["albumartist", "composer", "performer"]
albumartist = ["artist", "composer", "performer"]
album       = ["venue"]
title       = ["filename"]
```

- **The player reads the file at `open`**, writing the defaults first when there is none. Writing is create-only (`OpenOptions::create_new`), so a file that appears in between is never overwritten. A file that does not parse fails `open` with an error naming the path, the line, and what was wrong.
- **The file holds what the user sees.** Defaults are written out in full, not merged in from code at load, so the file is the whole truth and deleting an entry stays deleted.
- **`PlayerConfig` gains `settings`.** It is `#[non_exhaustive]`, and its constructor gains the path. That is a change to an existing part of the `Player` handle: the ADR records it. `aeri-cli` resolves the default path by D11 and takes `--config <path>`. Tests pass a temporary path.
- `aeri-player` gains `aeri-script` as a dependency here. Update the dependency rules in `ARCHITECTURE.md`.

As built (ADR 0044):

- The ADR is 0044. `aeri_player::settings` (private) loads and writes the file; `PlayerConfig::new(database, settings)` and `Player::fallbacks()` are public, and `Fallbacks` and `SettingsError` are re-exported so a frontend needs no second dependency.
- `Fallbacks::entries()` (aeri-script) lists a table in lower case by name, which is how the default file is generated, so the defaults exist in one place in code. Entries are sorted by name, not in the order of the example above.
- A path that cannot be read at all (a directory, or a file where a directory should be) is a `Read` error naming the path; a file missing in a directory that cannot be made is a `Create` error. An empty field name is `EmptyName`.
- `aeri-cli` resolves `config.toml` in `config.rs`, a pure function of the environment, and takes `--config`.
- `Player::open` is not exercised by a test, because it opens the real output device; the file logic is tested on `settings::load`, and `Player::fallbacks` over the fake sink, which uses the defaults. Joining the two was settled in Step 11: an integration test runs the real binary on a clean path and finds the file written.

Done when: tests cover first run (the file is written with the defaults and the language uses them), an edited file, a deleted entry, an unreadable file (an error naming the path and line), and a file created between the check and the write, which is left as it is. The path resolution is a pure function of the environment, with unit tests for both platforms.

## Step 10 — autoplaylists

ADR first. It records D9 and D10, the new channel, and the migration. Two commits:

- **10a, the library.** `Library::open` takes an `mpsc::UnboundedSender<E>` where `E: From<LibraryEvent>`, mirroring the engine (ADR 0023). The library sends `LibraryEvent::Changed` once each time a scan or a watcher's rescan commits. Migration 3 adds `playlist.query TEXT`, NULL for an ordinary playlist, and the storage API gains the edit that sets it. `Library::open` changes its signature, but no frontend calls it: only the player does.
- **10b, the player.**

```rust
impl Player {
    /// Creates a playlist whose entries are `query`'s result over the library, kept current.
    pub async fn create_autoplaylist(&self, name: String, query: Query) -> Result<PlaylistId, PlayerError>;
    pub async fn set_query(&self, playlist: PlaylistId, query: Query) -> Result<(), PlayerError>;
}
```

- **Refresh** happens on create, on `set_query`, on `LibraryEvent::Changed`, and on restore. It diffs the new result against the current entries by path. Entries that still match keep their ids. Removed and appended entries are sent to the writer as ordinary edits (ADR 0041). A refresh that removes the current entry behaves as removing it by hand does today.
- **Read-only:** `append`, `remove` and `move_before` on an autoplaylist return a new `PlayerError` variant. Adding a variant to a `#[non_exhaustive]` enum is not a breaking change. The queue may still hold an autoplaylist's entries.
- **A stored query is re-parsed on restore** with the fallback table from the current settings, so an edited fallback table changes what an autoplaylist matches at the next start. A query that no longer parses keeps the playlist and its stored entries, unrefreshed, and logs a warning naming the playlist. It is not an error that stops the player from opening.
- `PlayerState` shows whether each playlist is an autoplaylist, and its query's source, so that a frontend can display and edit it.

Done when, against `FakeSink`: an autoplaylist fills on create, follows a scan that adds and removes matching files, keeps the ids of entries that still match, survives drop-and-reopen with the same ids and query, refuses hand edits, and keeps playing its current entry across a refresh that keeps that entry. The event test waits on the state channel, never on a sleep.

As built (ADR 0045):

- The ADR is 0045. **10a** is the library: `Library::open(path, events)` with `E: From<LibraryEvent>`, migration 3 (`playlist.query`), `Edit::SetQuery` and `Edit::Reorder`, and `StoredPlaylist::query`. **10b** is the player.
- **The event is sent after any job that published a snapshot,** not only after a scan: the writer counts publishes around each job. A scan that changed nothing sends nothing, a scan that stopped part-way after committing batches does, and so does a `tracks` call that read a file the library had not seen. This is wider than D9's wording and is what keeps an autoplaylist right.
- **`Edit::Reorder` is new.** The brief had no edit for a changed order, and one move per entry does not scale, so a refresh stores `Remove`, `Append` and one `Reorder` carrying the whole order, the last only when the order is not the kept entries followed by the new ones.
- **Two new errors, not one:** `PlayerError::ReadOnly(PlaylistId)` for a hand edit, and `PlayerError::NotAnAutoplaylist(PlaylistId)` for `set_query` on an ordinary playlist, which would otherwise delete the entries the user placed there.
- `Playlist::is_autoplaylist()` and `Playlist::query_source()` show a playlist's kind and the query's text. A stored query that no longer parses is kept as text: the playlist stays an autoplaylist with its entries and is not refreshed. `Query` is re-exported by `aeri-player`.
- A kept entry takes the library's newer `Arc<Track>`, so a retag shows in the playlist without a new id.
- The query runs on a search thread of its own (`searcher.rs`), versioned so that only the newest answer for a playlist is applied; only the diff by path runs on the player thread. A refresh happens once per autoplaylist per event, and once when the player starts.
- **Not tested:** that a refresh during real playback of the removed entry stops or advances the engine (the queue and current-entry paths are the same as a hand `remove`, which has its own tests); the diff over a very large library on the player thread.

## Step 11 — `aeri-cli`

- **`aeri search <query> [--format <format>]`** prints each match, rendered, one per line, in `search`'s order.
- **`aeri autoplaylist <name> <query>`** creates an autoplaylist and makes it active. `aeri play` then plays it.
- **`--format` on `play`** sets the progress line's format.
- **The default format is `[{artist} — ]{title}`**, a constant in `aeri-cli` that replaces today's hard-coded display. `title` falls back to `filename` through the default table. It is a default to edit, not fixed behaviour (Curation).
- **A parse error prints the source with a caret run under the span**, and the command exits non-zero:

  ```text
  error: unknown function `shout`
    {shout(artist)}
     ^^^^^
  ```

Done when: integration tests drive `scan`, then `search` and `autoplaylist`, over a temporary database, settings file and the fixture tree, and the error rendering has unit tests that include a multi-byte character before the span.

As built:

- `aeri-cli` now depends on `aeri-script` directly, as `ARCHITECTURE.md` allows frontends to. `script.rs` holds the default format, the parse helpers and the caret layout; a rejected format or query is a `Rejected` error that `main` prints as it is, without the `Error:` prefix other failures get. Exit status is non-zero.
- `search` and `autoplaylist` take the query as one quoted argument. `autoplaylist` refuses a name that a playlist already has, since `export` and others find playlists by name.
- **`--format` on `play` names each track when it starts,** the line printed on a track change. The progress line shows no track name, so there is nothing there to format. The old hard-coded naming (`ARTIST — TITLE`, else the file name with its extension) is replaced by the default format, so an untitled track now shows its file name without the extension. That is a change to an existing line; its tests changed with it.
- The integration tests now pass `--config` as well as `--database`, so they never write to the user's real `config.toml`. One of them runs the real binary on a clean path and finds the file written, which settles the by-hand check owed since Step 9.
- Carets are placed by display width (UAX #11, the `unicode-width` crate, without its `cjk` feature), and a tab before the span is copied. Terminals that draw some characters differently, such as emoji sequences, can still be a column off.
- `CoreAudioSink::new` was not checked for grabbing the device: `search` and `autoplaylist` still open the player, so they do open the output as `scan` does. Not verified by listening or by a device-in-use test.

## Step 12 — verify by use

Only the owner can do this. Record the result in the README's Status and the roadmap.

**Deferred.** The owner chose on 2026-11-29 to do this extensive testing with the first GUI, using [the checklist](phase-6-verification.md). Phase 6 closes without it, and the README's Status says so.

- Search your own library for a dozen things you know are there, by their ASCII spellings as well as their own: `motorhead`, `dodheimsgard`, `mgla`. Include a multi-artist track and a compilation. Note anything you could not find.
- Edit and delete entries in `config.toml`, restart, and check that formats and searches follow.
- Write the formats you would want as playlist columns. Note any you could not express.
- Make an autoplaylist, add and remove a matching file while `aeri play` is running, and see it follow.
- Time `aeri search` on your library and compare it with D8.

## What this brief verified

Checked on 2026-11-28:

- On crates.io, with `cargo info` and `cargo search`: `titleformat-rs` 0.2.0 (MIT OR Apache-2.0; five GitHub stars, last pushed 2025-05-09) and `titlefmt` 0.4.0 (last published 2019-03-02) are the only crates that implement foobar2000 title formatting. Also checked: `rhai` 1.27.0, `mlua` 0.12.3, `rune` 0.14.2, `starlark` 0.14.3, `minijinja` 3.1.0 (Apache-2.0), `cel` 0.16.1, `winnow` 1.0.5 and `tantivy-query-grammar` 0.27.0. None of their APIs was read.
- For D6: `icu_casemap`, `icu_normalizer`, `icu_properties` and `icu_collator` are at 2.4.0, `Unicode-3.0`, and require Rust 1.88 (the toolchain is 1.100.0). `Unicode-3.0` is on `deny.toml`'s allowlist. Also considered: `unicode-normalization` 0.1.26, `caseless` 0.2.2, `any_ascii` 0.3.3 (ISC) and `deunicode` 1.6.2 (BSD-3-Clause). A probe with Python's `unicodedata` (NFKD, combining marks dropped, then `casefold`) showed that `ö`, `ü`, `ó` and `ß` fold, and that `ø`, `ł`, `æ`, `þ` and `ð` do not. Python's tables are not ICU4X's; Step 2's tests are the real check.
- foobar2000's [Title Formatting Reference](https://wiki.hydrogenaudio.org/index.php?title=Foobar2000:Title_Formatting_Reference) (revision of 2024-11-19) and its [Query syntax](https://wiki.hydrogenaudio.org/index.php?title=Foobar2000:Query_syntax) page (revision of 2018-09-02, which may predate newer releases), on the Hydrogenaudio wiki. Neither is foobar2000's own documentation. The default fallback chains are the reference's remapped fields.
- fooyin's documentation of [scripting](https://docs.fooyin.org/en/latest/scripting/basics.html), [variables](https://docs.fooyin.org/en/latest/scripting/variables.html), [library search](https://docs.fooyin.org/en/latest/library/searching-library.html) and [autoplaylists](https://docs.fooyin.org/en/latest/playlists/autoplaylists.html). Its function reference was not found. The `LIMIT` directive and the idea of read-only autoplaylist entries come from these pages. No fooyin code was read.
- In this repository: the `Track`, `Tags` and `AudioProperties` shapes in `aeri-core`; `Snapshot::tracks()`; the player actor's single blocking inbox (`actor.rs`), which is why D9 sends events into that inbox and does not watch the snapshot; that `deny.toml` restricts who depends on `aeri-library` and `aeri-engine`; that `toml` and `serde` are workspace dependencies used by `xtask`; and that the library's fixtures and second-scan test exist (Step 0).

Not verified: every signature above. The ICU4X crates' APIs, features, dependency trees and build scripts. Whether `CoreAudioSink::new` touches the device before the first track: `aeri search` opens a `Player` and so an engine, and it should not take the audio device. Check it in Step 11, and raise it if it does. How foobar2000 displays a multi-value `%field%` (the reference does not say; aeri's `", "` follows `$meta`).

## When to stop and ask

Stop and raise it with the owner, do not improvise, when:

- the grammar, a function's meaning, a property's value or the fold would differ from this brief;
- a signature here cannot be made to compile without changing its *meaning*;
- you want a dependency this brief does not name, or an ICU4X crate fails `cargo deny`;
- a budget in D8, or Phase 5's memory and load budgets after Step 2, is missed;
- an existing `Player` method needs to change, beyond `PlayerConfig`'s new field, `PlayerState`'s new information and the new error variant;
- a check fails and the only fix you can see is to weaken the check.

## Not in this phase

Transliteration across scripts, and locale-specific collation. Full-date and relative-time comparisons, play counts and ratings. Importing foobar2000 scripts. User-defined functions and variables. Colour, font and other display directives (the GUI phase). Settings beyond the fallback table, and reloading settings while running. Indexes, caches, and parallel evaluation unless D8 fails. Renaming or moving files by format (Curation). If a step seems to need one of these, the step is being over-built.
