//! The commands that read or change the library and play nothing: `scan`, `tag`, `replaygain`,
//! `reconnect`, `import`, `export`.

use std::collections::HashMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_player::{
    ChangeSet, PlayerError, PlaylistId, ReplayGainOptions, ReplayGainPlan, TagEdits, TagSelection,
};
use anyhow::{Context as _, Result, anyhow, bail};

use crate::output;
use crate::script;

/// Puts `copy` back in place of the database, or with none lists the copies.
pub(crate) fn restore(database: &Path, copy: Option<PathBuf>) -> Result<()> {
    let mut stdout = io::stdout().lock();
    let Some(copy) = copy else {
        let copies = aeri_player::copies(database)?;
        if copies.is_empty() {
            writeln!(stdout, "{}", output::no_copies(database))?;
        }
        for copy in copies {
            writeln!(stdout, "{}", output::copy(&copy))?;
        }
        return Ok(());
    };
    let database = aeri_player::prepare_database(database.to_owned())?;
    let restored = aeri_player::restore(&database, &copy)?;
    writeln!(stdout, "{}", output::restored(&restored))?;
    Ok(())
}

pub(crate) async fn scan(player: &aeri_player::Player, directory: &Path) -> Result<()> {
    let report = player
        .scan(directory.to_owned())
        .await
        .with_context(|| format!("cannot scan {}", directory.display()))?;
    writeln!(io::stdout(), "{}", output::scan_report(&report))?;
    Ok(())
}

pub(crate) async fn reconnect(player: &aeri_player::Player, old: &Path, new: &Path) -> Result<()> {
    player
        .reconnect(old.to_owned(), new.to_owned())
        .await
        .with_context(|| format!("cannot reconnect {} to {}", old.display(), new.display()))?;
    writeln!(io::stdout(), "{}", output::reconnected(old, new))?;
    Ok(())
}

/// Lists the doubtful matches, or with `write` reconnects each track that has one candidate no
/// other such track has, and names those it leaves alone.
pub(crate) async fn doubtful(player: &aeri_player::Player, write: bool) -> Result<()> {
    let found = player
        .doubtful_matches()
        .await
        .context("cannot look for moved files")?;
    if found.is_empty() {
        writeln!(io::stdout(), "{}", output::nothing_moved())?;
        return Ok(());
    }
    let matches: Vec<(&Path, Vec<&Path>)> = found
        .iter()
        .filter_map(|found| {
            let candidates = found
                .candidates
                .iter()
                .filter_map(|file| file.source.file());
            Some((found.track.source.file()?, candidates.collect()))
        })
        .collect();
    if !write {
        for (track, candidates) in &matches {
            write!(
                io::stdout(),
                "{}",
                output::may_have_moved(track, candidates)
            )?;
        }
        writeln!(
            io::stdout(),
            "{}",
            output::may_have_moved_in_all(matches.len())
        )?;
        return Ok(());
    }

    // A file that is the one candidate of two tracks is as doubtful as two candidates of one.
    let mut wanted: HashMap<&Path, usize> = HashMap::new();
    for (_, candidates) in &matches {
        if let [only] = candidates.as_slice() {
            *wanted.entry(only).or_default() += 1;
        }
    }
    let mut certain = Vec::new();
    for (track, candidates) in &matches {
        match candidates.as_slice() {
            [only] if wanted.get(only) == Some(&1) => {
                certain.push(((*track).to_owned(), (*only).to_owned()));
            }
            [_] => writeln!(io::stderr(), "{}", output::file_wanted_twice(track))?,
            _ => writeln!(io::stderr(), "{}", output::several_candidates(track))?,
        }
    }
    let moved = player
        .accept_matches(certain.clone())
        .await
        .context("cannot reconnect the moved files")?;
    for (old, new) in &certain {
        if moved.iter().any(|(from, _)| from == old) {
            writeln!(io::stdout(), "{}", output::reconnected(old, new))?;
        } else {
            writeln!(io::stderr(), "{}", output::no_longer_a_match(old))?;
        }
    }
    Ok(())
}

/// Prints each track the query matches, rendered by `format`, in the query's order.
pub(crate) fn search(
    player: &aeri_player::Player,
    query: &str,
    format: Option<&str>,
) -> Result<()> {
    let fallbacks = player.fallbacks();
    let query = script::query(query, &fallbacks)?;
    let format = script::format(format.unwrap_or(script::DEFAULT_FORMAT), &fallbacks)?;
    let snapshot = player.library().borrow().clone();
    let mut stdout = io::stdout().lock();
    for track in aeri_script::search(&query, snapshot.tracks()) {
        writeln!(stdout, "{}", format.render(&track))?;
    }
    Ok(())
}

