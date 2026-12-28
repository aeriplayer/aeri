# aeri scripting

aeri has one small language with two forms. A **format** turns a track into text: a playlist column, a status line, the line `aeri search` prints. A **query** picks tracks and puts them in order: a search box, a library filter, an autoplaylist. Both read the same fields.

This page is the specification that the implementation is held to.

## Formats

Text is literal. Anything in braces is an expression.

```text
[{artist} — ]{title}
{num(tracknumber, 2)}. {title} ({length})
{year(date)} · {codec} {bitrate} kbps
```

| Write | To get |
| --- | --- |
| `{field}` | The field's value |
| `{a ?? b}` | `a` when it is present, otherwise `b`. Chains: `{a ?? b ?? c}` |
| `[ … ]` | The enclosed text, only when every `{…}` directly inside it is present |
| `name(arg, …)` inside braces | A function call |
| `"text"` inside braces | A string |
| `\{` `\}` `\[` `\]` `\\` outside braces | A literal `{`, `}`, `[`, `]` or `\` |

- **A field that is missing** renders as nothing. In `[{album} - ]{title}`, the album and the dash appear only when the track has an album.
- **A section must contain at least one `{…}` of its own**, because otherwise it could never be hidden. A section inside another never hides the one around it.
- **A literal bracket or brace takes a backslash,** inside a section and outside: `[ \[{country}\]]` gives ` [US]` when there is a country, and `\[{codec}\]` gives `[FLAC]`. Without one, a bracket opens or closes a section. A backslash before anything else is a mistake, so a backslash in your text is written twice.
- **Quote a format in single quotes,** in TOML (`format = '\[{codec}\]'`) and in the shell, so the backslashes arrive as you typed them.
- **A field with several values** displays them joined with `", "`. `join`, `first`, `nth` and `count` choose otherwise.
- **Spaces inside braces** do not matter. Spaces and line breaks outside them are text.
- **A terminal gets control characters escaped.** `aeri search` and `aeri play` show one in what a `{…}` gives as `\n` or `\u{1b}`, so that a tag or a file name cannot move the cursor or split a line. A tab you type outside braces stays a tab; one inside, such as the separator of a `join`, is escaped with the rest. Piped or written to a file, everything is printed as it is.
- **A mistake is an error, not output.** An unknown function, or the wrong number of arguments, is reported with the offending text underlined, and the format is not used.

### Fields

A field name is ASCII letters, digits and underscores, starting with a letter or an underscore, and ignores case: `{Artist}` is `{artist}`. A tag with any other name goes in backticks, and a backtick inside is written twice:

```text
{`musicbrainz album id`}
```

**Fallbacks.** A bare field name may stand for a chain: if `artist` is missing, aeri tries `albumartist`, then `composer`, then `performer`. The chains are in your `config.toml`: `$XDG_CONFIG_HOME/aeri/config.toml`, or `~/.config/aeri/config.toml` when that is unset, on macOS and Linux alike, or the file `--config` names. aeri writes it on first run with foobar2000's remappings, and after that only when you change a setting in aeri, changing only that and keeping your comments, so what you edit or delete stays that way. The defaults apply when the file has no `[fallbacks]` section, and deleting the file brings them back; an empty `[fallbacks]` section turns every fallback off. A file aeri cannot read stops it, with the line. The table can also be edited in the settings window, on its Fallbacks page. Changes take effect at the next start. Edit or delete any of them:

```toml
[fallbacks]
artist      = ["albumartist", "composer", "performer"]
albumartist = ["artist", "composer", "performer"]
album       = ["venue"]
title       = ["filename"]
```

A chain lists tags and properties and is never expanded further, so it cannot loop: with `a = ["b"]` and `b = ["a"]`, `{a}` tries `a`, then `b`, and stops. A chain applies everywhere the name does: formats, query keys, sorts and facets, and a bare word is also looked for in the tags the chains of the default search fields add. `raw(field)` is the override: exactly the tag, with no chain, even when a property has that name. It takes one field name, bare or in backticks, and nothing else. Write your own chain with `??`:

```text
{artist}                        the chain from config.toml
{raw(artist)}                   the ARTIST tag only
{raw(artist) ?? conductor}      a chain of your own
```

### Properties

A property is a value aeri computes from the file, or from the plays it has recorded. Its name is reserved: it wins over a tag of the same name, and `raw(bitrate)` reaches the tag.

| Property | Value |
| --- | --- |
| `path` | The full path, shown lossily if it is not UTF-8 |
| `filename` | The file name without its extension |
| `ext` | The extension, lower case |
| `directory` | The name of the parent directory |
| `length` | `m:ss`, or `h:mm:ss` from an hour up, rounded to the nearest second |
| `length_seconds` | Whole seconds, rounded the same way, so it always agrees with `length` |
| `samplerate` | Hertz |
| `channels`, `bitdepth` | A count, when the stream says |
| `bitrate` | Kilobits per second |
| `codec` | `FLAC` or `MP3` |
| `play_count` | How many times aeri has played the track, 0 for one never played |
| `last_played` | When the latest of those plays began, in local time, as `2026-12-22 14:03:05`; missing for a track never played |

A property is missing when it is unknown.

**Plays.** A track counts as played once half of it, or four minutes, whichever is less, has been heard; a track of unknown length needs four minutes. Time paused and parts skipped by seeking are not heard. It is counted when the track stops being heard: at its end, on a skip or stop, when the output fails, or when aeri quits. The track playing now shows its count from before this play.

- Never played is `play_count:=0`. `play_count:0` also finds 10 and 20, as `:` finds text that a value contains.

- Never played has no `last_played`, so `-has:last_played` finds those too.

- `last_played` is a date: `year`, `month` and `day` read it, and `last_played:2026-12` finds tracks last played in that month.

- `sort:last_played` orders by when the plays happened, so turning the clocks back does not reorder them. A sort format with text around it, such as `[{last_played}]`, orders by the local time as written. A change of time zone shows after a restart.

- Columns for `layout.toml`:

  ```toml
  { title = "Plays", format = "{play_count}", width = 60, align = "right" }
  { title = "Last played", format = "{last_played}", width = 150 }
  ```

- Autoplaylists of what was played last, and most:

  ```text
  aeri autoplaylist Recent "has:last_played sort:-last_played limit:50"
  aeri autoplaylist Favorites "play_count:>0 sort:-play_count limit:50"
  ```

### Numbers and dates

Numbers are whole numbers. Text becomes a number through its leading integer: `1995-03-01` is 1995 and `3/12` is 3. Text with no leading integer is not a number. Arithmetic saturates and dividing by zero gives nothing, so a format cannot fail while rendering.

A date is `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, optionally followed by a time set off by `T` or a space, which is ignored. Months are 1 to 12 and days 1 to 31, and a day is not checked against its month. Of several values, the first is read. There is no `year` field: `year(date)` is the year of the `DATE` tag.

