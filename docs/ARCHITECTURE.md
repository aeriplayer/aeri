# Architecture

The map and the invariants. Each crate's own design is in its rustdoc (`cargo doc --open`); why a change was made is in the pull request that made it, which is its commit on `main`.

## Codemap

```text
aeri-core       playback and track types, tag names, text folding, planned file changes, running jobs, ReplayGain tag text, the panic guard, escaping for a terminal
aeri-script     formats and queries over a track; no I/O (the language: SCRIPTING.md)
aeri-layout     the layout and keys files, parsed without a toolkit
aeri-analysis   ReplayGain loudness and peak by ebur128, on threads of its own; writes nothing
aeri-audio      OutputSink, CoreAudioSink, PipeWireSink, the watch of the output devices, the real-time bridge, FakeSink
aeri-decode     Decoder over symphonia: FLAC and MP3
aeri-dsp        DspNode, the chain, the registry
aeri-engine     the engine actor: decode, DSP, sink; a current track and a next slot
aeri-library    SQLite on one writer thread; scan, watch, the in-memory snapshot, tag writes, file moves, copies, conversions and trashing, the check of the files
aeri-player     the Player handle: playlists, queue, order, the settings file, tag edits, rename, move, copy, conversion and trash plans, checks, and the socket other aeri commands use; owns engine and library
aeri-gui        the aeri-gui binary: GPUI views drawn from the layout
aeri-cli        the aeri binary
xtask           repository checks that hooks and CI run, and the application bundle
```

`deny.toml` holds the narrow edges: only `aeri-player` reaches the engine, the library and the analysis, only the engine reaches audio and DSP, only the engine and the analysis reach decoding, and only `aeri-gui` reaches `aeri-layout` and names GPUI. `aeri-core` depends on no other crate here. No public signature names a symphonia, rusqlite, or FFI type.

## Threads

A solid arrow is a request, which may wait for its reply; a dotted one is sent without waiting: onto the player's one inbox, or to the frontend's window. Waits therefore never form a cycle (invariant 4). The player, the engine, the library and the settings thread also publish their state on `watch` channels that any thread above them reads.

```mermaid
flowchart TD
    frontend["frontend executor<br/>GPUI's, or the CLI's"]
    listener["listener threads, while a frontend listens<br/>one accepts, one holds the Player, one for each connection"]
    player["player thread<br/>playlists, queue, order; chooses the next track"]
    search["search thread<br/>runs autoplaylist queries"]
    settings["settings thread<br/>the one owner of config.toml"]
    paths["path reader, one per read<br/>files, folders, M3U"]
    analysis["analysis threads, while a scan runs<br/>decode → loudness, half the cores"]
    engine["engine thread<br/>decode → DSP → sink.write"]
    library["library threads<br/>SQLite writer · scanner · one reader per add, with its pool · watcher · cover reader · apply · convert · health · daily copy"]
    callback["audio callback, real-time<br/>reads the ring and the atomics, nothing else"]
    devices["device watch<br/>CoreAudio's notices, or a thread of its own on PipeWire"]
    frontend -->|"commands: mpsc + oneshot reply"| player
    frontend -->|"setting changes and reloads: oneshot reply"| settings
    listener -->|"commands, as a frontend's"| player
    listener -.->|"come forward"| frontend
    frontend -->|"scans, track lookups, checks of the files, checks and writes of a change set: oneshot reply"| library
    player -->|"commands: mpsc + oneshot reply"| engine
    player -->|"writes, session restore"| library
    player -->|queries| search
    frontend -->|"paths to read: oneshot reply"| paths
    frontend -->|"loudness scan: oneshot reply"| analysis
    engine -->|"rtrb ring + atomics"| callback
    devices -.->|"connected devices: watch"| engine
    engine -.->|events| player
    library -.->|events| player
    analysis -.->|events| player
    search -.->|results| player
    settings -.->|fades| player
```

