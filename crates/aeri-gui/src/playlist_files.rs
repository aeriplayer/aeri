//! Importing and exporting M3U files through the system's dialogs, and saying what was left out.

use std::path::{Path, PathBuf};

use aeri_core::Source;
use aeri_player::{PlaylistId, is_playlist};
use gpui_kit::{App, Entity, PathPromptOptions};

use crate::commands::{Commands, LastError};
use crate::startup::chain;

/// Asks for M3U files and makes a playlist from each.
pub(crate) fn import(commands: Commands, error: Entity<LastError>, cx: &App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Import".into()),
    });
    cx.spawn(async move |cx| {
        let files = match picked.await {
            Ok(Ok(Some(files))) => files,
            Ok(Err(failed)) => {
                cx.update(|cx| report(&error, &[no_dialog(&failed)], cx));
                return;
            }
            // Canceled, or closed with the app.
            Ok(Ok(None)) | Err(_) => return,
        };
        let mut problems = Vec::new();
        for file in files {
            let answer = cx.update(|cx| commands.import_playlist(file.clone(), cx));
            // No answer is the player released: aeri is quitting.
            let Some(answer) = answer.await else {
                return;
            };
            match answer {
                Ok(imported) => problems.extend(
                    imported
                        .left_out
                        .iter()
                        .map(|line| about(&file, &line.to_string())),
                ),
                Err(failed) => problems.push(about(&file, &chain(&failed))),
            }
        }
        cx.update(|cx| report(&error, &problems, cx));
    })
    .detach();
}

/// Asks where to write `playlist`, called `name`, and writes it there as M3U8.
///
/// The dialog asks before it replaces a file, but only a name that it saw: when the chosen one
/// is not an M3U file's, aeri adds `.m3u8`, and a file already there stays.
pub(crate) fn export(
    commands: Commands,
    error: Entity<LastError>,
    playlist: PlaylistId,
    name: &str,
    cx: &App,
) {
    // The dialog needs somewhere to start.
    let directory = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let picked = cx.prompt_for_new_path(&directory, Some(&suggested_name(name)));
    cx.spawn(async move |cx| {
        let chosen = match picked.await {
            Ok(Ok(Some(chosen))) => chosen,
            Ok(Err(failed)) => {
                cx.update(|cx| report(&error, &[no_dialog(&failed)], cx));
                return;
            }
            Ok(Ok(None)) | Err(_) => return,
        };
        let confirmed = is_playlist(&chosen);
        let to = if confirmed {
            chosen
        } else {
            let mut named = chosen.into_os_string();
            named.push(".m3u8");
            PathBuf::from(named)
        };
        let answer = cx.update(|cx| commands.export_playlist(playlist, to.clone(), confirmed, cx));
        let Some(answer) = answer.await else {
            return;
        };
        let problems = match answer {
            Ok(exported) => exported
                .skipped
                .iter()
                .map(|source| about(&to, &not_written(source)))
                .collect(),
            Err(failed) => vec![about(&to, &chain(&failed))],
        };
        cx.update(|cx| report(&error, &problems, cx));
    })
    .detach();
}

/// The file name the save dialog starts with: the playlist's, which may hold anything.
fn suggested_name(playlist: &str) -> String {
    format!("{}.m3u8", playlist.replace('/', "-"))
}

fn not_written(source: &Source) -> String {
    match source {
        Source::File(path) => format!(
            "left out “{}”, which an M3U file cannot name",
            path.display()
        ),
        _ => "left out an entry that is not a file".to_owned(),
    }
}

pub(crate) fn no_dialog(failed: &dyn std::fmt::Display) -> String {
    format!("cannot open the file dialog: {failed:#}")
}

/// `what`, said of the file at `path`, by its name.
fn about(path: &Path, what: &str) -> String {
    let name = path.file_name().map_or(path, Path::new);
    format!("{}: {what}", name.display())
}

/// Shows `problems` where the last command's error is shown, or clears it when there are none.
fn report(error: &Entity<LastError>, problems: &[String], cx: &mut App) {
    let message = (!problems.is_empty()).then(|| problems.join("; ").into());
    error.update(cx, |error, cx| {
        *error = message;
        cx.notify();
    });
}

#[cfg(test)]
mod tests;
