<!-- rumdl-disable MD033 MD041 -->
<p align="center">
  <img src="docs/assets/logo-v1.svg" width="160" alt="The aeri logo: a round maple tabletop with a blue resin river running through it">
</p>

<h1 align="center">aeri</h1>

<p align="center">A music library, looked after properly. Playlists first, tags you can trust, written in Rust.</p>
<!-- rumdl-enable MD033 MD041 -->

> [!NOTE]
> aeri is in early development. Today it plays FLAC and MP3 files, directories of them, and M3U playlists from the command line. Nothing has been released.

## What aeri is

Most players treat your library as a pile of files to play. aeri treats it as something you curate: scanned, tagged, searched, sorted and kept tidy over years, with playback as one thing you do with it.

The foundations are playlists first, tags you can trust, and everything about how music is shown or found being yours to define. aeri begins there, then aims further. It learns from [foobar2000](https://www.foobar2000.org/), whose field names and fallback table are its defaults; [fooyin](https://github.com/fooyin/fooyin), a playlist-centric player with one script language and a layout the user controls; [beets](https://beets.io/), for the query syntax; and [ruff](https://docs.astral.sh/ruff/) and [Helix](https://helix-editor.com/), second movers that keep what their predecessors got right, work on first run, and leave the cruft behind.

## How aeri is meant to work

Good defaults, and every one of them overridable: it works the moment you install it, and nothing it does is beyond your say.

- **Works on first run.** Point aeri at a directory and the library, the layout and the columns make sense without a settings screen.
- **Nothing is hard-coded that could be yours.** Columns, groupings, filters and searches are small scripts. The interface is a layout you can rearrange. A default is only a starting script or layout that you can edit or replace.
- **Nothing changes unless you say so.** aeri never rewrites your tags, renames your files or reorganises your folders on its own. Any change to your files is a request you make, previewed first.

Not all of this exists yet. [Status](#status) says what works now, and the [milestones](https://github.com/aeriplayer/aeri/milestones) what comes next.

aeri supports Apple Silicon Macs. x86_64 Linux with PipeWire builds and passes CI, but is experimental: it has not been checked by listening. No support for Windows is planned.

## What works today

```sh
aeri play song.flac
aeri play --order shuffle ~/Music/album-a ~/Music/mix.m3u song.flac
```

plays every FLAC and MP3 file it is given, one after another and gaplessly where the files share a sample rate, through the default output, and shows the artist and title (the file name when there are no tags), position, order and volume until the last one ends, you quit, or the output fails (unplugging the headphones, say), which stops playback rather than moving to another device; `aeri play` with no paths then carries on from where that was. A path can be a file, a directory (searched, subdirectories included, in path order), or an `.m3u` or `.m3u8` playlist. A file that cannot be played is reported on standard error and skipped.

aeri keeps what it has read, your playlists, the queue and where you were in a database, so these work between runs:

```sh
aeri scan ~/Music                       # read the tags of what is new or has changed
aeri play                               # carry on where the last session left off
aeri reconnect old.flac new.flac        # a file another program moved: keep its place
aeri import mix.m3u8                    # a playlist named after the file
aeri export "mix" out.m3u8 [--force]    # never replaces a file unless told to
aeri --database ~/aeri.db play          # use another database
aeri tag "bjork" --set GENRE=Pop        # show what would change in the tracks a query matches
aeri replaygain "bjork"                 # measure their loudness and show the ReplayGain values
```

The database is `~/Library/Application Support/aeri/library.db` on macOS and `~/.local/share/aeri/library.db` (or `$XDG_DATA_HOME/aeri/library.db`) on Linux. Before a new version of aeri changes its format, a copy is made in `library.db.backups/` beside it, and the last three are kept. A database named with `--database` has its copies in a directory of its own, `<database>.backups/`. Each copy is an ordinary SQLite file, named for the UTC time it was made.

```sh
aeri restore                            # the copies, newest first
aeri restore <name or path of a copy>   # put one back
```

A restore keeps the database it replaces among the copies, even a damaged one, and says under what name, so restoring that one undoes it. It refuses a copy that is damaged, made by a newer aeri or not aeri's, and will not run while aeri has the database open. A damaged one is kept as its files are, with its `-wal` and `-journal` beside it. A copy from an older aeri is migrated when aeri next opens it; `aeri scan` then brings the tracks up to date.

A track is its path, so a file that another program moves or renames becomes a new track, and the old one is marked missing. `aeri reconnect OLD NEW` says where the file at OLD is now: the track takes that path and is back in every playlist and the queue. No file is touched, only aeri's database.

`aeri tag <query>` edits the tags of the tracks the query matches, and `""` matches the whole library. `--set FIELD=VALUE` replaces a field's values, `--add FIELD=VALUE` appends one, and `--remove FIELD` drops the field; each can be repeated. It shows each change and checks that each file can be written, and **nothing is written without `--write`**. One file that cannot be written stops them all; `--skip-unwritable` leaves such files out, names them, and goes on with the rest:

```sh
aeri tag "bjork" --set GENRE=Pop --add GENRE=Electronic --remove COMMENT --write
```

`aeri replaygain <query>` measures the matching tracks and their albums: loudness by EBU R128, brought to -18 LUFS as ReplayGain 2.0 does, and the largest sample. A mono track is measured as heard from both speakers, and one too short or quiet to measure gets `0.00 dB`. It shows the `REPLAYGAIN_TRACK_GAIN`, `REPLAYGAIN_TRACK_PEAK`, `REPLAYGAIN_ALBUM_GAIN` and `REPLAYGAIN_ALBUM_PEAK` each file would get, and **nothing is written without `--write`**. A run without it keeps nothing, so a later one measures again.

An album is the tracks with the same `ALBUM` and `ALBUMARTIST`, ignoring case and accents; without an `ALBUMARTIST` they must also be in one folder, and a track without an `ALBUM` gets track values only. A matched track brings in its whole album, matched or not. Album loudness is measured over all its tracks together, and the album's peak is their largest. If one of them cannot be measured, the album gets track values only and keeps what album values it had; the command names it.

A track outside an album is skipped when it has a track gain, and an album when all its tracks have all four values. `--again` measures those too. `--track-only` measures only the matched tracks and leaves album values as they are. `--skip-unwritable` is as for `tag`. A file that cannot be measured is named on standard error, and the rest go on. It uses at most half the processor's cores.

```sh
aeri replaygain "bjork" --write
```

`aeri play <paths>` plays from a playlist called `play`, emptied each time. Quitting with `q` or Ctrl-C keeps your place; `aeri play` resumes the same track at the same position. A shuffled session resumes the same track and draws a fresh order around it.

In a terminal these keys work while it plays:

| Key | Does |
| --- | --- |
| Space | pause or resume |
| `n`, `p` | next, previous |
| Left, Right | seek back or forward 5 seconds |
| Down, Up | volume down or up 2 dB |
| `o` | cycle the order |
| `s` | stop after the current track, or cancel that |
| `q`, Ctrl-C | quit |

With input piped in, there are no keys and `aeri` plays through and exits.

| Flag | Values |
| --- | --- |
| `--order` | `default`, `repeat-track`, `repeat-playlist`, `shuffle` |
| `--volume` | decibels below full volume, such as `-6` |
| `--replaygain` | `off`, `track`, `album` (the default) |

- **On macOS** aeri switches the output device to the file's sample rate when the device offers it, so CoreAudio does not resample. It never takes the device for itself, so other apps keep playing.
- **On Linux** aeri asks PipeWire for the file's sample rate. PipeWire resamples when the system's audio graph runs at another rate, which is common.

## Status

Playback, the library, scripting and a first GUI are built. The database is copied before it is migrated, and `aeri restore` puts a copy back; there is no daily copy yet. The library can write FLAC and MP3 tags, replacing each file atomically. Track and album ReplayGain can be measured and written from the command line with `aeri replaygain`; a scan from the GUI is not built yet. Tags can be edited from the command line with `aeri tag`, and the GUI's tag editor saves through a preview of each field before and after, which you accept or cancel; when some files cannot be written, you can leave them out and write the rest. The GUI's status bar shows each scan, check and write that has run for a second with its progress, the rescans that follow a change under a scanned folder included. A scan, check or write that a caller started has a Stop button there; a stopped scan keeps what it read and reports that it was stopped, while an automatic rescan has none. Nothing in the GUI starts a scan yet. A `ReplayGain` menu beside the play controls shows whether off, track or album is chosen and changes it; the choice is kept after a restart. The tag preview shows how many files its own check or write has done, and a write can be stopped from it: the files already written stay written, and the report lists them and those not attempted.

## Building from source

You need [rustup](https://rustup.rs/). The toolchain pinned in `rust-toolchain.toml` installs itself on first build.

On Linux you also need PipeWire's headers and libclang, because aeri generates its PipeWire bindings at build time:

```sh
sudo apt install libpipewire-0.3-dev libclang-dev   # Debian, Ubuntu
sudo pacman -S libpipewire clang                     # Arch
```

Then:

```sh
git clone https://github.com/aeriplayer/aeri
cd aeri
cargo run -p aeri-cli -- play path/to/song.flac
```

## Licence

aeri is licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