### Functions

A function that tests something returns an empty text when true and nothing (missing) when false. A condition counts as true when it is present.

| Group | Functions |
| --- | --- |
| Logic | `if(cond, then)`, `if(cond, then, else)`, `and(…)`, `or(…)`, `not(x)`, `eq(a, b)`, `gt(a, b)`, `lt(a, b)` |
| Several values | `join(field, sep)`, `join(field, sep, last_sep)`, `first(field)`, `nth(field, n)` (from 1), `count(field)` |
| Text | `upper`, `lower`, `caps`, `trim`, `left(s, n)`, `right(s, n)`, `pad(s, n[, char])`, `pad_left(s, n[, char])`, `replace(s, from, to)`, `len(s)`, `strip_prefix(s[, prefix…])`, `swap_prefix(s[, prefix…])`, `abbr(s)` |
| Numbers | `num(n, width)`, `add`, `sub`, `mul`, `div`, `mod`, `min`, `max` |
| Dates | `year(d)`, `month(d)`, `day(d)` |
| Tags | `raw(field)` |

- `eq` compares text without regard to case, accents or letter variants, as search does. `gt` and `lt` compare numbers.
- **A word** is a run of letters and digits, so `Spider-Man` and `AC/DC` are two words each. An apostrophe between two letters or digits stays in the word: `don't` is one. `caps` makes the first letter of each word upper case and the rest lower case (`DON'T STOP` is `Don't Stop`), and leaves what is between words alone. `strip_prefix` and `swap_prefix` default to the prefixes `A` and `The`: `swap_prefix("The Wall")` is `Wall, The`.
- Lengths and positions count characters, not bytes, so a letter and its combining mark are two.
- **A function whose argument is missing gives nothing**, except `if`, `and`, `or` and `not`, which ask whether an argument is present. `if` evaluates only the branch it takes, and gives nothing when that branch is missing.
- **Widths are limited.** `pad`, `pad_left` and `num` give nothing for a width above 4096. A negative width or count is zero.
- `length` is a number of seconds that displays as `m:ss`, so `gt(length, 300)` works. Several values count as the first.
- `replace` is literal and case-sensitive, and an empty `from` changes nothing. `num(-5, 3)` is `-05`: the width includes the sign. `mod` takes the sign of its first argument, as Rust's `%` does.
- `strip_prefix` and `swap_prefix` look at the first word only, ignoring case and accents, and only when something follows it. `abbr` takes the first letter of each word and the whole number of a word that starts with a digit: `Blink 182` is `B182`, `AC/DC` is `AD`, `3rd Eye` is `3E`. `caps` and `abbr` use the words above, and neither was modeled on foobar2000, whose `$abbr` and `$caps` take a word to be whatever is between spaces.
- `pad`'s fill is the first character of its argument, or a space when it is empty.

