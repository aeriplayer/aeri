# Design brief — Phase 7: first GUI

This is the specification for aeri's first graphical interface: a window the owner can use every day in place of the CLI. The window is a layout tree read from a file (ADR 0011). Every panel in it is a widget from a registry (ADR 0002), and every widget reaches the application through `Player` alone (ADR 0006). Columns, grouping, sorting, filters and search are scripts (Phase 6). The brief is written to be executed step by step. Where it gives a type or a file shape, build that shape. Where code and brief disagree after you have tried it, stop and raise it (see "When to stop and ask").

Read first: [`ARCHITECTURE.md`](../ARCHITECTURE.md) › Interface and Threading model, [`RUST_STYLE.md`](../RUST_STYLE.md), [`TESTING.md`](../TESTING.md), [`SCRIPTING.md`](../SCRIPTING.md), ADRs
[0002](../adr/0002-compiled-in-extension-points.md),
[0006](../adr/0006-frontends-use-the-player-handle.md),
[0011](../adr/0011-gpui-and-layout-as-data.md),
[0034](../adr/0034-build-scripts-are-trusted-by-the-bytes-we-read.md),
[0040](../adr/0040-the-player-owns-the-library-and-is-opened-from-a-config.md),
[0041](../adr/0041-the-players-state-is-stored-as-edits-and-restored-stopped.md),
[0044](../adr/0044-settings-live-in-a-toml-file-the-player-reads-at-open.md),
[0045](../adr/0045-an-autoplaylist-is-a-playlist-with-a-stored-query-the-player-refreshes.md).

## Outcome

```bash
cargo run --release -p aeri-gui
```

A window opens with the restored session, stopped at its resume point. On the left, a library tree (album artist, then album) and a genre filter in tabs, above a search box. On the right, playlist tabs over a playlist view with scripted columns and album group headers, then cover art, transport controls, a seekbar and volume, and a status bar. Double-clicking a row plays it. Dragging rows reorders them. Clicking a column header sorts the playlist by that column. Typing in the search box narrows the library selection as you type, and the selection can be played or sent to a playlist. Space pauses, and the usual keys skip, seek and change volume. Quitting and starting again restores the session.

Every piece of that window is named in `~/.config/aeri/layout.toml`, which aeri writes once with the default layout and never again. Editing the file and restarting rearranges the window.

Every step lands with its tests. `just check` stays green.

## Rules for this work

