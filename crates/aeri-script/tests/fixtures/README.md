# aeri-script fixtures

One format or query per file (`.format`, `.query`), each ending in a newline that the tests strip. They are the tests' examples and the seeds the fuzz target starts from.

| File | What it holds |
| --- | --- |
| `columns.format` | A section and an alternative, as a playlist column would use |
| `track-line.format` | Plain fields, a property and surrounding text |
| `nested-sections.format` | A section inside a section |
| `escapes.format` | Braces, brackets and a backslash written with a backslash, and a string with an escaped quote |
| `quoted-and-numbers.format` | A backtick-quoted name, a negative number, and a property in upper case |
| `unicode.format` | A quoted non-ASCII name, and non-ASCII text and strings |
| `functions.format` | Nested calls, an alternative as an argument, and a call inside a section |
| `invalid-arity.format` | A call with too few arguments |
| `invalid-unclosed-section.format` | A `[` that is never closed |
| `invalid-function.format` | A call to a function that does not exist |
| `invalid-section-without-expression.format` | A section with no `{…}` of its own |
| `invalid-missing-alternative.format` | A `??` with nothing after it |
| `search-box.query` | Words, negation, a range and a sort |
| `grouped.query` | A quoted key value, `OR`, a group, `has:` and `limit:` |
| `braces.query` | Format expressions as keys, in `has:` and in `sort:` |
| `unicode.query` | Accented words, a phrase and `:=` |
| `invalid-directive-in-group.query` | A `sort:` inside parentheses |
| `invalid-unclosed-group.query` | A `(` that is never closed |
