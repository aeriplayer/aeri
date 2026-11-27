# ADR 0033 — Tags are read with symphonia, and bitrate is computed from the file

- **Status:** Accepted; where a FLAC file's audio starts now comes from `symphonia` ([ADR 0035](0035-use-the-ecosystems-tool-where-one-exists.md))
- **Date:** 2026-11-18

## Context

The phase 5 brief (D5) named `lofty` for reading tags. A reader was built on `lofty` 0.25.5 and worked on every fixture, but `cargo deny` rejects the dependency, and the project's rule is that a failing check changes the code (AGENTS.md rule 3):

- `paste`, which `lofty` always pulls in, has a build script that `deny.toml` does not allow, and carries the unmaintained-crate advisory RUSTSEC-2024-0436.
- `lofty` does not compile with `default-features = false`: a source file for compressed ID3 frames refers to types imported only under `id3v2_compression_support`. Enabling it adds a decompression crate and, through it, `crc32fast`, which has a build script too.

The alternative needs no exception: `symphonia` is already a dependency ([ADR 0007](0007-symphonia-flac-mp3-first.md), [ADR 0014](0014-mpl-2-0-for-symphonia.md)) and reads the same tags.

### Facts checked

Run against the fixtures of `aeri-library` and `aeri-decode`, on `symphonia` 0.6.1:

- **Raw tags keep the file's own key**, with its case: `ARTIST`, `Mood Ring`, `ReplayGain_Track_Gain`, `TIT2`, `TYER`.
- **A `TXXX` frame's description** arrives as a `DESCRIPTION` sub-field, and a `COMM` frame's language and description as `LANGUAGE` and `SHORT_DESCRIPTION`.
- **ID3v2.4 NUL-separated values** arrive as a list of strings; **ID3v2.3 UTF-16 text** decodes; a v2.3 year arrives as `TYER`.
- **`TRCK` and `TPOS` arrive twice** each, once for the number and once for the total, both carrying the whole `3/12`.
- **A value that is not UTF-8** arrives with each bad byte replaced by U+FFFD. The original bytes are not available.
- **MP3 length is exact** (4410 frames for 0.1 s): the decoder's trimming of encoder delay applies, where `lofty` reported 131 ms.
- **`symphonia` reports no bitrate.**
- **A tag that cannot be parsed can fail the whole file.** A tag cut short ends the probe with an end-of-file error, and there is no option to skip tags and keep the audio.
- **Not checked:** APE tags, ID3v2.2, and how a library of real files behaves; only the generated fixtures were run.

## Decision

- **`aeri-library` reads tags and stream properties through `symphonia`**, with the workspace's existing features (`flac`, `id3v2`, `mp3`). `lofty` is not used and is removed from the workspace. No `deny.toml` exception is added.
- **ID3v1 is not read.** A file with only an ID3v1 tag has its properties and no tags. This replaces the ID3v1 rule of [ADR 0031](0031-track-metadata-shape-names-and-schema.md).
- **ID3v2.3 dates:** `TYER` fills `DATE` when `TDRC` is absent, with `TDRC` first in the table.
- **A damaged value is kept as `symphonia` decoded it**, with U+FFFD in place of each bad byte, instead of being dropped. aeri never rewrites the file (ADR 0030), so the damage stays visible and searchable in aeri's own database, which is what a library health report needs to find it. This replaces the brief's "dropped with a warning".
- **Duration, sample rate, channels, and bit depth come from `symphonia`.** Bitrate is computed by aeri: the bytes of audio in the file, times eight, over the duration. The audio bytes are the file's size less the ID3v2 tag at the start (its length is in its 10-byte header, plus 10 for a footer) or the FLAC metadata blocks (a walk of block headers), and less a 128-byte ID3v1 trailer when the file ends in one. It is an average, as for any variable-bitrate file.
- **The reader's raw entries keep their shape:** the key as spelled, a name when no rule matches, and the value. The mapping rules do not depend on which parser produced them, so a parser of our own can replace `symphonia`'s tag reading later without touching them.

## Consequences

- **One parser for playback and the library.** The two-readers risk the brief recorded in D10 is gone: the decoder and the library see the same tag text.
- **No bitrate from the container**, so it is ours to get right and to test: tagged and untagged copies of the same audio must report the same figure, and a cover picture must not inflate it.
- **A file whose tag breaks the container parse is unreadable**, not "a track with no tags". `lofty` recovered from some of these; `symphonia` does not, and the reader reports such a file as corrupt. The scan counts it as unreadable.
- **Lossy decoding hides which encoding the text really was.** Most invalid-UTF-8 tags are Latin-1 or Windows-1252, and recovering them needs the raw bytes. That is a reason to write a tag parser of our own, if one is ever written (for example for tag writing); it is not planned.
- **`TRCK` and `TPOS` duplicates must be collapsed** by the reader, since each arrives twice.
- ADR 0031's text still lists `lofty` as one of its sources for the mapping; that record of what was checked at the time stands.
- Revisit if `symphonia` drops a tag the library needs, or if real libraries show many files failing to probe because of their tags.