/// Shows what `edits` would change in the tracks `query` matches, checks each file that would
/// change, and with `write` writes them, as [`review`] does.
pub(crate) async fn tag(
    player: &aeri_player::Player,
    query: &str,
    edits: &TagEdits,
    write: bool,
    skip_unwritable: bool,
) -> Result<()> {
    let query = script::query(query, &player.fallbacks())?;
    // The paths, their tags and their stamps must all come from this one snapshot.
    let snapshot = player.library().borrow().clone();
    let matched = aeri_script::search(&query, snapshot.tracks());
    let paths = matched
        .iter()
        .filter_map(|track| track.source.file().map(Path::to_owned));
    let changes = TagSelection::new(&snapshot, paths)?.plan(edits);
    review(player, changes, write, skip_unwritable).await
}

/// Measures what [`ReplayGainPlan`] takes from the tracks `query` matches, names the files that
/// could not be measured and the albums left without values, and goes on with the values as
/// [`review`] does.
pub(crate) async fn replaygain(
    player: &aeri_player::Player,
    query: &str,
    options: ReplayGainOptions,
    write: bool,
    skip_unwritable: bool,
) -> Result<()> {
    let query = script::query(query, &player.fallbacks())?;
    // The paths, their tags and their stamps must all come from this one snapshot.
    let snapshot = player.library().borrow().clone();
    let matched = aeri_script::search(&query, snapshot.tracks());
    let paths = matched
        .iter()
        .filter_map(|track| track.source.file().map(Path::to_owned));
    let plan = ReplayGainPlan::new(&snapshot, paths, options)?;
    let report = player.measure_replay_gain(plan).await?;
    for unmeasured in report.failed() {
        writeln!(
            io::stderr(),
            "{}",
            output::unmeasured(&unmeasured.path, &unmeasured.error)
        )?;
    }
    for album in report.albums_without_values() {
        writeln!(io::stderr(), "{}", output::without_album_values(album))?;
    }
    review(player, report.changes(), write, skip_unwritable).await
}

/// Shows `changes`, checks each file, and with `write` writes them. One file that fails its check
/// stops all of them, unless `skip_unwritable` leaves it out.
async fn review(
    player: &aeri_player::Player,
    changes: ChangeSet,
    write: bool,
    skip_unwritable: bool,
) -> Result<()> {
    write!(io::stdout(), "{changes}")?;
    if changes.is_empty() {
        writeln!(io::stdout(), "{}", output::would_change(0))?;
        return Ok(());
    }

    let changes = Arc::new(changes);
    let report = player.check(Arc::clone(&changes)).await?;
    for file in &report.files {
        write!(
            io::stdout(),
            "{}",
            output::checked(&file.path, file.other_links, &file.result)
        )?;
    }
    let writable = report.writable_part(&changes);
    let unwritable = changes.files().len() - writable.files().len();
    if unwritable > 0 && (!skip_unwritable || writable.is_empty()) {
        bail!(output::refused(unwritable, changes.files().len()));
    }
    for file in report.files.iter().filter(|file| file.result.is_err()) {
        writeln!(io::stderr(), "{}", output::left_out(&file.path))?;
    }
    if !write {
        writeln!(
            io::stdout(),
            "{}",
            output::would_change(writable.files().len())
        )?;
        return Ok(());
    }

    let report = player.apply(Arc::new(writable)).await?;
    let said = writeln!(io::stdout(), "{}", output::wrote(report.applied.len()));
    // A closed stdout must not hide where a write stopped.
    if let Some(failed) = report.failed {
        bail!(output::stopped(
            &failed.path,
            &failed.error,
            &report.not_attempted
        ));
    }
    Ok(said?)
}

/// Makes the autoplaylist and the playlist `play` plays.
pub(crate) async fn autoplaylist(
    player: &aeri_player::Player,
    name: &str,
    query: &str,
) -> Result<()> {
    let query = script::query(query, &player.fallbacks())?;
    if player
        .subscribe()
        .borrow()
        .playlists
        .iter()
        .any(|list| list.name() == name)
    {
        bail!("a playlist named {name:?} already exists");
    }
    let playlist = player
        .create_autoplaylist(name.to_owned(), query)
        .await
        .with_context(|| format!("cannot make the autoplaylist {name:?}"))?;
    player.set_active(playlist).await?;
    let count = player
        .subscribe()
        .borrow()
        .playlists
        .iter()
        .find(|list| list.id() == playlist)
        .map_or(0, |list| list.len());
    writeln!(io::stdout(), "{}", output::autoplaylist(count, name))?;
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
