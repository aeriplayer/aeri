# aeri — Roadmap

Phases run from scaffolding to a foobar2000-class desktop player ([ADR 0001](adr/0001-desktop-player-scope.md)). Each phase ends in something usable. Rationale lives in [`ARCHITECTURE.md`](ARCHITECTURE.md) and the ADRs.

---

## Phase 0 — Scaffolding ✓

> Workspace exists, all crates compile.

- [x] Cargo workspace, `[workspace.dependencies]`, `[workspace.lints]`
- [x] `rust-toolchain.toml`, `rustfmt.toml`, `dist-workspace.toml`
- [x] `LICENSE-MIT`, `LICENSE-APACHE`, `COPYRIGHT`
- [x] `docs/ARCHITECTURE.md`

---

## Phase 1 — Infrastructure ✓

> CI green on all targets; release pipeline wired.

- [x] GitHub Actions on `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`
- [x] prek hooks for lints, tests, docs, and dependency policy, run from CI
- [x] `cargo-dist` skeleton

---

## Phase 2 — Core playback types ✓

> `aeri-core` defines what playback needs, and nothing more.

Small enough to fold into the start of Phase 3. Both phases are specified step by step in [`design/phase-2-3-playback.md`](design/phase-2-3-playback.md).

- [x] `SampleRate`, `Channels`, `StreamSpec`
- [x] Minimal `Track`: source, duration, optional title / artist / album ([ADR 0009](adr/0009-open-tag-metadata.md))
- [x] `PlaybackState`: stopped, or active with transport, position, and output spec
- [x] Unit tests for the type invariants

---

## Phase 3 — First audio ✓

> `aeri play file.flac` produces sound. The decoder, engine, and sink are proven to compose.

- [x] `OutputSink` trait and `FakeSink` in `aeri-audio`
- [x] `aeri-decode`: `Decoder` over symphonia; FLAC and MP3 ([ADR 0007](adr/0007-symphonia-flac-mp3-first.md))
- [x] `aeri-audio`: `CoreAudioSink`, the real-time thread, `rtrb` ring buffer, atomics for paused and flush ([ADR 0003](adr/0003-native-output-backends.md))
- [x] `aeri-audio`: `PipeWireSink`; report the negotiated rate, as a log line for now ([ADR 0019](adr/0019-pipewire-stream-on-its-own-loop.md))
- [x] `aeri-engine`: the playback actor ([ADR 0004](adr/0004-engine-is-an-actor.md)) with a current track and a next slot ([ADR 0005](adr/0005-engine-plays-current-and-next.md))
- [x] `aeri-cli`: `play <path>` in the foreground
- [x] Integration tests through `FakeSink`: sample counts, pause, seek, gapless and re-init transitions

---

## Phase 4 — Playback ✓

> A player, not a file opener: playlists, a queue, playback order, volume, ReplayGain. Still driven from the CLI.

Specified step by step in [`design/phase-4-playback.md`](design/phase-4-playback.md), with the decisions it rests on.