- **Signatures here are shapes, not gospel.** None of the code in this brief has been compiled, and GPUI's API changes weekly. If the compiler or clippy objects, fix the signature in the idiomatic direction and keep the intent.
- **Step 1 can end the brief.** It verifies GPUI before any screen is built (ADR 0011). If it fails, stop: the fallback is the owner's decision, recorded in a new ADR, and Steps 2 onward are rewritten for it.
- **Add each dependency with the first line of code that uses it.** The only new external crates this brief names are in D1, plus whatever those bring with them. Check each against `deny.toml`, Cargo's seven-day cooldown, and its build script when it is added (ADR 0034). Anything else is a question for the owner.
- **Only `aeri-gui` and `aeri-layout` are new, and only `aeri-gui` names GPUI.** Beneath them, the only changes are the ones Steps 2 and 3 name, in `aeri-script`, `aeri-library` and `aeri-player`. A toolkit switch then costs `aeri-gui` alone (ADR 0011).
- **ADR first.** Step 1 (where GPUI comes from, with the spike's results), Step 2 (one player per database), Step 3 (sorting reorders the playlist; covers are read on demand), Step 4 (the layout file, the widget trait, the two new crates) and Step 5 (the visual language) each need an ADR ([`adr/README.md`](../adr/README.md)).
- **One step per commit**, on the `phase-7` branch. The spike in Step 1 is on its own branch and is never merged.

## Decisions

Proposed by this brief and accepted by the owner on 2026-11-29. Each row gives the decision and what it hinges on. D1 is accepted provisionally: Step 1 confirms or overturns it. The owner asked on 2026-11-29 that GPUI be pinned and kept current, through `gpui-kit` (D1), and that gaps be settled in this brief rather than met as they come, except where only GPUI itself can settle them: those are Step 1's.

| | Question | Proposal | Applies in |
| --- | --- | --- | --- |
| D1 | Where GPUI comes from | **`gpui-kit` alone, from crates.io, pinned with an exact `=` version and kept current.** `gpui-kit` (0.11.0, `longbridge/gpui-kit`) is the facade its authors intend an application to depend on: "an application lists `gpui-kit` alone". It pins the matching set of `gpui-pre`, `gpui-pre-macros` and `gpui-pre-platform` exactly, and re-exports GPUI as `gpui_kit::*`, with `gpui-base`, `gpui-component` (feature `component`) and the bundled icons (feature `assets`) beside it. Depending on it, not on `gpui-component` and `gpui-pre` by hand, means one version to pin and a set guaranteed to match. It has `default-features = false` and lists `component`, `assets` and `x11` (Step 1 confirms `assets` and `x11` are needed), with `test-support` in dev-dependencies; `gpui-fast`, an alternative renderer, stays off. **Kept current:** aeri takes each `gpui-kit` release once it clears the seven-day cooldown, at the latest when a step that touches `aeri-gui` begins, in a `build(gui)` commit of its own with the full gate and the API changes it forces. The pin makes each upgrade deliberate; keeping it current keeps each one small while GPUI is under heavy development. **Why not `gpui`:** it was last published to crates.io on 2025-10-22 (0.2.2) and has no AccessKit; `gpui-pre` is a weekly snapshot of Zed's `gpui` (0.3.14 is "snapshot of zed@f126950") whose dependencies include `accesskit`. ADR 0011's "`gpui-component` 0.9.1" already depended on `gpui-pre` 0.3.12, not on `gpui` 0.2.2. The other alternative, `gpui` from Zed's git repository at a pinned revision, needs an `allow-git` exception in `deny.toml` (today `unknown-git = "deny"`), brings no component library, and leaves the text input, slider, splitters, tabs, tree and table to be hand-built. **The cost:** every crate in the set has one publisher, `huacnlee`, on top of Zed; many more crates to vet (`gpui-pre` alone has 76 direct dependencies; Step 1 counts the lockfile); and a toolkit that moves every week, so `aeri-gui` pays a small upgrade most weeks rather than a large one rarely. | Step 1, then every step |
| D2 | The layout file | **TOML, `layout.toml`, beside `config.toml`, under ADR 0044's rules:** written once with the default layout, never written again by aeri this phase, an error naming file, line and key if it does not parse. The workspace's `toml` is 1.2.1, which implements TOML 1.1, whose inline tables may span lines, so a tree nests readably (probed). One configuration language and no new dependency. RON nests more naturally and would be one more format and crate. | Step 4 |
| D3 | Widgets and the registry | **A `Widget` trait with typed settings, and a registry of string ids, as ADR 0002 says.** The layout names a widget by id; the registry maps the id to a constructor that deserialises that widget's own settings type at load, so a bad setting is an error at start naming the line, not a surprise when the panel draws. The registry is a `static` slice, compiled in. A serde-tagged `enum` of widgets would be shorter, and was rejected because ADR 0002 names a trait and a registry for exactly this. | Step 4 |
| D4 | GPUI-free code lives in its own crate | **`aeri-layout`: the layout tree and its parsing, columns and grouping, selection arithmetic, the keymap, and how filters and search combine into one query.** It depends on `aeri-script`, `aeri-core`, `serde` and `toml`, never on GPUI, and takes `aeri-script`'s 100% line floor and the Miri exclusion for the same reason. `aeri-gui` keeps only views. The coverage floors in `xtask` are per package, so a 100% floor on part of `aeri-gui` would need an excluded path (AGENTS rule 3); a crate draws the line without one. **The cost:** one more crate, and its API is a boundary inside the GUI. | Step 4 |
| D5 | How widgets see the player | **Three models per window, one per watch channel:** `Entity<Session>` (`PlayerState`), `Entity<Playback>` (`PlaybackState`) and `Entity<LibraryModel>` (the snapshot), each fed by a GPUI task that awaits its `watch::Receiver` (`tokio::sync::watch` needs no runtime), stores the value and calls `cx.notify()`. A widget observes only the models it reads, so the 10 Hz position updates (`PUBLISH_EVERY`, 100 ms) re-render the seekbar, not the playlist view. Views that derive data (groups, facets) recompute only when the `Arc` they derive from changes (`Arc::ptr_eq`). Commands are `Player`'s async methods spawned on GPUI's foreground executor; an error is shown in the status bar, never dropped. | Steps 4, 8 |
| D6 | One player per database | **`Player::open` takes an exclusive lock on `<database>.lock`** (`fs_err::File::try_lock`; probed: `fs-err` 3.3.2 wraps `std::fs::File::try_lock`, and a second handle on macOS gets `WouldBlock` on rustc 1.100). A second `open` fails with a new `PlayerError::InUse`. Without it, `aeri scan` while the GUI runs gives one database two writers and one device two engines. **This changes an existing method**, `Player::open`, and `with_fake_sink` with it. **The cost:** the CLI cannot run while the GUI is open. Controlling a running instance stays an open decision. | Step 2 |
| D7 | Sorting by a column | **A header click reorders the playlist itself**, as foobar2000 does, with one `Edit::Reorder` (ADR 0045); a second click reverses it. The order is what plays, so a view-only sort would show one order and play another. An autoplaylist refuses: its order is its query's `sort:`. | Steps 3, 6 |
| D8 | Where search, filters and the library tree put their result | **Into a library selection the GUI holds in memory, not a playlist.** The tree, the filters and the search box combine into one `Query` (`aeri-layout`), evaluated with `aeri_script::search` on GPUI's background executor, newest answer wins, no debounce. A playlist view can show the selection; playing it or "send to playlist" creates or fills a real playlist. An autoplaylist the GUI owns was considered and rejected: a broad search would write up to 100,000 entry edits to the database per settled keystroke and per library change, the GUI would need a stored role to find it again after a rename, and typing would change what plays next whenever it was active. **The cost:** the playlist view shows two kinds of source, a `Playlist` or the selection, and the selection does not survive a restart. | Step 10 |
| D9 | Cover art | **Read on demand, never stored.** `Player::cover(&Track)` reads the embedded front cover through symphonia, else the first of `cover`, `folder`, `front` (`.jpg`, `.png`) in the track's directory. Embedded first, because it travels with the file. The list is a constant this phase, as Phase 6's default search fields were, so `config.toml` gains no section. It runs off the player thread. No cache until a measurement asks for one. | Steps 3, 11 |
| D10 | The binary | **`aeri-gui` builds its own binary, `aeri-gui`.** `aeri` stays the CLI. Phase 8 packages the GUI as `aeri.app`; until then it runs unbundled from `cargo run`. CI's Linux jobs build `--workspace`, so they build `aeri-gui` too, with GPUI's system packages installed; leaving it out of them would be an exception for the owner. | Steps 1, 4 |
| D11 | Keyboard shortcuts | **GPUI actions and a keymap in `keys.toml`, beside `layout.toml`, owned by `aeri-gui`** and written once with the defaults, as the layout is. Not in `config.toml`: the player reads that file with `deny_unknown_fields`, and key bindings are a frontend's business, not the player's. A binding names an action by a stable id and a keymap context (playlist, search box, global), so space types a space in the search box and pauses elsewhere. `secondary` is cmd on macOS and ctrl on Linux. | Step 12 |
| D12 | A section missing from `config.toml` | **A section missing from the file takes its defaults; a section present is the whole truth**, and within it ADR 0044's rule stands: an entry deleted stays deleted. Decided now, though this phase adds no section, because the next phase that does would otherwise have to choose under pressure, and a file written by an older aeri lacks every newer section. It refines ADR 0044, which is merged, so it is a new ADR (Step 0). | Step 0 |

### Budgets

On the owner's Mac, release build, with the 100,000-track synthetic library of Phase 6 Step 7 and a 50,000-entry playlist:

- **Scrolling** the playlist view, five scripted columns and group headers: no frame over 16 ms. GPUI renders only the visible rows; each is one `Format::render_into` per column.
- **Regrouping** a 50,000-entry playlist after an edit: under 50 ms, off the UI thread if it is longer.
- **Search as you type:** under 100 ms from keystroke to redrawn selection (Phase 6 measured 31 ms for a three-term search).
- **Start-up** to a drawn window with the session restored: under one second.

If a budget is missed, stop and raise it before caching or indexing.

## The layout file

This section is the specification Step 4's ADR records.

```toml
# Written by aeri on first run; aeri never writes this file again. Delete it to get the
# default layout back.
[window]
width  = 1400
height = 900

[root]
kind = "split"
axis = "row"
sizes = [1, 3]
children = [
  { kind = "split", axis = "column", sizes = [4, 1], children = [
    { kind = "tabs", titles = ["Library", "Genres"], children = [
      { kind = "widget", widget = "library-tree", settings = { levels = ["{albumartist}", "{album}"] } },
      { kind = "widget", widget = "filter", settings = { key = "{genre}" } },
    ] },
    { kind = "widget", widget = "search" },
  ] },
  { kind = "split", axis = "column", sizes = [1, 20, 2, 1], children = [
    { kind = "widget", widget = "playlist-tabs" },
    { kind = "widget", widget = "playlist", settings = { group = "[{albumartist} — ][{date} — ]{album}", columns = [
      { title = "#",      format = "{tracknumber}", width = 40, align = "right" },
      { title = "Title",  format = "{title}" },
      { title = "Artist", format = "{artist}" },
      { title = "Length", format = "{length}", width = 64, align = "right" },
    ] } },
    { kind = "split", axis = "row", sizes = [1, 6, 1], children = [
      { kind = "widget", widget = "cover" },
      { kind = "split", axis = "column", sizes = [1, 1], children = [
        { kind = "widget", widget = "transport" },
        { kind = "widget", widget = "seekbar" },
      ] },
      { kind = "widget", widget = "volume" },
    ] },
    { kind = "widget", widget = "status", settings = { format = "{codec} {samplerate} Hz | {length}" } },
  ] },
]
```

- **Three kinds of node:** `split` (an `axis`, `row` or `column`, children, and relative `sizes`, one per child), `tabs` (children, each a page, and `titles`, one per child), and `widget` (an id from the registry, and that widget's own `settings`, which may be left out when it has none).
- **Settings are nested, not flattened**, because serde cannot reject unknown keys in a flattened table. Every table rejects unknown keys.
- **Two passes, parse then convert.** The file is read into plain structs, `kind` a field like any other, each `settings` a `toml::Spanned<toml::Table>`; then a pure function converts that into the typed tree, checking `kind`, `sizes` and `titles` and handing each widget's table to its constructor. A probe with `toml` 1.2.1 settled the shape: plain structs with `deny_unknown_fields` report an unknown key at its line and column, and a widget's own settings type deserialises from the spanned table, whose span gives the line for its errors. A serde internally tagged enum (`tag = "kind"`) was tried and rejected: every error points at line 1, and `Spanned` inside it fails to deserialise at all.
- **Every format and query in the file is parsed at load** with the player's fallback table, so a typo is an error at start naming the file, the line and the script's own caret, not a blank column.
- **An unknown widget id, an unknown key, or `sizes` or `titles` of the wrong length is an error** naming the file and line. Nothing is ignored, so a misspelt setting cannot silently do nothing.
- **A broken file opens a window that shows the error and nothing else**, with the path to fix. aeri does not guess a layout, as it does not guess settings (ADR 0044).
- **Resizing a splitter in the window is not saved** this phase: the file is never written (ADR 0011: editing the layout comes later). Saving sizes is the first piece of the in-app editor.

## Step 0 — open the phase

- Phase 6 was merged to `main`; `phase-7` starts from it.
- Link this brief from the roadmap's Phase 7 section.
- Write D12's ADR, refining ADR 0044. Documentation only.
- Steps 2 and 3 do not depend on GPUI and may be built while Step 1 waits for the cooldown or the owner; Step 4 onward waits for Step 1.
- Phase 5's Step 11 and Phase 6's Step 12 were deferred to this phase. They are part of Step 13 here, unchanged ([checklist](phase-6-verification.md)).

Done when: the roadmap links the brief, D12's ADR is written, and the owner has accepted D2 to D12 and D1 provisionally.

## Step 1 — verify GPUI (spike)

ADR 0011 requires this before any screen. Build the spike on a branch of its own, `spike/gpui`, in a throwaway crate, and never merge it. What it proves goes into the ADR; what it was goes away.

Prove, and record each result with the date and the versions:

1. **It builds under our policy.** `cargo deny check` passes with `gpui-kit` at an exact version and the features D1 lists: list every licence not on the allowlist, every build script ADR 0034 would have to pin (GPUI compiles shaders; read each script), every duplicate version, and how many crates the lockfile gains. Record a clean release build's time and the binary's size. None of this is relaxed in the spike to make it pass: what fails is reported.
2. **A 50,000-row table** of synthetic tracks with five columns rendered by `aeri_script::Format`, scrolled by trackpad and by scrollbar drag, filtered live from a text input. Measure frame times against the budgets above, with GPUI's own frame timing or Instruments.
3. **A splitter tree from TOML:** the example file above deserialised and drawn as nested resizable splits and tab stacks, with placeholder panels.
4. **Accessibility.** With VoiceOver on, a button and a table row are announced. Only the owner can hear this; say it is owed if it was not done.
5. **Linux.** The system packages `gpui-kit` needs to build (Wayland, X11, Vulkan), added to the spike's CI so both Linux jobs build it. Running it on Linux waits for the Linux spike (roadmap).
6. **Headless tests.** A test with GPUI's test context (`#[gpui::test]` or its current equivalent) that opens the table view and asserts a row's text, run by `cargo test` with no window server.

Then write the ADR for D1 with these results under Context, and the costs the spike found. If any of 1 to 5 fails, stop and raise it with the owner, with what failed and the fallbacks the spike saw (ADR 0011).

Done when: the ADR is accepted by the owner, or the owner has chosen a fallback.

## Step 2 — one player per database

ADR first: D6. `aeri-player` only.

```rust
#[non_exhaustive]
pub enum PlayerError {
    // …
    /// Another aeri has the database open.
    InUse { database: PathBuf },
}
```

- **The lock file is `<database>.lock`**, created if missing and never deleted, so there is no stale-lock race: the operating system drops the lock when the process ends, however it ends.
- `Player::open` and `with_fake_sink` take the lock before they open the library or the engine. **It is released only after the library's writer has joined**, so a player opened the moment the last one drops sees every write. `Player` is `Clone`; the lock belongs to whatever is dropped last, after the writer.
- `aeri-cli` prints the error as it is and exits non-zero.

Done when: a test opens two players on one database and the second gets `InUse` naming the path; a test drops a player right after an edit, opens a new one at once, and finds the edit. An integration test runs `aeri scan` against a database a test holds and sees the message.

## Step 3 — what the GUI needs from beneath

ADR first: D7 and D9. New methods only, beyond Step 2. Four commits:

- **3a, playlists:** `rename_playlist(id, String)`, `delete_playlist(id)`, and `move_playlist_before(id, Option<PlaylistId>)` for tab order. Each is an edit stored as ADR 0041 stores all edits; the library gains the edits, and a migration if tab order needs a column. `PlayerState::playlists` changes its documented contract from "in the order they were created" to "in tab order". Deleting the active playlist leaves no playlist active; deleting the playlist that holds the current entry keeps it playing, as removing that entry does today.
- **3b, moving and sorting (D7):** `move_entries_before(playlist, Vec<EntryId>, Option<EntryId>)` moves a selection as one `Reorder`, so a drag is one edit and one published state, as ADR 0045 chose for refreshes. `sort(playlist, Vec<SortKey>)` stores one `Reorder` too, and returns `ReadOnly` for an autoplaylist. `aeri-script` makes public what both need: `pub enum Direction`, `pub struct SortKey { key: Key, direction: Direction }`, `pub fn sort(&[SortKey], &[Arc<Track>]) -> Vec<usize>` (the order `search` uses today), and `Query::and(self, Query) -> Query`, so the GUI never builds query text from strings.
- **3c, volume steps:** `step_volume` and `VOLUME_STEP_DB` move from `aeri-cli` to `aeri-player` beside `Volume`'s re-export, so both frontends step alike.
- **3d, cover art (D9):** `cover(&self, track: &Track) -> Result<Option<Cover>, PlayerError>`, async, where `Cover` holds the bytes and the image format. `aeri-library` reads the embedded picture from symphonia's `Visual`s (0.6.1: `usage: Option<StandardVisualKey>`, `FrontCover` among the keys, `media_type`, `data`) and looks for the files, on a thread of its own, never the player thread or the writer.

Done when, against `FakeSink`: each playlist edit survives drop and reopen; deleting the active and the current playlist behaves as above; a move of three scattered entries is one published state and survives reopen; a sort is stable, matches `search`'s order for the same keys, and is refused on an autoplaylist; `cover` finds an embedded picture in a new fixture, a `cover.jpg` beside a track without one, and nothing for a track with neither.

## Step 4 — create `aeri-layout` and `aeri-gui`: the shell, the layout, the registry

ADR first: D2, D3, D4 and D10, and both crates' places in the graph. Update AGENTS.md § 2 and `ARCHITECTURE.md`. In `deny.toml`, restrict `gpui-kit` to `aeri-gui`, and `gpui-pre`, `gpui-component` and the rest of the set to `gpui-kit` and each other, with `wrappers`, as Step 1 found them, so nothing else can name GPUI.

```rust
// aeri-gui
/// A panel the layout can place, named by a stable id (ADR 0002).
pub trait Widget: Render + Sized + 'static {
    /// The id the layout file names this widget by.
    const ID: &'static str;
    /// This widget's own settings, read from its `settings` table in the layout.
    type Settings: DeserializeOwned;
    fn new(settings: Self::Settings, models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self;
}

/// Every widget compiled into aeri, by id.
pub static REGISTRY: &[WidgetEntry] = &[/* WidgetEntry::of::<PlaylistView>(), … */];
```

- **`main` resolves `config.toml` and `layout.toml`** the way `aeri-cli` resolves `config.toml` (a pure function of the environment), opens the `Player` (an `InUse` error is shown in a window, not a terminal), builds the models (D5), parses the layout, and opens the window.
- **Layout parsing is in `aeri-layout`**, a pure function from text and a fallback table to a `Layout` tree or an error with a span. It is tested like `aeri-script`: unit tests for each error, fixtures for every node kind, and a property test over generated layout text (well-formed trees parse, and each mutation that breaks a rule yields that rule's error). The default file is parsed in a test, so it can never ship broken. There is no printer: aeri never writes the layout.
- **The default layout is `include_str!("default-layout.toml")`**, written to disk when no file exists, create-only, as ADR 0044 writes `config.toml`.
- **A placeholder widget** (`"text"`, a format rendered for the current track) proves the registry end to end. The real widgets arrive in Steps 6 to 12.
- **Testing.** `aeri-layout` carries a 100% line floor and joins the crates Miri leaves out (no `unsafe`, no floats). `aeri-gui` is tested with GPUI's test context where Step 1 showed it works and by the owner's use; it is left out of Miri because its code runs over GPUI's foreign calls, and the exclusion says so. Record its coverage on first measurement and set its floor there, with the owner. `TESTING.md` says which code is tested how.

Idiom note: **an associated `const` and an associated `type`** let each widget declare its id and its settings type in its own `impl`, checked by the compiler. `WidgetEntry::of::<T>()` turns that into a plain value (an id and a function pointer) the registry can list, because a slice cannot hold types, only values. A `HashMap` filled at start-up would do the same at run time and could be forgotten; the `static` slice cannot.

Done when: `cargo run -p aeri-gui` opens a window drawn from the default layout with placeholders, and from an edited file after a restart; a broken file shows its error; the layout tests pass; both Linux CI jobs build and test the workspace with `aeri-gui` in it.

## Step 5 — the visual language

ADR first; it resolves `ARCHITECTURE.md`'s open decision "GUI visual language". Decide it before the widgets, so they are not restyled afterwards.

The proposal: **native and dense.** The system UI font; one row height for every list, sized for density like foobar2000 rather than for touch; light and dark following the system appearance; one accent colour; spacing on a 4-point grid. All of it as named tokens in one module, built on `gpui-component`'s theme, so a later theme file has one place to override. No user theming this phase.

Done when: the ADR names the tokens with their values, and the owner has seen a screenshot of the placeholder window in both appearances. From here, each widget step's review checks that it uses the tokens only.

## Step 6 — the playlist view

The centre of the interface. It shows a `Playlist` or the library selection (D8).

- **Columns** are formats from the widget's settings, each with a title, an optional width and an alignment. Rows are virtualised (GPUI's uniform list or `gpui-component`'s table, whichever Step 1 measured); each visible cell is one `render_into` into a reused `String`.
- **Grouping:** a format whose value changes starts a header row. Group boundaries come from a pure function in `aeri-layout`, recomputed only when the playlist's `Arc` changes (D5), off the UI thread if the budget requires it.
- **Selection:** click, shift-click, secondary-click, secondary-A, arrow keys. Selection is per view and is not stored.
- **Activation:** double-click or Return plays the entry (`play_entry`). The current entry is marked.
- **Drag to reorder** within the playlist: one `move_entries_before` (Step 3b). An autoplaylist and the selection show no drag affordance.
- **Header click sorts** (D7).
- **Delete** removes the selected entries.

Done when: pure tests cover grouping, selection arithmetic and the drag's target; GPUI tests drive a click, a double-click, a drag, a header click and Delete, and check the commands sent; the scroll and regroup budgets are measured and recorded in `TESTING.md`.

## Step 7 — playlist tabs

One tab per playlist, in the player's order. **Clicking a tab shows that playlist; it does not change the active one.** Playing an entry from it does: `play_entry` already makes its playlist active (`actor.rs`). The tab of the active playlist is marked, so what you see and what plays next can differ visibly, as in foobar2000. Double-click renames in place; a `+` creates one; a context menu deletes, after a confirmation, because nothing undoes it. Dragging a tab reorders (`move_playlist_before`). An autoplaylist's tab shows that it is one, and its context menu edits the query.

Done when: a GPUI test creates, renames, reorders and deletes through the tabs, and the player's state agrees; clicking a tab leaves `active` unchanged.

## Step 8 — transport, seekbar, volume

- **Transport:** previous, play/pause, stop, next; playback order and stop-after-current as a menu.
- **Seekbar:** position and duration from `Playback` (D5); dragging previews and seeks once on release, so a drag is one seek, not hundreds.
- **Volume:** a slider in decibels, stepped by Step 3c's function from the keys. Dragging previews and sends `set_volume` on release, so a drag is one stored edit. No mute this phase: a stored silent volume would leave nothing to unmute to after a restart.

Done when: GPUI tests check that one seekbar drag sends one seek and one volume drag one `set_volume`, and that the controls reflect the state; the owner has used them while listening (owed until done).

## Step 9 — library tree, filters, search

- **Library tree:** levels are formats (`["{albumartist}", "{album}"]` by default), built with `aeri_script::facet` over the snapshot, level by level as nodes open, so a 100,000-track library does not build every leaf.
- **Filter panels** are the fooyin kind: each is a facet list, and the selection in one narrows the next.
- **Search box:** a query, parsed as typed; a parse error underlines its span in the box and changes nothing.
- **All three combine into one query** with `Query::and` (`aeri-layout`, Step 3b), never by building text, and the selection is that query's result (D8). Double-click on a tree node or filter value plays the selection; a context menu sends it to a new playlist (`create_playlist`, then `append_tracks`).
- Facets and the selection run on GPUI's background executor, newest answer wins.

Done when: pure tests cover the combination of tree, filter and search, including values with quotes, spaces and non-ASCII; the search budget is measured; a GPUI test types a query and sees the selection change.

## Step 10 — cover art, status bar, window title

- **Cover:** the current track's cover (D9), decoded by GPUI's image support and scaled to fit; nothing drawn when there is none.
- **Status bar** and **window title:** formats from their settings over the current track, with the playback state, and the last command error (D5) until the next command succeeds.

Done when: tests cover the formats' inputs; the owner has seen embedded and folder covers (owed until done).

## Step 11 — keyboard shortcuts

Every command a widget offers is a GPUI action with a stable id. The defaults: space (play/pause, outside text inputs), secondary-→ and secondary-← (next, previous), → and ← (seek 5 s, in the playlist view), secondary-↑ and secondary-↓ (volume), secondary-F (focus search), secondary-T (new playlist). The table is `keys.toml` (D11), parsed by `aeri-layout`; an unknown action, context or malformed key is an error naming the file and line.

Done when: tests parse the default table and malformed ones, and a GPUI test sends a keystroke in each context and sees its action, or none.

## Step 12 — docs and status

`ARCHITECTURE.md`'s crate graph, Interface section and Open decisions ("GPUI verification", "Layout file format", "GUI visual language" move to Resolved); the README's Status and the roadmap; a user guide to `layout.toml` and `keys.toml` (every kind, every widget and its settings, every action) in `docs/LAYOUT.md`, written for users, as `SCRIPTING.md` is.

Done when: the docs say what is true.

## Step 13 — verify by use

Only the owner can do this. Use the GUI as your player for a week on your own library, with a release build from `phase-7`. Then:

- The Phase 6 checklist ([`phase-6-verification.md`](phase-6-verification.md)), through the GUI where it can be and the CLI where it cannot (with the GUI closed, D6). It includes Phase 5's Step 11.
- Each budget above, timed on your library.
- VoiceOver over the playlist view and the transport (Step 1's check, on the real window).
- A list of what you reached for and could not do. Each item becomes a roadmap entry or a fix with a failing test first.

Record the result in the README's Status and the roadmap. The Linux spike (roadmap) follows this phase.

## What this brief verified

Checked on 2026-11-29:

- On crates.io: `gpui` 0.2.2 (2025-10-22, Apache-2.0) is its newest release, and its dependencies have no `accesskit`; its build dependencies include `bindgen`, `cbindgen` and `naga`. `gpui-component` 0.11.0 (2026-11-23, Apache-2.0, `longbridge/gpui-kit`) depends on `gpui-pre =0.3.14`, `gpui-pre-macros`, `gpui-pre-sum-tree`, `gpui-base` and `gpui-kit-assets`, among 40 non-optional dependencies, including `lsp-types`, `markdown`, `ropey =2.0.0-beta.1`, `rust-i18n` and `notify`. Versions 0.3.0 to 0.5.0 depended on `gpui ^0.2.2`; 0.8.0 and 0.9.1 on `gpui-pre`. `gpui-kit` 0.11.0 (2026-11-23, Apache-2.0, one owner, `huacnlee`) depends on `gpui-pre`, `gpui-pre-macros` and `gpui-pre-platform` at `=0.3.14` (the last with `font-kit`, `wayland` and `runtime_shaders` enabled, on every target but iOS and Android), `gpui-base`, and optionally `gpui-component` and `gpui-kit-assets`; its features include `component`, `assets`, `x11` (the three defaults), `test-support`, `inspector` and `gpui-fast`; its crate documentation says `use gpui_kit::*;` is GPUI and that it defines its own `actions!` so an application needs no dependency named `gpui`. `gpui-pre` 0.3.14 (2026-11-23, Apache-2.0, repository `zed-industries/zed`, described as a snapshot of `zed@f126950`) has one owner, `huacnlee`, who also publishes `gpui-component`; it has 76 normal dependencies, `accesskit` among them, and `embed-resource` as a build dependency. Under the seven-day cooldown, 0.11.0 and 0.3.14 become usable on 2026-11-30.
- For comparison, the newest releases: `iced` 0.14.0, `slint` 1.19.1, `egui` 0.37.0, `floem` 0.2.0, `xilem` 0.4.0. None was evaluated.
- In this repository: `deny.toml` denies unknown git sources and builds the crate graph from `wrappers`; CI builds `--workspace` on both Linux targets; the workspace's `toml` is 1.2.1 (TOML 1.1), and it parses the example layout above, multi-line inline tables and trailing commas included (a probe into `toml::Table`, not into the layout types); `fs-err` 3.3.2 has `try_lock`, and `std::fs::File::try_lock` on a second handle returns `WouldBlock` on macOS with rustc 1.100; the engine publishes position-only changes at most every 100 ms; `Player` has no method to rename, delete or reorder playlists, move several entries at once, sort, or read pictures; `aeri-script`'s sort and `And`/`Or` are crate-private; `aeri-player`'s settings reject unknown keys; `step_volume` is in `aeri-cli`; `play_entry` sets the active playlist; symphonia 0.6.1's `Visual` carries a `FrontCover` usage, a media type and the bytes; plain structs with `deny_unknown_fields` and `toml::Spanned` report lines in `toml` 1.2.1 and an internally tagged enum does not (probes); the coverage floors are per package; ADR 0002 names "the GUI's widget trait" and a registry of string ids.

Not verified: every GPUI and `gpui-component` API named here (uniform list, table, test context, actions, keymap contexts, image decoding, theme), which is Step 1's job. Whether `gpui-pre`'s AccessKit support is wired up on macOS. Its build scripts, licences and Linux system packages. foobar2000's and fooyin's default cover search order.

## When to stop and ask

Stop and raise it with the owner, do not improvise, when:

- Step 1 fails any of its checks, or passes only by relaxing `deny.toml`, a lint or the cooldown;
- `gpui-kit` cannot be upgraded to its newest release past the cooldown, or anything needs a GPUI crate other than through it, or a git source;
- a widget needs anything from the application that `Player` does not offer, beyond Step 3's additions;
- an existing `Player` method needs to change beyond Step 2's;
- a budget above is missed;
- the layout file needs a shape the example above cannot express;
- a check fails and the only fix you can see is to weaken the check.

## Not in this phase

Editing the layout inside the application, and saving splitter sizes. A settings window. A tag editor, the DSP chain editor and the equaliser. Themes and user styling. The queue viewer. Mute. Dropping files from Finder. Configurable cover sources and a cover cache. New sections in `config.toml` (D12 says what a missing one will mean). Playback statistics. Device selection. Controlling a running instance from the CLI. Waveform seekbar, spectrum, lyrics. MPRIS, Now Playing, media keys and packaging (Phase 8). If a step seems to need one of these, the step is being over-built.
