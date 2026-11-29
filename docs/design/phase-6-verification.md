# Phase 6 verification by use

Step 12 of [the brief](phase-6-scripting.md). Only the owner can do it. Tick each box, write what you saw under it, and hand the file back: every `Found:` line that is not "nothing" becomes a fix with a failing test first.

Use your real library, a build from `phase-6` (`cargo build --release -p aeri-cli`), and your real `config.toml`. Back up the database first if it matters: copy the database file (`aeri --help` says where it is).

## 0. Setup

- [ ] `aeri scan <your music directory>` finishes. Note the counts: _____
- [ ] The first run wrote `config.toml` (`~/.config/aeri/config.toml`; if you already have one in `~/Library/Application Support/aeri/`, move it). It lists four fallbacks.

## 1. Search finds what you know is there

Search for a dozen things by their plain ASCII spelling as well as their own. Note anything not found.

- [ ] `aeri search motorhead` finds Motörhead. Found: _____
- [ ] `aeri search dodheimsgard` finds Dødheimsgard. Found: _____
- [ ] `aeri search mgla` finds Mgła. Found: _____
- [ ] A track with several artists is found by each of them: `aeri search artist:<one of them>`. Found: _____
- [ ] A compilation is found by a track artist, not only the album artist. Found: _____
- [ ] `aeri search "<a phrase from a title>"`, `aeri search "<artist> -live"`, `aeri search "<a> OR <b>"` behave as `docs/SCRIPTING.md` says. Found: _____
- [ ] `aeri search "date:1990..1999 sort:date"` and `aeri search "<artist> sort:-length limit:5"` order and limit as expected. Found: _____
- [ ] Anything that should match and does not, or the reverse: _____

## 2. Speed

- [ ] `time aeri search "<three words that match a lot>" > /dev/null` takes under 50 ms of search on your library (the process start and the snapshot load are extra). Time: _____ Library size: _____
- [ ] `time aeri search "" --format "{artist} {title}" > /dev/null` (every track rendered) is under 50 ms plus the same extras. Time: _____
- [ ] `aeri search "sort:artist sort:album" > /dev/null` is not slow enough to notice. Time: _____

## 3. Settings follow the file

- [ ] Delete the `title = ["filename"]` entry, run `aeri search "path:<an untitled file>"`: the file now renders as nothing, not its name.
- [ ] Put `title = ["filename"]` back. It renders by its name again.
- [ ] Add `artist = ["conductor"]` (or another tag you have), restart: `{artist}` shows it for a track with no artist.
- [ ] Break the file (delete a `]`): `aeri search x` stops, naming the file and the line. Fix it.
- [ ] Delete the whole file: the next run writes the defaults again.

## 4. Formats

- [ ] Write the formats you would want as playlist columns, and run each with `aeri search "" --format "<format>" | head`. List them, and mark any you could not express:
  - _____
  - _____
  - _____
- [ ] A wrong format prints the source with carets under the mistake and exits non-zero: `aeri search "" --format "{shout(artist)}"`.
- [ ] A format with an accented character before the mistake puts the carets under it.

## 5. Autoplaylists

- [ ] `aeri autoplaylist "<name>" "<query>"` prints a count that matches `aeri search "<query>"`.
- [ ] `aeri play` plays it, and the tracks come in the query's `sort:` order.
- [ ] While `aeri play` runs, copy in a file that matches. Within a few seconds of the scan finishing it joins the playlist (check with `aeri export "<name>" /tmp/x.m3u8`).
- [ ] Remove a file that matches and is **not** the one playing: it leaves. The track playing is not interrupted.
- [ ] Remove the file that **is** playing. Note what happened (the track should end and playback should go on to the next): _____
- [ ] Quit and run `aeri play` again: the same playlist, in the same order.
- [ ] `aeri autoplaylist "<same name>" "x"` refuses, saying the name is taken.

## 6. While something else plays

- [ ] With `aeri play` running, `aeri search motorhead` in another terminal works and does not disturb the audio. (This is the open question of whether `search` takes the output device.)

## 7. Phase 5 Step 11, in the same sitting

- [ ] A rescan after you add, change and delete files reports them correctly.
- [ ] The library follows a change under a root without a rescan by hand, after about two seconds of quiet.
- [ ] Playlists, queue, order, volume and position survive quitting and starting again.

## Result

Write one line per section: passed, or what failed. Then say whether Phase 6 can close.

- Setup: _____
- Search: _____
- Speed: _____
- Settings: _____
- Formats: _____
- Autoplaylists: _____
- Alongside playback: _____
- Phase 5 Step 11: _____
