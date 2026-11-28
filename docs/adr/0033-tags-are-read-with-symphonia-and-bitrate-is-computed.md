# ADR 0033 — Tags are read with symphonia, and bitrate is computed from the file

- **Status:** Accepted
- **Date:** 2026-11-18

## Context

`aeri-library` reads a file's tags and stream properties. `symphonia` is already a dependency ([ADR 0007](0007-symphonia-flac-mp3-first.md), [ADR 0014](0014-mpl-2-0-for-symphonia.md)) and decodes the same files, so one parser serves playback and the library, and the two cannot disagree about a tag.

### Facts checked

Against the fixtures of `aeri-library` and `aeri-decode`, on `symphonia` 0.6.1:

- **Raw tags keep the file's own key**, with its case: `ARTIST`, `Mood Ring`, `ReplayGain_Track_Gain`, `TIT2`, `TYER`.
- **A `TXXX` frame's description** arrives as a `DESCRIPTION` sub-field, and a `COMM` frame's language and description as `LANGUAGE` and `SHORT_DESCRIPTION`.
- **ID3v2.4 NUL-separated values** arrive as a list of strings; **ID3v2.3 UTF-16 text** decodes; a v2.3 year arrives as `TYER`.
- **`TRCK` and `TPOS` arrive twice** each, once for the number and once for the total, both carrying the whole `3/12`.
- **A value that is not UTF-8** arrives with each bad byte replaced by U+FFFD. The original bytes are not available.
- **MP3 length is exact** (4410 frames for 0.1 s): the decoder's trimming of encoder delay applies.
- **`symphonia` reports no bitrate.**
- **After probing, a FLAC reader stands exactly at the end of the metadata blocks** (all four FLAC fixtures); an MP3 reader stands one frame past the start of the audio (417 bytes in every fixture).
- **A tag that cannot be parsed can fail the whole file.** A tag cut short ends the probe with an end-of-file error, and there is no option to skip tags and keep the audio.
- **Not checked:** APE tags, ID3v2.2, and how a library of real files behaves; only the generated fixtures were run.

## Decision

- **`aeri-library` reads tags and stream properties through `symphonia`**, with the workspace's existing features (`flac`, `id3v2`, `mp3`).
- **ID3v1 is not read.** A file with only an ID3v1 tag has its properties and no tags.
- **ID3v2.3 dates:** `TYER` fills `DATE` when `TDRC` is absent, with `TDRC` first in the table.
- **A damaged value is kept as `symphonia` decoded it**, with U+FFFD in place of each bad byte, instead of being dropped. aeri never rewrites the file (ADR 0030), so the damage stays visible and searchable in aeri's own database, which is what a library health report needs to find it.
- **Duration, sample rate, channels, and bit depth come from `symphonia`.** Bitrate is computed by aeri: the bytes of audio in the file, times eight, over the duration, an average as for any variable-bitrate file. Where the audio starts comes from `symphonia`'s position after probing for FLAC, and from the length in the 10-byte `ID3v2` header (plus 10 for a footer) for MP3. A 128-byte ID3v1 trailer is not audio.
- **The reader's raw entries keep their shape:** the key as spelled, a name when no rule matches, and the value. The mapping rules do not depend on which parser produced them.

Other parsers were considered and set aside: `lofty` does not build with default features off (and its dependencies add a build script and an unmaintained-crate advisory); `id3` pulls in a decompression crate and through it `crc32fast`, which has a build script; `metaflac`'s `skip_metadata` returns the rest of the file as a `Vec<u8>`; `mpeg-audio-header` reads every frame.

## Consequences

- **No bitrate from the container**, so it is ours to get right and to test: tagged and untagged copies of the same audio must report the same figure, and a cover picture must not inflate it.
- **A file whose tag breaks the container parse is unreadable**, not "a track with no tags". The reader reports it as corrupt and the scan counts it as unreadable.
- **Lossy decoding hides which encoding the text really was.** Most invalid-UTF-8 tags are Latin-1 or Windows-1252, and recovering them needs the raw bytes. That would be a reason to write a tag parser of our own if one is ever needed (for tag writing, say); it is not planned.
- **`TRCK` and `TPOS` duplicates must be collapsed** by the reader, since each arrives twice.
- Revisit if `symphonia` drops a tag the library needs, or if real libraries show many files failing to probe because of their tags.
