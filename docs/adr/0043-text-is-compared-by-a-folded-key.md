# ADR 0043 — Text is compared by a folded key, computed once per distinct value

- **Status:** Accepted
- **Date:** 2026-11-28

## Context

[ADR 0042](0042-formats-use-braces-and-queries-use-search-syntax.md) says the script language compares and sorts text by a folded key. [ADR 0031](0031-track-metadata-shape-names-and-schema.md) reserved the same idea as a normalised comparison key, derived and stored beside the raw value, "planned" and "proposed to the owner when it is built". This is that proposal, with the owner's decision.

The requirement comes from the owner's library: a metal collection full of `Dødheimsgard`, `Mgła`, `Ævangelist`, `Motörhead` and `Weiß`, which must be found by typing `dodheimsgard`, `mgla`, `aevangelist`, `motorhead` and `weiss`. `str::to_lowercase` does none of that.

Checked on 2026-11-28:

- **A probe with Python's `unicodedata`** (NFKD, combining marks dropped, then `casefold`) folds `ö`, `ü`, `ó` and `ß`, and leaves `ø`, `ł`, `æ`, `þ` and `ð` unchanged, because Unicode gives those letters no decomposition. Python's tables are not ICU4X's, and `aeri-core`'s tests are the real check.
- **ICU4X 2.4.0** (`icu_casemap`, `icu_normalizer`, `icu_properties`), published 2026-10-22, licence `Unicode-3.0` (on the allowlist, [ADR 0036](0036-the-licence-allowlist-holds-the-permissive-licences.md)), no build script in any of the three. With `default-features = false, features = ["compiled_data"]`, the graph gains 44 crates, among them four proc-macros (`displaydoc`, `yoke-derive`, `zerofrom-derive`, `zerovec-derive`). Their source was scanned as [ADR 0034](0034-build-scripts-are-trusted-by-the-bytes-we-read.md) prescribes, and they are listed in `.config/build-time-code.toml`.
- **The APIs used,** read in the resolved source: `CaseMapper::new().fold_string`, `DecomposingNormalizer::new_nfkd().normalize`, and `CodePointMapData::<GeneralCategory>::new().get`.
- **Measured** (below) on the Phase 5 benchmark, at 100,000 tracks.

## Decision

- **`aeri_core::fold(text) -> Cow<str>`** returns the key of `text`: NFKD decomposition, then Unicode full case folding, then NFKD again (folding can produce characters that decompose, and decomposing can produce capitals), then every nonspacing mark (`Mn`) dropped, then the letters with no decomposition mapped through a table of our own: `ø`→`o`, `ł`→`l`, `æ`→`ae`, `œ`→`oe`, `þ`→`th`, `ð` and `đ`→`d`, `ħ`→`h`, `ı`→`i`, `ŧ`→`t`. The result is borrowed when folding changes nothing, and ASCII text takes a fast path that does not call ICU: borrowed when it is already lower case, otherwise lower-cased. (The fast path for upper-case ASCII came with Step 7's measurement: a path such as `/music/Band/Album` was being folded through ICU for every track a query looked at, which doubled the cost of a search.)
- **The table is ours and closed.** An entry is added when a letter in a real library needs it, with a test. Each entry's test covers both cases.
- **`Keyed` pairs a value with its key**, and only `Keyed::new` makes one, so a track cannot hold a key that is not its value's. `Tags` stores the keys beside the values, index for index, and `Tags::folded(name)` returns them. Collecting `(FieldName, Arc<str>)` folds each value; collecting `(FieldName, Keyed)` folds nothing.
- **The library folds once per distinct value.** `Interner::keyed` memoises one `Keyed` per distinct string, so `Metallica` is folded once however many tracks carry it, whether it came from a scan or from the start-up load. Each reader thread has its own interner during a scan, and the writer has one for the life of the library (ADR 0038).
- **Keys are derived data in memory.** They are not stored in the database, so changing the table or the fold needs no migration: the next start recomputes them.
- **Text in other scripts is folded and not transliterated.** `Аркона` folds to `аркона`, and `arkona` does not find it.

## Alternatives

- **Transliterate to ASCII with `any_ascii` 0.3.3 (ISC) or `deunicode` 1.6.2 (BSD-3-Clause).** One small crate, and Latin text would find Cyrillic and Greek names. But it romanises Japanese as Chinese, makes unrelated words collide, and gives no say over the result. Folding is predictable; transliteration is a guess.
- **`unicode-normalization` 0.1.26 and `std`'s lower-casing.** Fewer crates, but `to_lowercase` is not case folding (`ß` and a final sigma differ), and we would maintain the special cases ICU already has. The ICU graph is larger and is the maintained reference.
- **`icu_collator`,** which sorts as a language's readers expect. It is locale-dependent, and the language needs one stable key for matching and sorting that does not change with the machine's locale.
- **Fold at match time,** storing nothing. A query over 100,000 tracks would fold millions of values per keystroke.
- **Store keys in the database.** It would let the next start skip folding, but ties the file format to the fold, which would then need a migration each time the table changes.

## Consequences

- **Measured on 2026-11-28**, on an Apple M5 with 32 GB and macOS 27.2.1, with the Phase 5 `measure` example at 100,000 generated tracks of twelve tags each, before and after this change on the same machine:

  | Measure | Before | After | Budget |
  | --- | --- | --- | --- |
  | Start-up load | 434 ms, 475 ms | 539 ms, 644 ms, 646 ms | under 1 s |
  | Resident after the load | 126 MB | 171 MB | under 300 MB |
  | First scan of 100,000 files | 3.56 s | 3.49 s | recorded |
  | Second scan, nothing changed | 287 ms | 295 ms | recorded |
  | Example binary | 3,030,336 bytes | 3,162,480 bytes | none |

  The generated tags are ASCII, so these numbers do not include ICU's cost on non-ASCII text, which takes the slow path. A library with many such names loads somewhat slower.
- **The load is between a quarter and a half slower, and memory about a third larger.** Both budgets hold, and the load's margin is narrower than the memory's. Each distinct value costs an entry in the memo, and a key allocation when folding changes it.
- **`aeri-core` gains 44 crates and three direct dependencies.** Its compile time and the lockfile grow, and the four proc-macros are listed by name and version, so a new version fails the policy check until it is read.
- **Letters we do not map keep their form.** `ŀ` folds to `l·`, so `col·legi` finds `coŀlegi` and `collegi` does not. Turkish `ı` and `I` both fold to `i`, so Turkish names lose their distinction.
- **The fold is a property of the whole language.** A change to it changes what every saved query matches, and it is a new ADR.
- Folding twice giving the same key, and folding ignoring case, are checked by property tests over arbitrary text. They are not proved.
- Revisit if a real library shows a letter the table misses, if the memory is a problem on a larger library, or if matching across scripts is wanted.
