# Architecture

aeri is a foobar2000-class music player for Apple Silicon macOS and Linux with PipeWire, written in Rust. Its model is [fooyin](https://github.com/fooyin/fooyin): playlist-centric playback, a library, one script language for display and queries, and an interface built from widgets in a layout the user controls. foobar2000 is the starting point, not the specification: where its conventions are awkward, aeri takes the cleaner design.

This file is the map and the invariants. Each crate's own design is in its rustdoc (`cargo doc --open`); why a change was made is in the pull request that made it, which is its commit on `main`.

## Codemap

```text
aeri-core       playback and track types, tag names, text folding; no workspace dependencies
aeri-script     formats and queries over a track; no I/O (the language: SCRIPTING.md)
aeri-layout     the layout and keys files, parsed without a toolkit
aeri-audio      OutputSink, CoreAudioSink, PipeWireSink, the real-time bridge, FakeSink
aeri-decode     Decoder over symphonia: FLAC and MP3
aeri-dsp        DspNode, the chain, the registry
aeri-engine     the engine actor: decode, DSP, sink; a current track and a next slot
aeri-library    SQLite on one writer thread; scan, watch, the in-memory snapshot
aeri-player     the Player handle: playlists, queue, order, settings; owns engine and library
aeri-gui        the aeri-gui binary: GPUI views drawn from the layout
aeri-cli        the aeri binary
xtask           repository checks that hooks and CI run
```

`deny.toml` enforces the graph:

- `aeri-core` depends on no workspace crate; `aeri-script` and `aeri-library` only on `aeri-core`.
- Only `aeri-engine` depends on `aeri-audio`, `aeri-decode` and `aeri-dsp`. Only `aeri-player` depends on `aeri-engine` and `aeri-library`.
- Frontends (`aeri-gui`, `aeri-cli`, and the planned `aeri-platform`) depend on `aeri-player`, `aeri-script` and `aeri-core`, never beneath. Only `aeri-gui` depends on `aeri-layout`, and only it names GPUI.

A crate is created by the first task that needs it. Where code shows a better split, reshape it.

## Threads

```text
frontend executor (GPUI's, or the CLI's)   awaits Player; renders its state
        │  commands (mpsc + oneshot reply) · state (watch) · events (unbounded mpsc)
player thread                              playlists, queue, order; chooses the next track
        │                         │
engine thread                     library threads
decode → DSP → sink.write         SQLite writer · scanner · watcher · cover reader
        │  rtrb ring + atomics
audio callback (real-time)        reads the ring and the atomics, nothing else
```

There is no application-wide async runtime. The actors are named threads whose handles expose `async` methods any executor can await; `tokio::sync` channels are used as runtime-free primitives.

## Invariants

Each holds everywhere. Changing one is the owner's decision, made in the pull request that changes it.

1. **One process.** No daemon, no network API, no streaming to other devices, no mobile client. Windows, Intel macOS, PulseAudio, ALSA and JACK are out of scope. *A desktop player is the product; each of those is a second product.*
2. **aeri changes nothing it was not told to.** Scanning, indexing and playing never write to the user's files. Every write is an explicit action that previews its change set and can be a dry run, and a default may suggest a change, never make one. What aeri derives (normalised names, folded keys, computed gain) lives in its own database. *A library is years of someone's curation.*
3. **The audio callback is real-time.** No allocation, lock, syscall beyond the audio API's, logging, or panic. Its inputs are the ring's consumer and the bridge's atomics (`aeri-audio`'s rustdoc). The target is zero underruns, not low latency: buffer generously. *A glitch is the one failure a listener always hears.*
4. **State has one owner.** Long-lived mutable state belongs to one thread, reached by commands on a channel with a reply, published on a `watch` channel, with must-not-miss events on a channel of their own. Shared data is immutable behind `Arc`. *No locks to order, and a slow reader can never stall a writer.*
5. **Frontends reach the application through one concrete `Player` handle.** It is a struct, not a trait: tests use the real `Player` over `FakeSink`. Platform integrations (MPRIS, Now Playing) are frontends too. *One seam to keep stable, and no mock to drift.*
6. **Extension points are traits with a compiled-in registry** of stable string ids: `Decoder`, `OutputSink`, `DspNode`, `Widget`. Saved configuration names implementations by id, never by Rust type. No plugin ABI and no runtime loading. *The compiler checks every extension, and saved files survive refactors.*
7. **The engine knows two tracks**, the one playing and an optional next. Playlists, the queue, order and history live in `aeri-player`, the slot's only caller. Gapless holds across transitions that keep sample rate and channel layout; a format change reopens the output. *Order logic stays pure and testable without audio.*
8. **Audio is interleaved `f32` from decoder to sink**, in blocks of at most 1024 frames through the DSP chain. Each device is asked for the source rate and never taken exclusively; where it declines, the platform converts and aeri logs the rate it got. Bit-perfect output is claimed only when the rates match. *Other applications keep their audio, and no claim outruns what was checked.*
9. **Decoding is pure Rust.** symphonia, FLAC and MP3; a format is added when someone needs it, with fixtures and a fuzz run. No C codec. *No C parser handles untrusted files.*
10. **The library persists in SQLite and is queried in memory.** One connection on one writer thread owns every write; every track is loaded into an immutable snapshot published on a `watch` channel, and filters, sorts and searches are scripts over it. A track is its path; a vanished file is marked missing, never deleted. *SQLite serialises writes anyway, and memory is faster than any index for one person's library.*
11. **A tag field has one canonical name** (upper-case ASCII, such as `ALBUMARTIST`) and one or more values in file order. The database also keeps each value's key as the file spelt it, so the mapping can change without reading a file again. *Scripts see one name per concept; nothing in the file is lost.*
12. **Configuration is data the user owns.** Columns, grouping, filters and searches are scripts; the window is a layout tree; keys are named actions. `config.toml`, `layout.toml` and `keys.toml` sit in `$XDG_CONFIG_HOME/aeri/` on both platforms (`~/.config/aeri/` when it is unset). Each is checked whole when read: an unknown key, id or action is an error naming the file and line, and aeri shows it rather than guess. A section missing from a file takes its defaults; a section present is the whole truth. *A setting that silently does nothing is worse than an error.*
13. **The script language is a compatibility surface.** [`SCRIPTING.md`](SCRIPTING.md) is its specification. Names resolve at parse time, evaluation never panics, and a change to what a script accepts or means is breaking. *Users' columns and autoplaylists outlive any release.*
14. **`unsafe` lives only in `aeri-audio`**, opted into item by item, each block with a `// SAFETY:` comment, under Miri and `loom`.
15. **Dependencies are few and earn their place.** Licences come from `deny.toml`'s permissive allowlist, with MPL-2.0 allowed per crate by name. A build script, proc macro or build dependency is allowed by the hash of what it runs, pinned in `deny.toml` and `.config/build-time-code.toml`, and read before it is pinned unless it arrives through `gpui-kit`, which is pinned and diffed instead. *Every crate is code we ship and must answer for.*

## Platforms

| Target | Notes |
| --- | --- |
| `aarch64-apple-darwin` | macOS 15 or later (`MACOSX_DEPLOYMENT_TARGET` in `.cargo/config.toml`) |
| `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | Any distribution with PipeWire |
