//! The commands that read or change the library and play nothing: `scan`, `folders`, `tag`, `convert`,
//! `replaygain`, `health`, `reconnect`, `import`, `export`, and reading the paths `play` is given.

use std::collections::HashSet;
use std::io::{self, IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;

use aeri_player::{
    ApplyReport, Change, ChangeSet, FileAction, FileChange, Job, JobKind, PlayerError, PlaylistId,
    ReplayGainOptions, ReplayGainPlan, TagEdits, TagSelection,
};
use anyhow::{Context as _, Result, anyhow, bail};
use tokio::sync::watch;

use crate::args::Files;
use crate::args::FoldersCommand;
use crate::log;
use crate::output::{self, Doing};
use crate::script;
use crate::signals::StopRequests;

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

/// Scans `directory`, or with none every library folder.
pub(crate) async fn scan(player: &aeri_player::Player, directory: Option<&Path>) -> Result<()> {
    let Some(directory) = directory else {
        return rescan(player).await;
    };
    let report = player
        .scan(directory.to_owned())
        .await
        .with_context(|| format!("cannot scan {}", directory.display()))?;
    writeln!(io::stdout(), "{}", output::scan_report(&report))?;
    Ok(())
}

/// Scans each library folder in turn, and reports on each. One that fails is said on standard
/// error and does not stop the others.
async fn rescan(player: &aeri_player::Player) -> Result<()> {
    let snapshot = player.library().borrow().clone();
    let folders = snapshot.folders();
    if folders.is_empty() {
        writeln!(io::stderr(), "{}", output::no_folders())?;
        return Ok(());
    }
    let mut failed = 0;
    for folder in folders {
        match player.scan(folder.clone()).await {
            Ok(report) => {
                writeln!(io::stdout(), "{}", output::folder_report(folder, &report))?;
            }
            Err(error) => {
                failed += 1;
                writeln!(io::stderr(), "{}", output::folder_failed(folder, &error))?;
            }
        }
    }
    if failed > 0 {
        bail!(output::not_scanned(failed, folders.len()));
    }
    Ok(())
}

/// Prints each library folder, or makes the `change` asked for.
pub(crate) async fn folders(
    player: &aeri_player::Player,
    change: Option<FoldersCommand>,
) -> Result<()> {
    if let Some(FoldersCommand::Remove { directory }) = change {
        return remove_folder(player, &directory).await;
    }
    let snapshot = player.library().borrow().clone();
    let mut stdout = io::stdout().lock();
    let to_terminal = stdout.is_terminal();
    for folder in snapshot.folders() {
        let absent = snapshot.is_absent(folder);
        output::folder(&mut stdout, folder, to_terminal, absent)?;
        // What is piped may be opened, so it holds paths alone.
        if absent && !to_terminal {
            writeln!(io::stderr(), "{}", output::folder_absent(folder))?;
        }
    }
    Ok(())
}

async fn remove_folder(player: &aeri_player::Player, directory: &Path) -> Result<()> {
    player
        .remove_folder(directory.to_owned())
        .await
        .with_context(|| format!("cannot remove {}", directory.display()))?;
    writeln!(io::stdout(), "{}", output::removed_folder(directory))?;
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
    if !write {
        for one in &found {
            let Some(track) = one.track.source.file() else {
                continue;
            };
            let candidates: Vec<&Path> = one
                .candidates
                .iter()
                .filter_map(|file| file.source.file())
                .collect();
            write!(
                io::stdout(),
                "{}",
                output::may_have_moved(track, &candidates)
            )?;
        }
        writeln!(
            io::stdout(),
            "{}",
            output::may_have_moved_in_all(found.len())
        )?;
        return Ok(());
    }

    let mut certain = Vec::new();
    for one in &found {
        let Some(track) = one.track.source.file() else {
            continue;
        };
        match &one.unasked {
            Some(file) => {
                if let Some(file) = file.source.file() {
                    certain.push((track.to_owned(), file.to_owned()));
                }
            }
            None if one.candidates.len() == 1 => {
                writeln!(io::stderr(), "{}", output::file_wanted_twice(track))?;
            }
            None => writeln!(io::stderr(), "{}", output::several_candidates(track))?,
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
    let to_terminal = stdout.is_terminal();
    for track in aeri_script::search(&query, snapshot.tracks()) {
        writeln!(stdout, "{}", output::rendered(&format, &track, to_terminal))?;
    }
    Ok(())
}

/// Prints what is wrong in the library, in its tags and then on disk, and exits with 1 when
/// anything is.
pub(crate) async fn health(player: &aeri_player::Player) -> Result<ExitCode> {
    let snapshot = player.library().borrow().clone();
    let mut findings = aeri_player::tag_findings(&snapshot);
    let files = player
        .check_files()
        .await
        .context("cannot check the files")?;
    findings.extend(files.findings);
    let mut stdout = io::stdout().lock();
    for finding in &findings {
        write!(stdout, "{}", output::finding(finding))?;
    }
    writeln!(stdout, "{}", output::findings_in_all(findings.len()))?;
    Ok(if findings.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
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
    review(player, changes, Doing::Writing, write, skip_unwritable).await
}

/// Shows which files of the tracks `query` matches would go to the Trash, checks each, and with
/// `write` moves them there, as [`review`] does.
pub(crate) async fn trash(player: &aeri_player::Player, query: &str, write: bool) -> Result<()> {
    let query = script::query(query, &player.fallbacks())?;
    // The paths and their stamps must come from this one snapshot.
    let snapshot = player.library().borrow().clone();
    let paths = aeri_script::search(&query, snapshot.tracks())
        .iter()
        .filter_map(|track| track.source.file().map(Path::to_owned))
        .collect();
    let changes = player.plan_trash(snapshot, paths).await?;
    review(player, changes, Doing::Trashing, write, false).await
}

/// Shows where the converted copies of the tracks the query matches would go, with the profile
/// `profile` or the default one, and goes on as [`relocate`] does.
pub(crate) async fn convert(
    player: &aeri_player::Player,
    files: Files,
    to: PathBuf,
    profile: Option<&str>,
) -> Result<()> {
    let settings = player.settings().borrow().running.convert.clone();
    let Some(converter) = settings.converter(profile) else {
        let name = profile.unwrap_or_else(|| settings.default_profile());
        let known: Vec<&str> = settings.profiles().collect();
        bail!("there is no profile named {name:?}; there are {known:?}");
    };
    relocate(player, files, FileAction::Convert { to, converter }).await
}

/// Shows where `action` would put the files of the tracks the query matches, checks each
/// move or copy, and with `--write` makes them, as [`review`] does. One track with no
/// destination stops them all.
pub(crate) async fn relocate(
    player: &aeri_player::Player,
    files: Files,
    action: FileAction,
) -> Result<()> {
    let Files {
        query,
        format,
        write,
    } = files;
    let fallbacks = player.fallbacks();
    let query = script::query(&query, &fallbacks)?;
    let format = match format {
        Some(format) => script::format(&format, &fallbacks)?,
        None => player.files_format(),
    };
    // The paths, their tags and their stamps must all come from this one snapshot.
    let snapshot = player.library().borrow().clone();
    let paths = aeri_script::search(&query, snapshot.tracks())
        .iter()
        .filter_map(|track| track.source.file().map(Path::to_owned))
        .collect();
    let plan = player.plan_files(snapshot, paths, action, format).await?;
    if !plan.unplaced.is_empty() {
        write!(io::stdout(), "{}", plan.changes)?;
        for unplaced in &plan.unplaced {
            writeln!(io::stderr(), "{}", output::unplaced(unplaced))?;
        }
        bail!(output::nothing_moved_without(&plan.unplaced));
    }
    review(player, plan.changes, Doing::Writing, write, false).await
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
    let measuring = player.measure_replay_gain(plan);
    let report = if io::stderr().is_terminal() {
        // So that a log line takes the progress line's place.
        log::set_screen(log::Screen::ProgressLine);
        let report = showing_progress(player.jobs(), measuring, &mut io::stderr()).await;
        log::set_screen(log::Screen::Quiet);
        report?
    } else {
        measuring.await
    }?;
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
    review(
        player,
        report.changes(),
        Doing::Writing,
        write,
        skip_unwritable,
    )
    .await
}

/// Waits for `scan`, showing on one line of `out` how far the loudness scan in `jobs` is, and
/// erases the line when it has its answer.
async fn showing_progress<T>(
    mut jobs: watch::Receiver<Arc<[Job]>>,
    scan: impl Future<Output = T>,
    out: &mut impl Write,
) -> io::Result<T> {
    let mut scan = pin!(scan);
    let mut shown = false;
    let answer = loop {
        tokio::select! {
            biased;
            Ok(()) = jobs.changed() => {
                let progress = jobs
                    .borrow_and_update()
                    .iter()
                    .find(|job| job.kind == JobKind::ReplayGain)
                    .and_then(|job| Some((job.done, job.total?)));
                if let Some((done, total)) = progress {
                    output::measuring(out, done, total)?;
                    shown = true;
                }
            }
            answer = &mut scan => break answer,
        }
    };
    if shown {
        output::erase_line(out)?;
    }
    Ok(answer)
}

/// Shows `changes`, checks each file, and with `write` writes them. One file that fails its check
/// stops all of them, unless `skip_unwritable` leaves it out.
async fn review(
    player: &aeri_player::Player,
    changes: ChangeSet,
    doing: Doing,
    write: bool,
    skip_unwritable: bool,
) -> Result<()> {
    write!(io::stdout(), "{changes}")?;
    if changes.is_empty() {
        writeln!(io::stdout(), "{}", doing.would(changes.tally()))?;
        return Ok(());
    }

    let changes = Arc::new(changes);
    let report = player.check(Arc::clone(&changes)).await?;
    for file in &report.files {
        write!(
            io::stdout(),
            "{}",
            output::checked(doing, &file.path, file.other_links, &file.result)
        )?;
    }
    let writable = report.writable_part(&changes);
    let unwritable = changes.files().len() - writable.files().len();
    if unwritable > 0 && (!skip_unwritable || writable.is_empty()) {
        let refused = report.files.iter().filter(|file| file.result.is_err());
        let refused = changes.tally_of(refused.map(|file| &*file.path));
        bail!(doing.refused(refused, changes.tally()));
    }
    for file in report.files.iter().filter(|file| file.result.is_err()) {
        writeln!(io::stderr(), "{}", output::left_out(&file.path))?;
    }
    if !write {
        writeln!(io::stdout(), "{}", doing.would(writable.tally()))?;
        return Ok(());
    }

    let writable = Arc::new(writable);
    let report = if writable.is_conversion() {
        apply_until_asked_to_stop(player, &writable).await?
    } else {
        player.apply(Arc::clone(&writable)).await?
    };
    let tally = writable.tally_of(report.applied.iter().map(|file| &*file.path));
    // The files a conversion takes as they are, which its report tells from the converted.
    let unchanged: HashSet<&Path> = writable
        .files()
        .iter()
        .filter(|file| matches!(file.change(), Change::CopyUnchanged { .. }))
        .map(FileChange::path)
        .collect();
    let is_copy = |path: &Path| unchanged.contains(path);
    let written = report.applied.iter().filter(|file| is_copy(&file.path));
    let mut said = writeln!(io::stdout(), "{}", doing.did(tally, written.count()));
    for applied in &report.applied {
        if let Some(change) = applied.stream_change {
            let line = output::stream_change(&applied.path, change);
            said = said.and_then(|()| writeln!(io::stdout(), "{line}"));
        }
    }
    for failed in &report.unconverted {
        writeln!(
            io::stderr(),
            "{}",
            output::unconverted(&failed.path, &failed.error, is_copy(&failed.path))
        )?;
    }
    // A closed stdout must not hide what was not converted, what the library did not record,
    // or where a write stopped.
    let unrecorded = report.trash_not_stored.as_ref().map(output::unrecorded);
    if let Some(failed) = report.failed {
        if let Some(line) = &unrecorded {
            writeln!(io::stderr(), "{line}")?;
        }
        bail!(output::Escaped(output::stopped(
            doing,
            &failed.path,
            &failed.error,
            &report.not_attempted
        )));
    }
    if let Some(line) = unrecorded {
        bail!(output::Escaped(line));
    }
    if !report.not_attempted.is_empty() {
        bail!(output::Escaped(output::interrupted(&report.not_attempted)));
    }
    if !report.unconverted.is_empty() {
        let uncopied = report.unconverted.iter().filter(|file| is_copy(&file.path));
        let uncopied = uncopied.count();
        bail!(output::not_converted(
            report.unconverted.len() - uncopied,
            uncopied
        ));
    }
    Ok(said?)
}

/// [`Player::apply`](aeri_player::Player::apply) for a conversion, which Ctrl-C, a closed
/// terminal or `kill` stop rather than kill: the programs it runs are in process groups of their
/// own, and would otherwise go on, each leaving its temporary file. A SIGINT or SIGHUP that was
/// ignored when aeri started stays ignored.
async fn apply_until_asked_to_stop(
    player: &aeri_player::Player,
    changes: &Arc<ChangeSet>,
) -> Result<ApplyReport> {
    // Before the write starts, so that none is missed.
    let mut stop_requests = StopRequests::listen()?;
    let mut apply = pin!(player.apply(Arc::clone(changes)));
    tokio::select! {
        report = &mut apply => return Ok(report?),
        () = stop_requests.next() => {}
    }
    let ours =
        |job: &Job| matches!(&job.kind, JobKind::Write { changes: of } if Arc::ptr_eq(of, changes));
    let mut jobs = player.jobs();
    let stop = async {
        // The write may not be listed yet.
        if let Ok(listed) = jobs.wait_for(|jobs| jobs.iter().any(ours)).await {
            let stopper = listed.iter().find(|job| ours(job));
            if let Some(stopper) = stopper.and_then(|job| job.stopper.as_ref()) {
                stopper.stop();
            }
        }
    };
    tokio::select! {
        report = &mut apply => Ok(report?),
        () = stop => Ok(apply.await?),
    }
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
    for line in &imported.left_out {
        let why = format!("{}: {line}", file.display());
        writeln!(io::stderr(), "{}", output::skipped(&why))?;
    }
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
    for source in &exported.skipped {
        let why = format!("{source}: an M3U8 file cannot hold that name");
        writeln!(io::stderr(), "{}", output::skipped(&why))?;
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

#[cfg(test)]
mod tests {
    use aeri_player::{Job, JobKind};
    use tokio::sync::watch;
    use tokio::task::yield_now;

    use super::*;

    fn listed(done: u64) -> Arc<[Job]> {
        let mut job = Job::new(JobKind::ReplayGain);
        (job.done, job.total) = (done, Some(2));
        Arc::from([job])
    }

    #[tokio::test]
    async fn progress_is_rewritten_on_one_line_and_erased_at_the_end() {
        let (publish, jobs) = watch::channel(Arc::from([]));
        let scan = async {
            for done in 0..=1 {
                publish.send_replace(listed(done));
                yield_now().await;
            }
            "report"
        };
        let mut out = Vec::new();

        let answer = showing_progress(jobs, scan, &mut out).await;

        assert_eq!(answer.expect("a Vec takes it"), "report");
        assert_eq!(
            String::from_utf8(out).expect("text"),
            "\rmeasuring 0 of 2\x1b[K\rmeasuring 1 of 2\x1b[K\r\x1b[K"
        );
    }

    #[tokio::test]
    async fn a_scan_that_is_never_listed_writes_nothing() {
        let (_publish, jobs) = watch::channel(Arc::from([]));
        let mut out = Vec::new();

        let answer = showing_progress(jobs, async { 7 }, &mut out).await;

        assert_eq!(answer.expect("nothing to fail"), 7);
        assert_eq!(out, b"");
    }
}