There is no application-wide async runtime. The actors are named threads whose handles expose `async` methods any executor can await; `tokio::sync` channels are used as runtime-free primitives. How the library's threads wait on each other is the library's own design, in its rustdoc.

## Invariants

Each holds everywhere. Changing one is the owner's decision, made in the pull request that changes it.

1. **One process.** No daemon, no network API, no streaming to other devices, no mobile client. A socket that only the user's own account can reach, open while aeri runs, is not a network API. Windows, Intel macOS, ARM Linux, PulseAudio, ALSA and JACK are out of scope. *A desktop player is the product; each of those is a second product.*
2. **aeri changes nothing it was not told to.** Scanning, indexing and playing never write to the user's files. Every write is an explicit action that previews its change set and can be a dry run, and a default may suggest a change, never make one. What aeri derives (normalized names, folded keys) lives in its own database. *A library is years of someone's curation.*
3. **The audio callback is real-time.** No allocation or deallocation; no lock, channel, or `OnceLock` initialization; no I/O or syscall beyond the audio API's; no logging; nothing that can panic, such as indexing, `unwrap` or overflowing arithmetic. Its inputs are the ring's consumer and the bridge's atomics (`aeri-audio`'s `bridge` rustdoc). No tool fully guards this: the allocation guard catches only the paths a test reaches. The target is zero underruns, not low latency: buffer generously. *A glitch is the one failure a listener always hears.*
4. **State has one owner.** Long-lived mutable state belongs to one thread, reached by commands on a channel with a reply, published on a `watch` channel, with must-not-miss events on a channel of their own. A thread waits only on threads below it in the threads graph; whatever goes up, an event or a search result, is sent without waiting on an unbounded channel. Across crates the crate graph and the `UnboundedSender` that `Engine::new` and `Library::open` take enforce this; an event that carries a reply channel, or a wait between threads of one crate, is caught only in review. Shared data is immutable behind `Arc`. One exception, the flag behind `aeri_core::Stopper`: an atomic shared between threads that only goes from unset to set, guards no other data, and that no thread waits on. *No locks to order, no cycle of waits to deadlock, and a slow reader can never stall a writer.*
5. **Frontends reach the application through one concrete `Player` handle.** It is a struct, not a trait: tests use the real `Player` over `FakeSink`. Platform integrations (MPRIS, Now Playing) are frontends too. *One seam to keep stable, and no mock to drift.*
6. **Extension points are traits with a compiled-in registry** of stable string ids: `Decoder`, `OutputSink`, `DspNode`, `Widget`. Saved configuration names implementations by id, never by Rust type. No plugin ABI and no runtime loading. *The compiler checks every extension, and saved files survive refactors.*
7. **The engine knows two tracks**, the one playing and an optional next. Playlists, the queue, order and history live in `aeri-player`, the slot's only caller. Gapless holds across transitions that keep sample rate and channel layout, unless the user has turned crossfade on, and then still between consecutive tracks of an album; a format change reopens the output. *Order logic stays pure and testable without audio.*
8. **Audio is interleaved `f32` from decoder to sink**, in blocks of at most 1024 frames through the DSP chain. Each output is opened on a device the engine names: a sink never picks one (`OutputSink::configure`). Each device is asked for the source rate and never taken exclusively; where it declines, the platform converts and aeri logs the rate it got. Bit-perfect output is claimed only when the rates match. *Other applications keep their audio, and no claim outruns what was checked.*
9. **Decoding is pure Rust.** symphonia, FLAC and MP3; a format is added when someone needs it, with fixtures and a fuzz run. No C codec. A conversion the user asks for may run a program they configured, as a process of its own, on the user's file. aeri links no codec in C, and checks what the program wrote with its own readers (`aeri-player`'s `tests/convert.rs`). *No C parser in aeri's process handles untrusted files.*
10. **The library persists in SQLite and is queried in memory.** One connection on one writer thread owns every write; every track in the library, which is one under a library folder or held by a playlist or the queue, is loaded into an immutable snapshot published on a `watch` channel, and filters, sorts and searches are scripts over it. A track is its path. A vanished file is marked missing, never deleted; when its file is found at another path, the track moves there and takes in any track that path had. *SQLite serializes writes anyway, and memory is faster than any index for one person's library.*
11. **A tag field has one canonical name** (upper-case ASCII, such as `ALBUMARTIST`) and one or more values in file order. The database also keeps each value's key as the file spelled it, so the mapping can change without reading a file again. *Scripts see one name per concept; nothing in the file is lost.*
12. **Configuration is data the user owns.** Columns, grouping, filters and searches are scripts; the window is a layout tree; keys are named actions. `config.toml`, `layout.toml`, `keys.toml` and `layouts/`, the layouts not in use, sit in `$XDG_CONFIG_HOME/aeri/` on both platforms (`~/.config/aeri/` when it is unset). Each is checked whole when read: an unknown key, id or action is an error naming the file and line, and aeri shows it rather than guess. A section missing from a file takes its defaults; a section present is the whole truth, except that a key left out of `[playback]` takes its default. aeri writes these files only when the user changes something in aeri, changes only that, and needs no preview; invariant 2's preview stays for every other write to the user's files (`aeri-player`'s `ConfigFile` and its tests). *A setting that silently does nothing is worse than an error.*
13. **The script language is a compatibility surface.** [`SCRIPTING.md`](SCRIPTING.md) is its specification. Names resolve at parse time, evaluation never panics, and a change to what a script accepts or means is breaking. *Users' columns and autoplaylists outlive any release.*
14. **`unsafe` lives only in `aeri-audio`**, opted into item by item, each block with a `// SAFETY:` comment, under Miri and `loom`.
15. **Dependencies are few and earn their place,** under permissive licenses, with default features off, and each new version reviewed after a week's wait. *Every crate is code we ship and must answer for.*
16. **aeri reads leniently and writes only the correct form.** It reads what it can of any file, so it can show it and help fix it. It writes only the canonical form of each format and refuses a file it cannot write correctly, saying why; it keeps no legacy form so that a file can stay as it was. The preview lists every change the canonical form makes. *A library is curated toward correct, not preserved as found.*
17. **Everything the pointer can do, the keyboard can, and everything shown has a role and a name.** Excepted are dropping files from a file manager, and until [#75](https://github.com/aeriplayer/aeri/issues/75) resizing and moving panes, and the dialogs for moving files, reconnecting files and ReplayGain. In `aeri-gui`, `every_widget_with_something_to_show_names_something` covers each registered widget, `tab_goes_through_the_whole_window_and_space_presses_what_it_stops_at` the default layout, `testing::walk` each window and dialog whose tests run it, and each view's own tests its keys and names. A list no test walks is caught only in review. *A player that needs a mouse, or eyes, shuts people out.*

## Platforms

| Target | Notes |
| --- | --- |
| `aarch64-apple-darwin` | macOS 15 or later (`MACOSX_DEPLOYMENT_TARGET` in `.cargo/config.toml`) |
| `x86_64-unknown-linux-gnu` | Any distribution with PipeWire |

## Budgets

On an Apple M5. A pull request that moves one measures it again and gives the number in its description.

| Measure | Budget | How |
| --- | --- | --- |
| Library load, 100,000 tracks | under 1 s | `cargo run --release -p aeri-library --example measure -- <empty dir>` |
| Resident memory after that load | under 300 MB | the same |
| Three-term query over 100,000 tracks | under 50 ms | `cargo bench -p aeri-script` |
| Render a format for 100,000 tracks | under 50 ms | the same |
| Sort 100,000 tracks by a format | under 150 ms | the same |
| Regroup a 50,000-entry playlist | under 50 ms | by hand |
| A frame while scrolling | under 16 ms | by hand |
| Keystroke to redrawn selection, 100,000 tracks | under 100 ms | by hand |
| Start-up to a drawn window, session restored | under 1 s | by hand |
