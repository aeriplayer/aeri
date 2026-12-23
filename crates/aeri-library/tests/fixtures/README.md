# aeri-library fixtures

Each file is a tenth of a second of a 440 Hz stereo sine at 44.1 kHz, with the tags the test needs. The audio comes from two base files made with FFmpeg 9.0.2; `generate.py` (Python 3, standard library only) writes every tag as raw bytes, so a file can hold what no tagging tool would write: an invalid UTF-8 value, a frame that overruns its tag. The output is byte-identical across runs.

```bash
BASE=$(mktemp -d)

ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.1" -ac 2 \
  -map_metadata -1 -fflags +bitexact -flags:a +bitexact -c:a flac "$BASE/base.flac"

ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.1" -ac 2 \
  -map_metadata -1 -fflags +bitexact -flags:a +bitexact -c:a libmp3lame -b:a 128k "$BASE/base.mp3"

python3 -I generate.py "$BASE/base.flac" "$BASE/base.mp3" .
```

| File | What it holds |
| --- | --- |
| `no-tags.flac`, `no-tags.mp3` | The audio and nothing else |
| `id3v1-only.mp3` | An ID3v1 tag and no ID3v2 tag; aeri does not read ID3v1 |
| `id3v23-utf16.mp3` | ID3v2.3 with UTF-16 text, a `TYER` year, and `TRCK`/`TPOS` pairs |
| `id3v24-multi-artist.mp3` | ID3v2.4 with NUL-separated artists, a `TXXX` that loses to `TPE2`, a custom `TXXX`, and a described `COMM` frame |
| `id3v22.mp3` | ID3v2.2, whose frame ids have three letters: the common text frames, the date and genre frames, `COM`, `TXX`, `ULT` and a `PIC` front cover |
| `id3v23-legacy.mp3` | ID3v2.3 with the frames ID3v2.4 replaced: `TYER`, `TDAT` and `TIME` for one date, `TCON` referring to two ID3v1 genres, `TSOP`, `TRDA` and `TSIZ` |
| `id3v24-genres.mp3` | A `TCON` holding three values: a genre number, a reference followed by text, and a name |
| `id3-v1-and-v2-disagree.mp3` | An ID3v2 tag and an ID3v1 trailer with different titles and artists; only the ID3v2 tag is read |
| `corrupt-frame.mp3` | An ID3v2.4 frame whose size overruns the tag, ahead of intact audio |
| `truncated-tag.mp3` | An ID3v2.4 tag cut short, with no audio after it; the file is corrupt |
| `flac-repeated-artist.flac` | Repeated `ARTIST` comments, mixed-case keys, and both spellings of the album artist and of the track total |
| `custom-field.flac` | A repeated custom field, a custom field with a space, and a mixed-case ReplayGain key |
| `cover-embedded.flac`, `cover-embedded.mp3` | A 2x2 red PNG as the front cover (a FLAC `PICTURE` block, an ID3v2.3 `APIC` frame) |
| `cover-back-only.flac` | The same PNG, marked as the back cover |
| `invalid-utf8.flac` | One comment whose value is not UTF-8, between two that are; the bad bytes read as U+FFFD |
| `mp3-v1-ape.mp3` | An ID3v2.4 tag, then an APE tag with a ReplayGain value and an ID3v1 tag after the audio |
| `flac-picard-totals.flac` | Both spellings of the track total with the same value, a lower-case key, and a track number with a leading zero |
| `id3v24-variant-only.mp3` | An album artist in `TXXX:ALBUMARTIST` alone |
| `id3v24-unread-frames.mp3` | `APIC`, `PRIV`, `UFID`, `POPM`, `USLT`, `WXXX` and `GEOB` frames |
| `flac-with-id3v2.flac` | An ID3v2 tag in front of a FLAC with its own comments and picture |
| `cover-in-comment.flac` | A picture in a `METADATA_BLOCK_PICTURE` comment |
| `png-cover-overflow.mp3` | A damaged ID3 tag whose indexed PNG cover declares a chunk length near 4 GiB; the file is corrupt |

The ReplayGain fixtures of `aeri-decode` (`sine-rg.flac`, `sine-rg.mp3`, `sine-rg-bad.flac`) and its `not-audio.flac` are read from there, so the two readers are pinned against the same files.
