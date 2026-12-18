# aeri — Architecture

This document is the authoritative reference for system design, structural constraints, and non-obvious decisions. Process and conventions live in [`AGENTS.md`](../AGENTS.md); build instructions in [`README.md`](../README.md). Architectural decisions are recorded as ADRs in `docs/adr/`; the rules for when one is required are in [`adr/README.md`](adr/README.md). Rust conventions are in
[`RUST_STYLE.md`](RUST_STYLE.md).

---

## Thesis

aeri is a foobar2000-class music player for macOS and Linux, written in Rust ([ADR 0001](adr/0001-desktop-player-scope.md)). Its model is [fooyin](https://github.com/fooyin/fooyin): playlist-centric playback, a library, one script language for display and queries, and an interface assembled from widgets in a layout the user controls.

aeri is a foobar2000-class player first, and the aim goes further: a library the user curates, with defaults that are sensible and every one of them overridable.

The bet is not a new kind of player. It is that this kind of player, designed fresh in Rust for two modern platforms, can be smaller, safer, and easier to change than its predecessors: ownership instead of locks, traits instead of a plugin ABI, and no compatibility burden.

---

## Non-negotiable pillars

These are load-bearing constraints. Violating them makes the architecture incoherent.

1. **Modern platforms only.** Apple Silicon macOS and Linux with PipeWire. No compatibility shims. Windows is never considered.
2. **Composable.** Every extension point is a trait with a registry ([ADR 0002](adr/0002-compiled-in-extension-points.md)). Every frontend reaches the application through one `Player` handle ([ADR 0006](adr/0006-frontends-use-the-player-handle.md)). Each crate is usable and testable without the ones above it.
3. **The real-time audio thread is sacred.** No allocations, no locks, no logging, no blocking on the audio thread. The target is zero underruns, not low latency: a music player can buffer generously, and should.
4. **State has one owner.** Long-lived mutable state belongs to one thread and is reached by messages ([ADR 0004](adr/0004-engine-is-an-actor.md)). Shared data is immutable and reference-counted. `unsafe` exists only in `aeri-audio`, plus the test-only allocation guard ([ADR 0021](adr/0021-shared-allocation-guard-crate.md)).
5. **Configuration is data.** Playlist columns, groupings, filters, and searches are scripts ([ADR 0010](adr/0010-one-script-language.md)). The interface is a serialised layout tree ([ADR 0011](adr/0011-gpui-and-layout-as-data.md)). A feature that can be a script or a widget is not hard-coded.
6. **aeri changes nothing it was not told to.** Scanning and playing never write to the user's files; every write is an explicit, previewed action ([ADR 0030](adr/0030-aeri-changes-nothing-it-was-not-told-to.md)).
7. **Defensible dependencies.** Every crate addition is justified. Prefer tokio-rs, dtolnay, rust-lang, and established ecosystem authors. No bleeding-edge bets without written rationale.
8. **foobar2000 is the starting point, not the specification.** Where its conventions are awkward, aeri takes the cleaner design and records the cost: one name per concept, one sensible default for each, every default overridable ([ADR 0031](adr/0031-track-metadata-shape-names-and-schema.md) is the first example). Compatibility with foobar2000 is a deliberate choice, never an inheritance. The same goes for the ecosystem: where a maintained crate or tool already does the job, aeri uses it, and it hand-rolls only what none does.

---

## Crate graph

```text
aeri-core       domain types; no workspace dependencies
    ↑
aeri-script     formats and queries (formats so far)
aeri-layout     the GUI's layout tree and its file; no toolkit
aeri-audio      OutputSink + CoreAudio / PipeWire sinks + the real-time thread
aeri-decode     Decoder over symphonia
aeri-dsp        DspNode + chain + registry
    ↑
aeri-engine     audio engine: decode → DSP → sink, current track + next slot
aeri-library    SQLite, scanning, tags, in-memory store
    ↑
aeri-player     playlists, queue, order; owns engine and
                library; the `Player` handle
    ↑
aeri-platform   MPRIS / macOS Now Playing                   planned · platform
aeri-gui        binary: GPUI shell, widget registry
aeri-cli        binary: `aeri`
```

**A crate is created by the first task that needs it.** A stub crate still costs compile time, lockfile entries, and dependency upkeep, and its boundary hardens before any code has tested it. Eleven crates exist: `aeri-core`, `aeri-audio`, `aeri-decode`, `aeri-dsp`, `aeri-engine`, `aeri-library`, `aeri-script`, `aeri-layout`, `aeri-player`, `aeri-cli` and `aeri-gui`.

The split below the engine was drawn before any audio flowed and is provisional: reshape it where the code shows a better one, and do not contort code to preserve it.

### Dependency rules

- `aeri-core` has **no** dependencies on other workspace crates.
- `aeri-script` depends only on `aeri-core`. It does no I/O. `aeri-player` depends on it, to read the fallback table from the settings file ([ADR 0044](adr/0044-settings-live-in-a-toml-file-the-player-reads-at-open.md)).
- `aeri-library` depends only on `aeri-core` among workspace crates.
- `aeri-layout` has no GPUI and no I/O; it depends on `aeri-script` and `aeri-core` when its columns and queries need them, and only `aeri-gui` depends on it ([ADR 0054](adr/0054-gpui-free-layout-code-lives-in-aeri-layout.md)).
- Only `aeri-engine` depends on `aeri-audio`, `aeri-decode`, and `aeri-dsp`.
- Only `aeri-player` depends on `aeri-engine` and `aeri-library`.
- Frontends (`aeri-gui`, `aeri-cli`, `aeri-platform`) depend on `aeri-player`, `aeri-script`, and `aeri-core`, and on nothing beneath.
- No cyclic dependencies. If you reach for one, the abstraction boundary is wrong.

`deny.toml` enforces these mechanically.

---

## How the pieces relate

| fooyin | aeri | Notes |
| --- | --- | --- |
| Audio engine and pipeline | `aeri-engine` | Decode, DSP, output; knows two tracks |
| Player controller, playlist handler, queue | `aeri-player` | Decides what plays next |
| Music library, database | `aeri-library` | Persistence and the in-memory store |
| FooScript | `aeri-script` | Formatting and queries |
| Input, output, DSP plugins | `Decoder`, `OutputSink`, `DspNode` | Compiled in (ADR 0002) |
| GUI widgets and layout provider | `aeri-gui` widget registry and layout tree | |
| MPRIS and media-control plugins | `aeri-platform` | A frontend (ADR 0006) |

The table is a map for reading fooyin, not a promise of matching structure.

---

## Threading model

```text
┌──────────────────────────────────────────────┐
│  Frontend executor (GPUI, or the CLI's)      │
│  awaits `Player`; renders its state          │
└────────────────┬─────────────────────────────┘
                 │ commands (mpsc + oneshot reply) · state (watch) · events
                 ▼
┌──────────────────────────────────────────────┐
│  Player thread                               │
│  playlists · queue · order · chooses next    │
└───────┬──────────────────────────┬───────────┘
        │ play, set_next, seek     │ scan, edit, snapshot
        ▼                          ▼
┌──────────────────────┐   ┌──────────────────────┐
│  Engine thread       │   │  Library threads     │
│  decode → DSP →      │   │  SQLite writer ·     │
│  sink.write          │   │  scanner (rayon)     │
└───────┬──────────────┘   └──────────────────────┘
        │ rtrb SPSC ring buffer (samples) + atomics
        ▼
┌──────────────────────────────────────────────┐
│  Audio output thread (real-time priority)    │
│  NO allocation · NO locks · NO logging       │
│  reads the ring buffer and atomics only      │
└──────────────────────────────────────────────┘
```

Each box that owns state is an actor (ADR 0004): one thread, a command channel in, a watch channel out. No lock guards any of it.

**There is no application-wide async runtime.** The actors are plain named threads. Their handles expose `async` methods that complete when the actor replies, and any executor can await them. `tokio::sync` channels are used as runtime-independent primitives; a tokio runtime exists only where a binary chooses to start one.

**The audio thread never interprets a message.**

- Commands go to the engine thread. Seek, track change, and stop change what is written into the ring buffer. Volume is a DSP node, so it lives there too.
- The audio callback's only inputs are the `rtrb` ring buffer and a handful of atomics (paused, flush generation, frames played).
- A seek bumps the flush generation; the callback discards stale samples until the generation it reads matches.

The design target is **zero underruns**. Latency between a command and its audible effect is bounded by the buffered audio and is not a goal to minimise.

`unsafe` is permitted only in `aeri-audio`, for FFI and the real-time bridge. Every `unsafe` block carries a `// SAFETY:` comment.

---

## Playback

### Engine: current and next

The engine plays one track and holds an optional next ([ADR 0005](adr/0005-engine-plays-current-and-next.md)). When the current track ends it takes the slot, continues gaplessly if the stream spec is unchanged, and emits an event. It has no notion of playlist or order.

### Player: what plays next

`aeri-player` owns everything that decides the next track:

- **Playlists** are ordered lists of tracks, persisted by the library. One is active.
- **Playback order** (default, repeat track, repeat playlist, shuffle) picks the next entry of the active playlist.
- **The queue** overrides the order: queued tracks play first, then the order resumes.
- **Stop after current** clears the slot.

On each engine event, and on any edit that changes the answer, the player recomputes the next track and calls `set_next`. Entries are named by stable id, never by index.

### Pipeline

Linear, not a graph. The constraint is load-bearing: it keeps latency predictable, simplifies gapless pre-roll, and removes a class of topology bugs.

```text
Decoder → convert to f32 → DSP chain → resampler → OutputSink
                               ↑
                    [ReplayGain, EQ, volume, …]
```

A DSP chain is an ordered list of `DspNode`s named by registry id (ADR 0002), so it can be saved, reordered, and edited as data.

### Locked decisions

Not up for reconsideration without an ADR.

| Decision | Value | Rationale |
| --- | --- | --- |
| Internal sample format | `f32` | Sufficient precision; avoids per-node format negotiation. Interleaved everywhere, the DSP chain included ([ADR 0020](adr/0020-aeri-dsp-in-place-interleaved-chain.md)) |
| Block size | 1024 frames (internal) | The DSP block size, **not** the device period. The callback buffer size is chosen by the host audio API and must not be forced |
| Sample rate | Follow source; re-init output on change | On macOS the device is switched to the source rate, never taken exclusively ([ADR 0017](adr/0017-bit-perfect-without-hog-mode.md)); best-effort on Linux, where the negotiated rate is reported, never assumed ([ADR 0003](adr/0003-native-output-backends.md)) |
| Gapless | Always on, across transitions that keep rate and channel layout | A format change re-inits the output and that gap is accepted (ADR 0003) |
| ReplayGain | On by default, track and album modes | |
| Volume | Software, in the DSP chain | Hardware volume off by default, for bit-perfect output |
| Resampler | `rubato` | Not built until an output needs it; see below |

#### On the resampler not being built

"Follow source" means the output is asked for the source rate. When a device or server declines it, the platform converts: CoreAudio's output unit on macOS ([ADR 0017](adr/0017-bit-perfect-without-hog-mode.md)), the PipeWire server on Linux ([ADR 0019](adr/0019-pipewire-stream-on-its-own-loop.md)). Both sinks therefore accept every rate, and aeri's own resampler has no caller. The stage is not built until an output exists that cannot convert; `rubato` is the choice for that day.

#### On fades and crossfade

fooyin offers configurable fades on pause, stop, and seek, and crossfade on track change. Crossfade and gapless are per-transition behaviours, not rivals. Crossfade needs a second stream decoding at once and a mixer; the next slot (ADR 0005) is where that stream comes from. Both are scheduled after the first GUI release, as scope, not because the design excludes them.

### Formats

FLAC and MP3 ([ADR 0007](adr/0007-symphonia-flac-mp3-first.md)). Further formats are added on demand behind the `Decoder` trait. No C codec, no DRM-protected files.

---

## Library

[ADR 0008](adr/0008-library-sqlite-and-in-memory-store.md).

- **Persistence** is SQLite in WAL mode, on `rusqlite` with bundled SQLite. One connection on one dedicated thread owns every write.
- **Queries run in memory.** The library holds every track in an immutable snapshot shared by `Arc`. A scan or tag edit publishes a new snapshot on a watch channel. Filters, sorts, groupings, and searches are scripts evaluated over the snapshot.
- **Metadata** is an open, multi-value tag map with typed technical properties ([ADR 0009](adr/0009-open-tag-metadata.md)). Its shape, field names, and SQLite schema are in [ADR 0031](adr/0031-track-metadata-shape-names-and-schema.md).

**Required PRAGMAs**, applied when the connection opens:

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous  = NORMAL;
PRAGMA temp_store   = MEMORY;
PRAGMA foreign_keys = ON;
```

**Scanning** is walk → filter by extension → read tags → upsert, with `jwalk` and `rayon` for traversal, `symphonia` for tags, and `notify` for incremental file watching. The writer drains scan results into one transaction per batch.

---

## Scripting

[ADR 0010](adr/0010-one-script-language.md) set the shape and [ADR 0042](adr/0042-formats-use-braces-and-queries-use-search-syntax.md) the syntax. `aeri-script` parses a script once into a tree and evaluates it per track. Two forms share a field model and a function library. The language itself is specified in [`SCRIPTING.md`](SCRIPTING.md).

| Form | Written as | Yields | Used by |
| --- | --- | --- | --- |
| Format | `[{artist} — ]{title}` | A string | Playlist columns, grouping and sort keys, status bar, window title |
| Query | `radiohead -live date:1995..2000 sort:date` | A filtered, sorted list of tracks | Search, library filters, autoplaylists |

Formats follow foobar2000's title formatting in spirit and queries follow the search-box syntax people already know, and neither is byte-compatible with foobar2000. A bare field name applies a fallback chain from the user's settings, and `raw(field)` is the tag alone. The crate does no I/O and never panics on any input.

---

## Interface

[ADR 0011](adr/0011-gpui-and-layout-as-data.md).

- **Layout is data.** The window is a tree of splitters, tab stacks, and widgets. Each widget is named by registry id and carries its own settings. The tree is a file; the default interface is one such file.
- **Widgets** are the unit of interface: playlist view, library tree, filters, search, transport controls, seekbar, cover art, status bar. Each depends on `Player` and nothing else in the application.
- **The playlist view is the centre.** Its columns, grouping, and sorting are scripts.
- **The selection** is what the library tree, the filters and the search box choose together: held in memory and shown by the playlist view in place of a playlist, never an autoplaylist ([ADR 0057](adr/0057-keys-are-actions-named-in-a-keys-toml-beside-the-layout.md) for the keys; the Phase 7 brief's D8 for the selection).
- **The window and the keys are files,** `layout.toml` and `keys.toml`, described for users in [`LAYOUT.md`](LAYOUT.md).
- **Editing the layout** inside the application follows the first GUI release.

GPUI runs its own executor and awaits `Player` on it.

---

## Platform integration

`aeri-platform` is a frontend (ADR 0006): it sends commands through `Player` and renders its state. The binary starts it.

| Platform | Integration | Crate |
| --- | --- | --- |
| Linux | MPRIS D-Bus service | `zbus` |
| macOS | MediaPlayer framework (Now Playing, remote commands) | `objc2` |

---

## Tech stack

Versions are chosen when each dependency is first used, not here.

| Concern | Choice | Notes |
| --- | --- | --- |
| Audio output | Native backends behind `OutputSink` | No `cpal` (ADR 0003) |
| Linux audio | `pipewire` | PipeWire only; a stream on its own loop thread (ADR 0019) |
| macOS audio | `coreaudio-rs` | Safe `AudioUnit` over the `objc2` bindings; no hog mode (ADR 0016, ADR 0017) |
| Decode | `symphonia` | Pure Rust; FLAC and MP3 features only (ADR 0007) |
| Resample | `rubato` | Sinc interpolation |
| Ring buffer | `rtrb` | Lock-free SPSC; real-time safe |
| Channels | `tokio::sync` | `mpsc`, `oneshot`, `watch`; no runtime required |
| Tags | `symphonia` | Read only; writing tags is a later design (ADR 0030, ADR 0033) |
| Filesystem watch | `notify` | |
| Parallel scan | `jwalk` + `rayon` | |
| Database | `rusqlite` | Bundled SQLite; one writer (ADR 0008) |
| MPRIS | `zbus` | |
| macOS platform | `objc2` | |
| GUI | GPUI + `gpui-component` | Added with the first GUI (ADR 0011) |
| Errors | `thiserror` (libraries) · `anyhow` (binaries) | |
| Observability | `tracing` + `tracing-subscriber` | Never on the audio thread |
| Distribution | `cargo-dist` | Signs, notarizes, publishes |

---

## Platform targets

| Target | Notes |
| --- | --- |
| `aarch64-apple-darwin` | Minimum macOS 15 (Sequoia), set by `MACOSX_DEPLOYMENT_TARGET` in `.cargo/config.toml` and built in CI on that version |
| `x86_64-unknown-linux-gnu` | Any distribution with PipeWire |
| `aarch64-unknown-linux-gnu` | Same |

Out of scope permanently: Windows, Intel macOS, PulseAudio, raw ALSA, JACK.

---

## Open decisions

Resolve each before the crate that depends on it is written.

- **Controlling a running instance.** `aeri pause` from a shell needs a way to reach the running player. MPRIS covers Linux. Decide before the CLI grows beyond `play`.
- **Third-party notices.** How each release artefact ships dependency licences and points to MPL source. Before the first release (ADR 0014).

### Resolved

| Decision | Outcome | Record |
| --- | --- | --- |
| Scope | A foobar2000-class desktop player; no daemon, no network API | [ADR 0001](adr/0001-desktop-player-scope.md) |
| Extensibility | Traits with registries, compiled in; no dynamic plugins | [ADR 0002](adr/0002-compiled-in-extension-points.md) |
| Audio output | Native CoreAudio and PipeWire sinks; bit-perfect and gapless scoped | [ADR 0003](adr/0003-native-output-backends.md) |
| Concurrency | Actors; state on a watch channel, events on their own | [ADR 0004](adr/0004-engine-is-an-actor.md) |
| Engine scope | A current track and a next slot; playlists live above | [ADR 0005](adr/0005-engine-plays-current-and-next.md) |
| Frontend seam | One concrete `Player` handle; platform integrations are frontends | [ADR 0006](adr/0006-frontends-use-the-player-handle.md) |
| Decoding | symphonia; FLAC and MP3 first; no C codec | [ADR 0007](adr/0007-symphonia-flac-mp3-first.md) |
| Library | SQLite for persistence, an in-memory store for queries | [ADR 0008](adr/0008-library-sqlite-and-in-memory-store.md) |
| Metadata | Open, multi-value tag map; schema waits for the library | [ADR 0009](adr/0009-open-tag-metadata.md) |
| Scripting | One language for formatting and queries, in its own crate; braces for formats, search syntax for queries, fallbacks in a table the user owns | [ADR 0010](adr/0010-one-script-language.md), [ADR 0042](adr/0042-formats-use-braces-and-queries-use-search-syntax.md) |
| GUI | GPUI; layout is data | [ADR 0011](adr/0011-gpui-and-layout-as-data.md) |
| Filesystem errors | All file access through `fs-err`, so errors name their path | [ADR 0012](adr/0012-filesystem-through-fs-err.md) |
| Property tests | `proptest`, std only, regressions committed | [ADR 0013](adr/0013-property-tests-with-proptest.md) |
| Decoder licence | MPL-2.0 allowed for symphonia's crates only; notices required before release | [ADR 0014](adr/0014-mpl-2-0-for-symphonia.md) |
| Fuzzing | `cargo-fuzz` in its own workspace on a pinned nightly; CI on PRs and daily | [ADR 0015](adr/0015-fuzzing-with-cargo-fuzz.md) |
| Real-time bridge | `rtrb` plus `Relaxed` position counters; flush without a handshake | [ADR 0016](adr/0016-real-time-bridge.md) |
| macOS bit-perfect | Device switched to the source rate; never hog mode | [ADR 0017](adr/0017-bit-perfect-without-hog-mode.md) |
| Real-time verification | In-house allocation guard; `loom` model of the bridge protocol | [ADR 0018](adr/0018-real-time-verification.md) |
| Linux output | A PipeWire stream on its own loop thread; the source rate is requested, never forced | [ADR 0019](adr/0019-pipewire-stream-on-its-own-loop.md) |
| DSP chain | `aeri-dsp`: interleaved `f32`, in place, never changes the stream spec | [ADR 0020](adr/0020-aeri-dsp-in-place-interleaved-chain.md) |
| Allocation guard | A shared, test-only crate used by `aeri-audio` and `aeri-dsp` | [ADR 0021](adr/0021-shared-allocation-guard-crate.md) |
| ReplayGain source | The decoder reports it from the tags symphonia parsed | [ADR 0022](adr/0022-decoder-reports-replaygain.md) |
| Engine events | Four events on a caller-owned unbounded channel; the engine owns the DSP chain | [ADR 0023](adr/0023-engine-events-and-dsp-chain.md) |
| What plays next | One pure `Sequence` value in `aeri-player`; the actor only calls it | [ADR 0024](adr/0024-aeri-player-sequence-is-pure.md) |
| Player actor | One inbox for commands and engine events; slot offers matched by identity | [ADR 0025](adr/0025-player-actor-and-offers.md) |
| Underruns | Counted only once audio has played since the last flush | [ADR 0026](adr/0026-underruns-count-only-after-playing.md) |
| Slot probing | The engine opens the slot's file when it is set, and reports `Failed` at once | [ADR 0027](adr/0027-engine-opens-the-slot-when-it-is-set.md) |
| Repository checks | Logic lives in `xtask`; a hook entry is one command | [ADR 0028](adr/0028-repository-logic-lives-in-xtask.md) |
| Engine tests | The engine opens tracks through an opener; tests use an in-memory decoder | [ADR 0029](adr/0029-the-engine-opens-tracks-through-an-opener.md) |
| Changing user files | Never unasked; every write is explicit, previewed, and can be a dry run | [ADR 0030](adr/0030-aeri-changes-nothing-it-was-not-told-to.md) |
| Track metadata | One name per field; the file's own key is kept in the database so the mapping can be overridden | [ADR 0031](adr/0031-track-metadata-shape-names-and-schema.md) |
| Library storage | `aeri-library`: one writer thread owns the SQLite connection and publishes snapshots on a watch channel | [ADR 0032](adr/0032-aeri-library-owns-the-database-on-one-writer-thread.md) |
| Tag reading | symphonia reads tags and stream properties; bitrate is computed from the file; no ID3v1 | [ADR 0033](adr/0033-tags-are-read-with-symphonia-and-bitrate-is-computed.md) |
| Build scripts | Allowed by the SHA-256 of their bytes, with the files they read and the proc-macros and build-dependencies pinned | [ADR 0034](adr/0034-build-scripts-are-trusted-by-the-bytes-we-read.md) |
| Allocation guard in tests | `nice-assert-no-alloc`, counting violations | [ADR 0035](adr/0035-the-allocation-guard-is-nice-assert-no-alloc.md) |
| Licences | The permissive ones are allowed; MPL-2.0 is a per-crate exception | [ADR 0036](adr/0036-the-licence-allowlist-holds-the-permissive-licences.md) |
| Library scan | A scanner thread reads; the writer applies batches and watches its queue | [ADR 0037](adr/0037-the-scan-reads-on-its-own-threads-and-the-writer-applies-batches.md) |
| Library snapshot | The writer keeps a catalogue and publishes one pointer per track after each batch | [ADR 0038](adr/0038-the-writer-keeps-a-catalogue-and-publishes-a-pointer-per-track.md) |
| Player and library | `Player::open(PlayerConfig)`; the player owns the library; `append` takes paths | [ADR 0040](adr/0040-the-player-owns-the-library-and-is-opened-from-a-config.md) |
| Persisted player state | One edit per change to the library's writer; restore stopped with a resume point | [ADR 0041](adr/0041-the-players-state-is-stored-as-edits-and-restored-stopped.md) |
| Autoplaylists | A playlist with a stored query; the library sends `Changed` on a caller-owned channel and the player refreshes by path, keeping entry ids | [ADR 0045](adr/0045-an-autoplaylist-is-a-playlist-with-a-stored-query-the-player-refreshes.md) |
| Text matching | Case, accents and letter variants are folded away in a key computed once per distinct value; other scripts are not transliterated | [ADR 0043](adr/0043-text-is-compared-by-a-folded-key.md) |
| Library watching | `notify` reports hints; a root is rescanned whole once it has been quiet | [ADR 0039](adr/0039-the-watcher-rescans-a-root-after-it-has-been-quiet.md) |
| Settings storage | One TOML file, `config.toml`, read by the player at open and written once with the defaults; a missing section takes its defaults | [ADR 0044](adr/0044-settings-live-in-a-toml-file-the-player-reads-at-open.md), [ADR 0046](adr/0046-a-missing-settings-section-takes-its-defaults.md) |
| GPUI source | `gpui-kit` alone, pinned exactly and kept current; verified by a spike: 50,000 scripted rows draw headless in about 1 ms | [ADR 0047](adr/0047-gpui-comes-from-gpui-kit-pinned-exactly.md) |
| Build-time code from a trusted set | Pinned by hash and name but not read, for `gpui-kit`'s crates only; native code and flagged scripts are read; each bump reads the delta | [ADR 0048](adr/0048-build-time-code-from-a-trusted-set-is-pinned-and-diffed-not-read.md) |
| One player per database | `Player::open` takes an exclusive lock on `<database>.lock`; a second gets `InUse` | [ADR 0049](adr/0049-one-player-per-database-held-by-a-lock-file.md) |
| Sorting a playlist | A column sort reorders the playlist itself, as one stored edit; an autoplaylist refuses | [ADR 0050](adr/0050-a-column-sort-reorders-the-playlist-itself.md) |
| Cover art | Read on demand from the embedded front cover or a `cover`/`folder`/`front` file, never stored; format read from the bytes | [ADR 0051](adr/0051-cover-art-is-read-on-demand-and-never-stored.md) |
| Layout file | `layout.toml`, three node kinds, read in two passes; a broken file opens an error window | [ADR 0052](adr/0052-the-layout-is-a-toml-file-read-in-two-passes.md) |
| Widgets | A trait with typed settings, and a compiled-in registry of ids | [ADR 0053](adr/0053-widgets-are-a-trait-with-typed-settings-and-a-registry.md) |
| GUI crates | GPUI-free layout code in `aeri-layout`; views and the `aeri-gui` binary in `aeri-gui` | [ADR 0054](adr/0054-gpui-free-layout-code-lives-in-aeri-layout.md) |
| GUI visual language | Native and dense: system font at 13 px, 22 px rows, a 4-point grid, 4 px corners, one blue accent, light and dark following the system; every value in `tokens.rs` | [ADR 0056](adr/0056-the-visual-language-is-native-dense-and-one-accent.md) |
| GUI keyboard shortcuts | Actions with stable ids, bound in `keys.toml` beside `layout.toml` with three contexts; `secondary` is cmd or ctrl | [ADR 0057](adr/0057-keys-are-actions-named-in-a-keys-toml-beside-the-layout.md) |
| Planning | GitHub issues: milestones named for what they deliver, `Feature` issues, `Task` sub-issues, order by "blocked by"; a feature's plan is its issue's description; no milestone is the backlog | [ADR 0058](adr/0058-work-is-tracked-as-github-issues-with-sub-issues-and-dependencies.md), [ADR 0060](adr/0060-the-plan-lives-in-issues-and-milestones-not-in-the-repository.md) |
| Merging | Squash only; the pull request's title is the Conventional subject, and GitHub signs the commit | [ADR 0059](adr/0059-pull-requests-are-squash-merged-under-a-conventional-title.md) |