- [x] Create `aeri-player`: the `Player` handle ([ADR 0006](adr/0006-frontends-use-the-player-handle.md)); move `aeri-cli` onto it and close the `deny.toml` exception
- [x] Playlists with stable entry ids; the active playlist
- [x] Playback order: default, repeat track, repeat playlist, shuffle
- [x] The queue; stop after current
- [x] The engine's "took the next track" event, and the player refilling the slot
- [x] Create `aeri-dsp`: `DspNode`, the chain, a registry ([ADR 0002](adr/0002-compiled-in-extension-points.md))
- [x] Volume and ReplayGain nodes
- [x] `aeri-cli`: `play <paths…>`, directories, M3U files; interactive transport keys
- [x] Gapless verified end to end across a playlist
- [x] Verified by listening on macOS (2026-11-17): gapless FLAC and MP3, sample-rate changes, volume on a held key, ReplayGain, rapid skip, seek and pause, an unplayable file
- [x] Verified by listening on Linux (PipeWire): moved to the [verification spike](#verification-spike); Linux is experimental until then

---

## Phase 5 — Library ✓

> Point aeri at a music directory; it remembers what is there.

Specified step by step in [`design/phase-5-library.md`](design/phase-5-library.md), with the decisions it rests on.

- [x] Metadata design: the `Track` type, tag-name normalisation, SQLite schema ([ADR 0009](adr/0009-open-tag-metadata.md))
- [x] Create `aeri-library`: `rusqlite`, one writer thread, PRAGMAs ([ADR 0008](adr/0008-library-sqlite-and-in-memory-store.md))
- [x] Scan pipeline: `jwalk` walk → extension filter → `symphonia` tag read → batched upsert ([ADR 0037](adr/0037-the-scan-reads-on-its-own-threads-and-the-writer-applies-batches.md))
- [x] In-memory snapshot, published on a watch channel; string interning ([ADR 0038](adr/0038-the-writer-keeps-a-catalogue-and-publishes-a-pointer-per-track.md))
- [x] Measure at 100,000 generated tracks: memory, start-up load, full scan (122 MB, 462 ms, 3.4 s)
- [x] `notify` watcher: a root is rescanned once it has been quiet ([ADR 0039](adr/0039-the-watcher-rescans-a-root-after-it-has-been-quiet.md))
- [x] Playlists, the queue, and playback position persisted across restarts ([ADR 0040](adr/0040-the-player-owns-the-library-and-is-opened-from-a-config.md), [ADR 0041](adr/0041-the-players-state-is-stored-as-edits-and-restored-stopped.md))
- [x] M3U / M3U8 import and export (`aeri import`, `aeri export`)
- [x] Fixtures covering edge-case tag encodings; scan idempotency tests
- [x] Verified by use on the owner's own library (design brief, Step 11): moved to the [verification spike](#verification-spike)

---

## Phase 6 — Scripting ✓

> One language formats every string and answers every query.

Specified step by step in [`design/phase-6-scripting.md`](design/phase-6-scripting.md), with the decisions it rests on.

- [x] The language decision: formats with `{field}` and `[sections]`, search-syntax queries, deliberate differences from foobar2000; the user reference (supersedes [ADR 0010](adr/0010-one-script-language.md)'s syntax)
- [x] Matching ignores case, accents and letter variants (`dodheimsgard` finds `Dødheimsgard`): a folded key per tag value
- [x] Create `aeri-script`: a hand-written parser for formats, with error spans, and a fuzz target
- [x] Formats: fields, properties, `??`, conditional sections, the function library
- [x] Queries: bare words, `field:value`, comparisons and ranges, negation, `OR`, `sort:` and `limit:`
- [x] Search, sorting and filter facets over the snapshot; benchmark at 100,000 tracks
- [x] Fallback chains, foobar2000's by default, in `config.toml`; `raw(field)` overrides them
- [x] Autoplaylists that follow the library
- [x] `aeri-cli`: `search <query>`, `autoplaylist`, `--format`
- [x] Verified by use on the owner's own library (design brief, Step 12; `design/phase-6-verification.md`): moved to the [verification spike](#verification-spike)

---

## Phase 7 — First GUI ✓

> A first GUI over the player: playlists, the library, search, and a layout the user writes.

Specified step by step in [`design/phase-7-gui.md`](design/phase-7-gui.md), with the decisions it rests on.

- [x] GPUI verification before any screen: 50,000-row scripted table, deserialised splitter tree, accessibility, Linux requirements ([ADR 0011](adr/0011-gpui-and-layout-as-data.md)). Decided in [ADR 0047](adr/0047-gpui-comes-from-gpui-kit-pinned-exactly.md); VoiceOver, a Linux build and frame times in a real window moved to the [verification spike](#verification-spike)
- [x] Create `aeri-gui`: application shell, widget trait and registry, layout tree loaded from a file
- [x] Playlist view: scripted columns, grouping, sorting, selection, drag to reorder
- [x] Playlist tabs
- [x] Transport controls, seekbar, volume
- [x] Library tree and filter widgets; search box
- [x] Cover art; status bar
- [x] Keyboard shortcuts
- [x] Visual language decision: typography, spacing, colour
- [x] Documentation: the user guide to `layout.toml` and `keys.toml` ([`LAYOUT.md`](LAYOUT.md)), the architecture and the status
- [x] Verified by use on the owner's own library, with a release build, for a week (design brief, Step 13): moved to the [verification spike](#verification-spike)

---

## Phase 8 — Daily driver

> Enough of a player that the owner uses nothing else, so the verification spike checks the player as it will be used.

Tracked in the [Phase 8 milestone](https://github.com/aeriplayer/aeri/milestone/1) ([ADR 0058](adr/0058-work-is-tracked-as-github-issues-with-sub-issues-and-dependencies.md)). Its features: tag writing and one preview and dry run for every change to files, which come first; a settings interface; layout editing and presets; a read-only library health report; a tag editor; a ReplayGain scanner; and rename, move and copy by script.

---

## Verification spike

> Everything the owner alone can check, in one place, done on the daily driver. Runs on the owner's Linux machine, which also holds the main library.

Phases 4 to 7 are closed, and what they left owed is gathered here. The spike runs after Phase 8, so the week of use is spent with the player as it will be used. How to do each check is in the brief it came from. This phase adds no code except the fixes the checks find. Each finding becomes a fix with a failing test first, or an issue. Tracked in the [verification spike milestone](https://github.com/aeriplayer/aeri/milestone/2).

---

## Phase 9 — Platform integration (v0.1 milestone)

> A signed binary that behaves like a native player.

MPRIS and Now Playing through `aeri-platform` (ADR 0006), media keys and sleep inhibition, a signed macOS `.dmg`, and an AUR `PKGBUILD`. Tracked in the [Phase 9 milestone](https://github.com/aeriplayer/aeri/milestone/3).

---

## v1.0 — The customisable player

> What makes it foobar: the user shapes it.

- [ ] DSP chain editor; equaliser
- [ ] Fades on pause, stop, and seek; crossfade
- [ ] Queue viewer; playback statistics (play count, rating)
- [ ] Device selection
- [ ] Full keyboard navigation; accessibility audit
- [ ] Homebrew tap and AUR publish; Sigstore signing and provenance attestations

---

## Curation

> The library as something you look after, never something that is changed behind your back ([ADR 0030](adr/0030-aeri-changes-nothing-it-was-not-told-to.md)).

Unordered, and each needs its own design. The health report, the tag editor and rename by script are in [Phase 8](#phase-8--daily-driver). Every item that writes to files goes through Phase 8's preview and dry run.

- [ ] Suggested fixes from the health report: aeri proposes, you accept
- [ ] Default scripts and layouts that ship as editable starting points, never as fixed behaviour

---

## Later

Unordered, and each needs its own design.

- More formats (ADR 0007)
- A `rubato` resampler, when an output exists that cannot convert a rate itself (ADR 0017, ADR 0019)
- CUE sheets, including embedded
- Waveform seekbar, spectrum, VU meter
- Lyrics
- Scrobbling
- Internet radio and remote streams
- Audio conversion
- Controlling a running instance from the CLI
- Third-party extensions (ADR 0002)

## Not planned

Windows. PulseAudio, ALSA, and JACK outputs. Audio CD playback and ripping. Tracker and video-game music formats. A daemon, a network API, streaming to other devices, a mobile client (ADR 0001).
