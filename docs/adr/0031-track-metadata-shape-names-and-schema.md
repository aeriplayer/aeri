# ADR 0031 — Tags are normalised to one name per field; the library schema keeps the file's own key

- **Status:** Accepted; its ID3v1 rule and its choice of `lofty` as the tag parser are superseded by [ADR 0033](0033-tags-are-read-with-symphonia-and-bitrate-is-computed.md), and its "no migration crate" by [ADR 0035](0035-use-the-ecosystems-tool-where-one-exists.md)
- **Date:** 2026-11-17

## Context

[ADR 0009](0009-open-tag-metadata.md) decided that a track's metadata is an open, multi-value tag map and deferred its exact shape, name normalisation, and SQLite schema to the library phase. It is not superseded: this ADR fills it in.

foobar2000 is the starting point, not the specification. aeri is for curating a library as well as playing it, so where foobar2000's conventions are awkward, aeri takes the cleaner design and records the cost. Two forces follow:

- **One name per concept.** Scripts, columns, and queries should address a field by exactly one name, whichever format the file came from.
- **Overridable defaults.** The mapping from file keys to names is aeri's default, not a fact about the files, so it must be changeable later without re-reading every file (ADR 0030: derived data lives in aeri's database, the files are never touched).

### Sources checked

- **`lofty` 0.25.5**, read from its source: the key tables `VORBIS_MAP` and `ID3V2_MAP` in `src/tag/item.rs`; `Probe::open` in `src/probe.rs`, which opens a file with `.read(true)` only (only `save_to_path` opens read/write); `VorbisComments::items()` in `src/ogg/tag.rs`; the ID3v2 `TXXX` handling and the NUL multi-value separator in `src/id3/v2/tag.rs`.
- **fooyin** (GPL-3.0), `src/core/engine/tagdefs.h` and `taglibparser.cpp`, read for which key spellings real files carry. Only key names were taken; none of its code was copied or translated.
- **Not checked:** foobar2000's own documentation. The Hydrogenaudio wiki returned 403 to automated requests, and no other copy was read. Nothing below claims to match foobar2000's documented names; where a name follows foobar2000, that is from memory and the claim is unverified.

What `lofty` showed that shapes the design: its format-independent `ItemKey` enum is closed, with no variant for an arbitrary key, so reading through the generic `Tag` would drop a user's `MOOD`-like custom field. The format-specific tags (`VorbisComments`, `Id3v2Tag`) expose every key, so they are what `aeri-library` reads.

## Decision

### The `Track` shape (D1)

`aeri-core` keeps `Track`: a source, typed `AudioProperties`, and `Tags`. `Tags` is a sorted boxed slice of `(FieldName, values)` searched by binary search; a track carries a dozen or two fields, where that beats hashing and costs less memory. Values keep the order the file gave them. The typed accessors (`title()`, `artist()`, …) are views over the map, not a second store. Only reading tags from files lives in `aeri-library`.

### One name per field (D2)

- A field name is **ASCII upper case**, compared and ordered in that form. Non-ASCII letters in a name are left as they are.
- Each field has **one canonical name**. Scripts and queries see only that name.
- **The reader table may accept several native keys for one field.** Files in the wild spell the same field several ways; that is a fact about files and stays in the reader's table. It is never visible to scripts, and aeri never writes these keys (ADR 0030).
- **If one file carries two keys for the same field**, the first in the table's order fills the canonical field. The others are not dropped: each stays as an ordinary field under its own upper-cased native name, so nothing is lost and a later library health report can list the disagreement.
- **A key with no mapping keeps its native name**, upper-cased, so `%mood%` works on a field aeri has never heard of.
- **Where a field is derived, it is not stored.** There is no `YEAR` field: the year is a function of `DATE`, for the script language to provide. A file's own `YEAR` key stays an ordinary, unmapped field.
- **A number and its total are two fields**: `TRACKNUMBER` and `TOTALTRACKS`, `DISCNUMBER` and `TOTALDISCS`. An ID3 `TRCK` or `TPOS` value of `3/12` is split on reading. The slash form is never stored.
- **ID3v1 is read only when a file has no ID3v2 tag.** When both exist, ID3v2 wins and ID3v1 is ignored.

This departs from the brief's D2 in one place, agreed with the owner on 2026-11-17: the album artist is **`ALBUMARTIST`**, one word, not a spaced name. That is what Vorbis comments, MusicBrainz Picard, and most taggers write, and it needs no quoting in the script language. The cost is that a foobar2000 user's `%album artist%` does not carry over; if foobar2000 script compatibility is wanted later, it belongs in the script language's import, not in the stored name.

### The mapping (FLAC and MP3)

Reader table, in precedence order within a cell. Vorbis comment keys match case-insensitively. An ID3v2 `TXXX` frame is matched by its description, case-insensitively.

