<!-- rumdl-disable MD033 MD041 -->
<p align="center">
  <img src="docs/assets/logo-v1.svg" width="160" alt="The aeri logo: a round maple tabletop with a blue resin river running through it">
</p>

<h1 align="center">aeri</h1>

<p align="center">A music library, looked after properly. Playlists first, tags you can trust, written in Rust.</p>
<!-- rumdl-enable MD033 MD041 -->

aeri is a desktop music player for people who curate their library, in the tradition of [foobar2000](https://www.foobar2000.org/). It plays FLAC and MP3 on Apple Silicon Macs and, experimentally, on x86_64 Linux with PipeWire.

- **Works on first run.** Point it at a folder and start playing.
- **Yours to change.** Columns, groupings, filters, and searches are [small scripts](docs/SCRIPTING.md). The window and the keys are [files you can edit](docs/LAYOUT.md).
- **Never touches your files unasked.** Every change to a tag or a file is one you request and preview first.

aeri is in early development and has no releases yet. See the [milestones](https://github.com/aeriplayer/aeri/milestones) for what comes next.

## Build

Install [rustup](https://rustup.rs/). On Arch, also install PipeWire's headers and libclang:

```sh
sudo pacman -S libpipewire clang
```

Then:

```sh
git clone https://github.com/aeriplayer/aeri
cd aeri
cargo install --locked --path crates/aeri-cli
cargo install --locked --path crates/aeri-gui
```

On macOS, building the window needs Xcode, and the application needs Xcode 26 or later:

```sh
cargo xtask bundle
cp -R target/bundle/aeri.app /Applications/
```

Finder then offers aeri under "Open with" for FLAC, MP3 and M3U files. It does not make itself the default for any of them.

On Linux, the same task makes the menu entry, its icon and the program it starts:

```sh
cargo xtask bundle
mkdir -p ~/.local
cp -R target/bundle/bin target/bundle/share ~/.local/
update-desktop-database ~/.local/share/applications
```

The application menu and "Open with" then offer aeri. The menu finds `aeri-gui` only if `~/.local/bin` is on your desktop session's `PATH`.

## Use

```sh
aeri-gui                # open the window; on a first run it offers to add your music folder
aeri-gui ~/Music/album  # open files, folders or M3U playlists, in the open window if there is one
aeri scan ~/Music       # or add a folder from the terminal
aeri folders            # list the library folders
aeri play song.flac     # play from the terminal
```

`aeri --help` lists every command.
