# ADR 0051 — Cover art is read on demand and never stored

- **Status:** Accepted
- **Date:** 2026-11-29

## Context

The Phase 7 brief (D9, accepted by the owner on 2026-11-29) shows the current track's cover. On 2026-11-29 the owner asked for `.jpg`, `.jxl` and `.png`.

Checked on 2026-11-29:

- `symphonia` 0.6.1 hands a file's pictures over as `MetadataContainer::visuals`: each `Visual` has `usage: Option<StandardVisualKey>` (`FrontCover` among the keys), `media_type: Option<String>` and `data`. `MetadataOptions::limit_visual_bytes` caps a picture's size, and the default `Limit::Default` is the reader's own choice.
- GPUI's image support (the `image` crate at 0.25.x, with its listed formats) has no JPEG XL. A bare JPEG XL codestream starts `FF 0A`; a container starts with the 12 bytes `00 00 00 0C 4A 58 4C 20 0D 0A 87 0A` (libjxl's format overview, the IANA registration of `image/jxl`, the Library of Congress format description).
- The library already opens files read-only (ADR 0030) and keeps no pictures.

## Decision

- **`Player::cover(&Track)` is async and returns `Option<Cover>`,** read when asked and never stored in the database or kept in a cache. `Library::cover(path)` does the work on a thread of its own, named `aeri-cover`, never the player thread or the writer. A track whose source is not a file has none.
- **Embedded first, because it travels with the file:** the first picture marked `FrontCover` whose bytes are a supported image. Failing that, a file in the track's directory named `cover`, `folder` or `front`, with the extension `jpg`, `jxl` or `png`, in that order of names and then of extensions, matched without regard to case. The lists are constants this phase, so `config.toml` gains no section.
- **A `Cover` holds the bytes and a `CoverFormat`:** `Jpeg`, `Png` or `Jxl`. The format is read from the bytes' signature, not from the media type or the extension, which files get wrong; a candidate that matches none is skipped. JPEG is `FF D8 FF`, PNG its eight-byte signature, JPEG XL the two signatures above.
- **aeri decodes nothing.** The GUI decodes JPEG and PNG with GPUI. JPEG XL needs a decoder crate, a new dependency that is the owner's call at Step 10; `jxl-oxide` 0.12.6 (MIT OR Apache-2.0) and `jxl` 0.8.0 (BSD-3-Clause) exist, neither read yet.
- **A picture larger than 16 MiB is skipped,** embedded (through `limit_visual_bytes`) or as a file.

## Alternatives

- **Store covers in the database or a cache directory.** It needs invalidation when a file changes, and nothing has measured a read as slow.
- **Extract at scan time.** The scan of 100,000 files would read every picture to serve the one on screen.
- **Decode in `aeri-library`.** It would put a decoder, and for JPEG XL a new dependency, below every frontend.
- **Trust the media type.** ID3 and FLAC pictures carry wrong or empty ones.

## Consequences

- **Every track change reads the file again** for its cover. It is not measured; a cache waits for a measurement.
- Only the front cover is used, and `.jpeg` is not looked for. A file that marks its cover with another picture type shows none.
- A JPEG XL cover is found and returned but not shown until the GUI has a decoder.
- Revisit when: a measurement shows the read is slow, users want other names or sources, or the owner picks a JPEG XL decoder.

## Currently unverifiable

- **Real files with unusual pictures** (a wrong media type, a truncated image) beyond the fixtures built in the tests.
- **JPEG XL on screen,** until a decoder is chosen.
