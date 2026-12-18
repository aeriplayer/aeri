# Architecture decision records

An ADR records one decision, why it was made, and what it costs. The code shows *what* was built; these files are the only place that says *why*, and why not the alternative.

## When an ADR is required

Write one **before** the code when a change does any of the following:

- adds, removes, or replaces a dependency that shapes a crate (not a patch bump);
- adds a crate, or changes which crate may depend on which;
- changes a "locked decision" or a pillar in [`ARCHITECTURE.md`](../ARCHITECTURE.md);
- changes a public trait that crosses a crate boundary (`OutputSink`, `Decoder`, `DspNode`), or the `Player` handle's existing methods;
- introduces `unsafe` somewhere new, a new thread, or a new channel between threads;
- relaxes a lint, a hook, or a `deny.toml` rule.

Not required for: bug fixes, tests, refactors inside one crate that keep its public API, documentation, and dependency patch updates.

## Rules

1. **Never contradict an accepted ADR silently.** If code needs to go against one, write a new ADR that supersedes it, and get the user's agreement first. "It was easier" is not a reason; a fact the old ADR did not know is.
2. **An ADR is not final until it is merged to `main`.** Until then, edit or delete it freely so that it states the best current plan, with no history of how it got there. After the merge, do not rewrite its decision: add a new ADR and set the old one's status to `Superseded by ADR NNNN`.
3. **Verify what can be verified before writing.** What cannot be verified yet goes under *Currently unverifiable*, with what would settle it. A claim from memory is not a verified claim.
4. **Every ADR names its costs.** A decision with no downside listed has not been thought through.
5. **Update the index:** add the decision to the "Resolved" table in `ARCHITECTURE.md`, and remove it from "Open decisions" if it was listed.
6. **One decision per ADR, and only when later work will cite it.** A step that settles nothing later steps need to look up has no ADR.

## Template

Copy this into `NNNN-short-title.md`, numbered one past the highest existing ADR.

```markdown
# ADR NNNN — Title stated as the decision

- **Status:** Proposed | Accepted | Superseded by ADR NNNN
- **Date:** YYYY-MM-DD

## Context

What forces a decision now: the facts and the constraints, all verified.

## Decision

What we do, in the present tense. Specific enough that a reviewer can tell whether a
given change follows it.

## Alternatives

Each option really considered, and the specific reason it lost.

## Consequences

What this costs, what it rules out, and what must now be kept true. Last line:
revisit when <the condition under which this should be reconsidered>.

## Currently unverifiable

Only when something is. Each claim that matters and cannot be checked today, and what
would settle it.
```

## Index