## Path formats

`aeri rename` and `aeri move` build each file's path from its tags with a format. It is an ordinary format with these rules on top.

- **A `/` typed in the format separates folders.** A `/` that comes from a tag, or from anything inside braces, becomes `_`, so `AC/DC` never makes a folder. A `/` inside a section that is hidden goes with it.
- **aeri adds the file's own extension,** unchanged.
- **Names work on every common disk.** `\ : * ? " < > |` and control characters become `_`, as do a leading dot, a trailing dot or space, and a name Windows reserves (`CON`, `NUL`, `COM1` and the like, whatever follows a dot). So `What's Going On?` is `What's Going On_`. Names are written in composed Unicode (NFC).
- **A name longer than 255 bytes is cut** at a character boundary, before the extension.
- **An empty folder or file name is refused,** naming the track.
- **Two files with the same destination are refused,** both named. Destinations are compared ignoring case and Unicode form. No file is ever replaced.
- **A folder whose name differs only in case or Unicode form keeps its name,** and the file stays in it.

**Rename** keeps the file in its folder and uses the last part of the path. **Move** puts the whole path under the library folder the track is in (the outermost one, when folders are inside one another), or under the folder `--to` gives.

A move also takes a folder's other files, such as covers, logs and booklets, when every audio file in the folder and below it moves and its subfolders keep their names. "Every audio file" means those on the disk, in the library or not. Otherwise they stay, and the preview says so. Folders the move leaves empty are removed; a `.DS_Store` counts as nothing. Both happen only inside a library folder, never to the library folder itself. Rename does neither.

