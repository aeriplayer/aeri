//! The commands that read or change the library and play nothing: `scan`, `import`, `export`.

use std::io::{self, Write as _};
use std::path::Path;

use aeri_player::{PlayerError, PlaylistId};
use anyhow::{Context as _, Result, anyhow, bail};

use crate::output;

pub(crate) async fn scan(player: &aeri_player::Player, directory: &Path) -> Result<()> {
    let report = player
        .scan(directory.to_owned())
        .await
        .with_context(|| format!("cannot scan {}", directory.display()))?;
    writeln!(io::stdout(), "{}", output::scan_report(&report))?;
    Ok(())
}

pub(crate) async fn import(player: &aeri_player::Player, file: &Path) -> Result<()> {
    let imported = player
        .import_m3u(file)
        .await
        .with_context(|| format!("cannot import {}", file.display()))?;
    let name = player
        .subscribe()
        .borrow()
        .playlists
        .iter()
        .find(|list| list.id() == imported.playlist)
        .map_or_default(|list| list.name().to_owned());
    writeln!(
        io::stdout(),
        "{}",
        output::imported(imported.entries.len(), &name)
    )?;
    Ok(())
}

pub(crate) fn export(
    player: &aeri_player::Player,
    name: &str,
    file: &Path,
    force: bool,
) -> Result<()> {
    let playlist = find(player, name)?;
    let exported = player
        .export_m3u(playlist, file, force)
        .map_err(|error| match error {
            PlayerError::Exists(path) => anyhow!(
                "{} already exists; use --force to replace it",
                path.display()
            ),
            other => {
                anyhow::Error::new(other).context(format!("cannot export to {}", file.display()))
            }
        })?;
    writeln!(
        io::stdout(),
        "{}",
        output::exported(exported.written, &file.display().to_string())
    )?;
    for skipped in &exported.skipped {
        writeln!(
            io::stderr(),
            "left out {skipped}: an M3U8 file cannot hold that name"
        )?;
    }
    Ok(())
}

/// The one playlist called `name`.
fn find(player: &aeri_player::Player, name: &str) -> Result<PlaylistId> {
    let state = player.subscribe().borrow().clone();
    let mut matches = state.playlists.iter().filter(|list| list.name() == name);
    let Some(first) = matches.next() else {
        let known: Vec<&str> = state.playlists.iter().map(|list| list.name()).collect();
        if known.is_empty() {
            bail!("there is no playlist named {name:?}; the library has none");
        }
        bail!("there is no playlist named {name:?}; there are {known:?}");
    };
    if matches.next().is_some() {
        bail!("more than one playlist is named {name:?}");
    }
    Ok(first.id())
}