| ADR | Decision |
| --- | --- |
| [0001](0001-desktop-player-scope.md) | A foobar2000-class desktop player; no daemon, no network API |
| [0002](0002-compiled-in-extension-points.md) | Extension points are traits with registries, compiled in |
| [0003](0003-native-output-backends.md) | Native output backends; bit-perfect and gapless scoped |
| [0004](0004-engine-is-an-actor.md) | The engine is an actor; state fans out on a watch channel |
| [0005](0005-engine-plays-current-and-next.md) | The engine plays a current track and a next slot |
| [0006](0006-frontends-use-the-player-handle.md) | Frontends use one concrete `Player` handle |
| [0007](0007-symphonia-flac-mp3-first.md) | symphonia, FLAC and MP3 first; formats on demand |
| [0008](0008-library-sqlite-and-in-memory-store.md) | SQLite for persistence, an in-memory store for queries |
| [0009](0009-open-tag-metadata.md) | Open, multi-value tag map; schema waits for the library |
| [0010](0010-one-script-language.md) | One script language formats and queries tracks (syntax superseded by 0042) |
| [0011](0011-gpui-and-layout-as-data.md) | The GUI is built on GPUI; layout is data |
| [0012](0012-filesystem-through-fs-err.md) | Filesystem access goes through fs-err |
| [0013](0013-property-tests-with-proptest.md) | Property tests use proptest |
| [0014](0014-mpl-2-0-for-symphonia.md) | MPL-2.0 is allowed for symphonia's crates only |
| [0015](0015-fuzzing-with-cargo-fuzz.md) | Decoders are fuzzed with cargo-fuzz on a pinned nightly |
| [0016](0016-real-time-bridge.md) | Device sinks feed the callback through rtrb and position counters |
| [0017](0017-bit-perfect-without-hog-mode.md) | On macOS, aeri switches the device rate but never takes it exclusively |
| [0018](0018-real-time-verification.md) | The callback is verified by an in-house allocation guard and a loom model |
| [0019](0019-pipewire-stream-on-its-own-loop.md) | On Linux, a PipeWire stream runs on its own loop thread and requests the source rate |
| [0020](0020-aeri-dsp-in-place-interleaved-chain.md) | `aeri-dsp` holds an interleaved, in-place chain of compiled-in nodes |
| [0021](0021-shared-allocation-guard-crate.md) | The allocation guard lives in a shared, test-only crate |
| [0022](0022-decoder-reports-replaygain.md) | The decoder reports ReplayGain, and lists the extensions it opens |
| [0023](0023-engine-events-and-dsp-chain.md) | The engine reports events on a caller-owned unbounded channel and runs the DSP chain |
| [0024](0024-aeri-player-sequence-is-pure.md) | `aeri-player` decides what plays next in one pure value, the sequence |
| [0025](0025-player-actor-and-offers.md) | The player is an actor with one inbox; slot offers are told apart by identity |
| [0026](0026-underruns-count-only-after-playing.md) | The callback counts an underrun only once audio has played since the last flush |
| [0027](0027-engine-opens-the-slot-when-it-is-set.md) | The engine opens the slot's file when it is set, not when the current track ends |
| [0028](0028-repository-logic-lives-in-xtask.md) | Logic that checks the repository lives in `xtask`, not in hook entries |
| [0029](0029-the-engine-opens-tracks-through-an-opener.md) | The engine opens tracks through an opener, so its tests need no audio files |
| [0030](0030-aeri-changes-nothing-it-was-not-told-to.md) | aeri changes nothing the user did not ask it to change |
| [0031](0031-track-metadata-shape-names-and-schema.md) | Tags are normalised to one name per field; the library schema keeps the file's own key |
| [0032](0032-aeri-library-owns-the-database-on-one-writer-thread.md) | `aeri-library` owns the database on one writer thread and publishes snapshots |
| [0033](0033-tags-are-read-with-symphonia-and-bitrate-is-computed.md) | Tags are read with symphonia, and bitrate is computed from the file |
| [0034](0034-build-scripts-are-trusted-by-the-bytes-we-read.md) | A build script is trusted by the bytes we read, not by its crate's name |
| [0035](0035-the-allocation-guard-is-nice-assert-no-alloc.md) | The allocation guard is `nice-assert-no-alloc` |
| [0036](0036-the-licence-allowlist-holds-the-permissive-licences.md) | The licence allowlist holds the permissive licences |
| [0037](0037-the-scan-reads-on-its-own-threads-and-the-writer-applies-batches.md) | The scan reads on its own threads, and the writer applies what it finds in batches |
| [0038](0038-the-writer-keeps-a-catalogue-and-publishes-a-pointer-per-track.md) | The writer keeps a catalogue, and publishing copies one pointer per track |
| [0039](0039-the-watcher-rescans-a-root-after-it-has-been-quiet.md) | The watcher rescans a whole root after it has been quiet |
| [0040](0040-the-player-owns-the-library-and-is-opened-from-a-config.md) | The player owns the library and is opened from a config |
| [0041](0041-the-players-state-is-stored-as-edits-and-restored-stopped.md) | The player's state is stored as edits and restored stopped |
| [0042](0042-formats-use-braces-and-queries-use-search-syntax.md) | Formats use braces and queries use search syntax, in one hand-written language |
| [0043](0043-text-is-compared-by-a-folded-key.md) | Text is compared by a folded key, computed once per distinct value |
| [0044](0044-settings-live-in-a-toml-file-the-player-reads-at-open.md) | Settings live in a TOML file the player reads at open |
| [0045](0045-an-autoplaylist-is-a-playlist-with-a-stored-query-the-player-refreshes.md) | An autoplaylist is a playlist with a stored query that the player refreshes |
| [0046](0046-a-missing-settings-section-takes-its-defaults.md) | A section missing from `config.toml` takes its defaults; a section present is the whole truth |
| [0047](0047-gpui-comes-from-gpui-kit-pinned-exactly.md) | GPUI comes from `gpui-kit`, pinned exactly and kept current |
| [0048](0048-build-time-code-from-a-trusted-set-is-pinned-and-diffed-not-read.md) | Build-time code from a trusted set is pinned and diffed, not read |
| [0049](0049-one-player-per-database-held-by-a-lock-file.md) | One player per database, held by an exclusive lock on `<database>.lock` |
| [0050](0050-a-column-sort-reorders-the-playlist-itself.md) | A column sort reorders the playlist itself |
| [0051](0051-cover-art-is-read-on-demand-and-never-stored.md) | Cover art is read on demand and never stored |
| [0052](0052-the-layout-is-a-toml-file-read-in-two-passes.md) | The layout is a TOML file, read in two passes |
| [0053](0053-widgets-are-a-trait-with-typed-settings-and-a-registry.md) | Widgets are a trait with typed settings and a registry of ids |
| [0054](0054-gpui-free-layout-code-lives-in-aeri-layout.md) | GPUI-free layout code lives in `aeri-layout`, and `aeri-gui` builds its own binary |
| [0055](0055-unmaintained-notices-inside-the-gpui-set-are-ignored-by-id.md) | Unmaintained notices inside the GPUI set are ignored by id |
| [0056](0056-the-visual-language-is-native-dense-and-one-accent.md) | The visual language is native, dense and one accent |
| [0057](0057-keys-are-actions-named-in-a-keys-toml-beside-the-layout.md) | Keys are actions named in a `keys.toml` beside the layout |
| [0058](0058-work-is-tracked-as-github-issues-with-sub-issues-and-dependencies.md) | Work is tracked as GitHub issues, with sub-issues and dependencies (milestone names and backlog superseded by 0060) |
| [0059](0059-pull-requests-are-squash-merged-under-a-conventional-title.md) | Pull requests are squash-merged under a Conventional title |
| [0060](0060-milestones-are-named-for-what-they-deliver-and-the-backlog-is-issues-without-one.md) | Milestones are named for what they deliver, and the backlog is issues without one |