| Field | Vorbis comment keys | ID3v2 frames and `TXXX` descriptions |
| --- | --- | --- |
| `TITLE` | `TITLE` | `TIT2` |
| `ARTIST` | `ARTIST` | `TPE1` |
| `ALBUM` | `ALBUM` | `TALB` |
| `ALBUMARTIST` | `ALBUMARTIST`, `ALBUM ARTIST` | `TPE2`, `TXXX:ALBUMARTIST`, `TXXX:ALBUM ARTIST` |
| `DATE` | `DATE` | `TDRC` (ID3v2.3 `TYER`/`TDAT` after `lofty`'s upgrade; not read in source yet) |
| `GENRE` | `GENRE` | `TCON` |
| `TRACKNUMBER` | `TRACKNUMBER` | `TRCK`, the part before `/` |
| `TOTALTRACKS` | `TOTALTRACKS`, `TRACKTOTAL` | `TRCK`, the part after `/` |
| `DISCNUMBER` | `DISCNUMBER` | `TPOS`, the part before `/` |
| `TOTALDISCS` | `TOTALDISCS`, `DISCTOTAL` | `TPOS`, the part after `/` |
| `DISCSUBTITLE` | `DISCSUBTITLE` | `TSST` |
| `COMPOSER` | `COMPOSER` | `TCOM` |
| `PERFORMER` | `PERFORMER` | none in `lofty`'s table; not mapped |
| `COMMENT` | `COMMENT` | `COMM` |
| `REPLAYGAIN_TRACK_GAIN`, `REPLAYGAIN_TRACK_PEAK`, `REPLAYGAIN_ALBUM_GAIN`, `REPLAYGAIN_ALBUM_PEAK` | the same names | `TXXX` with the same descriptions |

- `COMMENT` and Vorbis `DESCRIPTION` stay separate fields, as `lofty` keeps them.
- fooyin also accepts `TRACK`, `DISC`, and underscore-less ReplayGain spellings such as `REPLAYGAIN_TRACKGAIN`. They are not mapped; they stay ordinary fields. Playback takes ReplayGain from the decoder in this phase (ADR 0022), so nothing audible depends on them.
- Step 4 settles, against the fixtures, how several `COMM` frames (they carry a language and a description) become values of `COMMENT`.

### Multiple values

One field holds one or more values in file order. Repeated Vorbis comments become several values. An ID3v2 text frame's NUL-separated values become several values; `lofty`'s accessors join them with `/`, so the library reads the frames, not the accessors.

### The schema and its versioning (D3)

The schema is the one in the phase 5 brief, with one change: `tag` gains `source_key`.

```sql
CREATE TABLE tag (
    track_id   INTEGER NOT NULL REFERENCES track (id) ON DELETE CASCADE,
    field      TEXT    NOT NULL,   -- canonical name, or the upper-cased native name
    ordinal    INTEGER NOT NULL,
    value      TEXT    NOT NULL,
    source_key TEXT    NOT NULL,   -- the key as the file spelled it
    PRIMARY KEY (track_id, field, ordinal)
) STRICT, WITHOUT ROWID;
```

- **`source_key` is what makes the mapping overridable.** The snapshot holds only canonical names. If the mapping changes, the library rebuilds the snapshot from the database; no file is read again.
- **The schema is versioned with `PRAGMA user_version`** and a list of migration functions applied in order at open, each inside one transaction. No migration crate. A database from a newer aeri is an error, never a downgrade.
- **Paths are stored as raw bytes**, because a Linux path need not be UTF-8.

### A track's identity (D4)

A track is its **path**. A file is unchanged when its size and modification time both equal the stored ones (equal, not "not newer", so a file restored from backup with an older time is still noticed). A file that disappears is marked missing, never deleted; playlists keep their entries, and a file that comes back is found again. A move is a missing file plus a new one; recognising a move by content is curation work for later.

### Reserved, not built this phase

- **Typed dates.** `DATE` is stored as the text the file holds. A typed partial date (year, year and month, or a full date) for sorting and grouping is derived data, added later by a migration, with the raw text kept.
- **Unicode normalisation.** macOS tends to produce decomposed text and many taggers composed text, so one artist can appear as two. A normalised comparison key, derived and stored beside the raw value, is the planned fix. It needs a dependency this ADR does not add; it is proposed to the owner when it is built.

## Consequences

- Scripts address every field by one name. A user's files are never rewritten to achieve that (ADR 0030).
- **A foobar2000 user's existing scripts are not portable by default**, because of `ALBUMARTIST` and the dropped `YEAR`. That is accepted.
- **Reading through the format-specific tags is more code** than the generic `Tag` and means maintaining our own key table per format. In return, no field is lost.
- `source_key` adds a string to every tag row. aeri interns strings, so equal keys share one allocation on load, and the database cost is one repeated short text per row.
- An ID3 `TRCK` split into two fields cannot be undone from the database, so an override cannot change how the split works. Accepted.
- `ID3v1` is ignored when ID3v2 exists, so a file whose v1 tag is the only correct one loses it. Accepted as the simpler rule.
- Modification times on some filesystems (FAT and exFAT keep two-second resolution) can differ after a copy, which makes every file look changed and re-reads it. That is slow but never wrong.
- **Not verified:** that `lofty` reads each fixture as the table says (Step 4 does), how `TYER`/`TDAT` upgrade, foobar2000's own field names, and that SQLite's bundled version supports `STRICT` (checked when `rusqlite` is added).
- Revisit if a real library shows a field the table gets wrong, or if the 100,000-track measurement (Step 6) shows the tag table's size is a problem.