The format is `--format`, or else `format` in the `[files]` section of `config.toml` (see [Fields](#fields) for where that file is). A missing section takes the default:

```toml
[files]
format = '{albumartist}[ \[{country}\]]/[({date}) ]{album} \[{codec}\]/[{if(gt(totaldiscs, 1), discnumber)}.][{num(tracknumber, 2)} ]{title}'
```

It gives `Nails/(2024) Every Bridge Burning [FLAC]/01 Imposing Will.flac`. The country is the `COUNTRY` tag, the disc number appears only when `TOTALDISCS` is above 1, and a track without a `DATE` leaves it out, brackets included.

## Queries

```text
radiohead -live date:1995..2000 sort:date
artist:"sigur rós" OR genre:ambient
motorhead has:rating limit:25
```

| Write | Matches |
| --- | --- |
| `word`, `"two words"` | Tracks with that text in the artist, title, album, album artist, performer, composer, genre, comment or path |
| `field:text` | Tracks where any value of the field contains the text |
| `field:=text` | Tracks where any value of the field is the text |
| `field:>n`, `>=`, `<`, `<=` | Tracks where the field, read as a number, compares so |
| `field:a..b` | Tracks where the field, read as a number, is from `a` to `b` inclusive |
| `has:field` | Tracks that have the field |
| `-term` | Tracks `term` does not match |
| `a OR b` | Tracks either matches |
| `( … )` | Grouping |
| `sort:field`, `sort:-field` | Order the result, ascending or descending. May be repeated: earlier sorts win |
| `limit:n` | Keep the first `n`, after sorting |

- **Terms side by side must all match.** `OR` must be upper case, and it binds tighter than the space: `a b OR c` means `a` and (`b` or `c`). Use parentheses for anything else.
- **Matching ignores case, accents and letter variants.** `motorhead` finds `Motörhead`, `dodheimsgard` finds `Dødheimsgard`, and `mgla` finds `Mgła`. Other scripts are not transliterated: `arkona` does not find `Аркона`.
- **A field in a query is the same name as in a format**, chain and all. `{raw(artist)}:metallica` uses the tag alone. Any key may be a format expression in braces: `{year(date)}:<1970`.
- **A directive** (`sort:` or `limit:`) may appear anywhere at the top level, and not inside parentheses or after `-`.
- **A word may contain a colon** (`12:30`) unless what is before it is a plain name (`artist:`).
- **`key:a..b`** needs two whole numbers. Anything else, such as `title:wait..what`, is text to find. A quoted value is always text, and so is a word after `=`.
- **A comparison reads each value's leading integer**, and `length` as its seconds, so `length:>300` finds tracks over five minutes. Several values match when any one does.
- **A word cannot start with `-`**: a `-` before a word, phrase, `key:value` or group negates it. Search for text with a leading dash by quoting it.
- **`OR`, `sort:` and `limit:` are keywords** only in the spelling shown (`OR` upper case; `sort:` and `limit:` in any case, as the key of a pair). `limit:` may appear once. A `limit:` of 0 is refused.
- **The empty query** matches every track.
- **Sorting** compares text without regard to case or accents, and compares runs of digits as numbers, so `2` sorts before `10`. A track without the key sorts last, ascending or descending. Tracks that tie stay in library order.

## On the command line

```text
aeri search "radiohead -live sort:date"
aeri search "motorhead" --format "{year(date)} {title}"
aeri autoplaylist Quiet "genre:ambient -has:rating"
aeri play --format "{artist}: {title}"
```

- `search` prints each match, rendered, one per line, in the query's order. The default format is `[{artist} — ]{title}`, so a track with no title is named by its file, without the extension.
- `autoplaylist` makes a playlist that the query fills and keeps current, and makes it the one `aeri play` plays.
- `play --format` sets how each track is named when it starts.
- Quote the query so the shell passes it as one argument. It may start with `-`, as in `aeri search "-has:last_played"`; only `-h` is taken for help, so a query that is just that follows `--`. A mistake in a format or query is printed with the offending text underlined, and the command fails:

```text
error: unknown function `shout`
  {shout(artist)}
   ^^^^^
```

The carets are placed by display width, so wide characters (Chinese, Japanese, Korean) before the mistake take two columns and a combining mark none.

## Coming from foobar2000

| foobar2000 | aeri |
| --- | --- |
| `%artist% - %title%` | `{artist} - {title}` |
| `[%album% - ]%title%` | `[{album} - ]{title}` |
| `$if2(%title%,%filename%)` | `{title ?? filename}` |
| `$num(%tracknumber%,2)` | `{num(tracknumber, 2)}` |
| `$meta(artist)` | `{raw(artist)}` |
| `$meta_sep(artist, / )` | `{join(artist, " / ")}` |
| `$upper(%title%)`, `$lower(…)` | `{upper(title)}`, `{lower(title)}` |
| `$left(%title%,10)` | `{left(title, 10)}` |
| `$year(%date%)` | `{year(date)}` |
| `%length%`, `%bitrate%`, `%codec%` | `{length}`, `{bitrate}`, `{codec}` |
| `%album artist%` | `{albumartist}` |
| `$put(a,x)` and `$get(a)` | Not offered; use `??` and nesting |
| `artist HAS metallica` | `artist:metallica` |
| `artist IS Metallica` | `artist:=metallica` |
| `genre MISSING`, `genre PRESENT` | `-has:genre`, `has:genre` |
| `rating GREATER 3` | `rating:>3` |
| `%date% DURING 1990` | `date:1990`; `date:1990..1999` for a range |
| `a AND b`, `a OR b`, `NOT a` | `a b`, `a OR b`, `-a` |
| `ALL` | The empty query |
| `… SORT BY %date%` | `… sort:date` |
| `… SORT DESCENDING BY %date%` | `… sort:-date` |

Not in aeri: variables, `$rand`, relative dates (`DURING LAST 2 WEEKS`), and regular expressions. foobar2000 prints a formatting error into its output; aeri refuses the format and says where the mistake is.
