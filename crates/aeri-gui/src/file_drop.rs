//! Files, folders and playlists dropped from the file manager.

use std::path::{Path, PathBuf};

use aeri_player::{EntryId, LeftOut, PathKind, PathRead, Player, PlaylistId, read_paths};
use gpui_kit::{ExternalPaths, InteractiveElement};

use crate::commands::{Command, Commands, NEW_PLAYLIST};
use crate::startup::chain;

/// Where dropped files go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Onto {
    /// Into `playlist`, before the entry `before`, or at the end.
    Playlist {
        playlist: PlaylistId,
        before: Option<EntryId>,
    },
    /// Into new playlists: one for each folder and playlist file, and one for the other files.
    NewPlaylists,
}

/// Makes `element` take the files dropped on it, which go `onto`. What shows that it will is the
/// caller's to style: an element that does not take files must show nothing.
pub(crate) fn target<E: InteractiveElement>(element: E, onto: Onto, commands: &Commands) -> E {
    let commands = commands.clone();
    element.on_drop(move |dropped: &ExternalPaths, _, cx| {
        let paths = dropped.paths().to_vec();
        commands.send(Command::AddFiles { paths, onto }, cx);
    })
}

/// Adds what `paths` hold to `onto`, and says what was left out or went wrong, one line each.
/// The reader names the file in what it leaves out.
pub(crate) async fn add(player: &Player, paths: Vec<PathBuf>, onto: Onto) -> Vec<String> {
    let reads = match read_paths(paths.clone()).await {
        Ok(reads) => reads,
        Err(error) => return vec![chain(&error)],
    };
    let mut problems = Vec::new();
    match onto {
        Onto::Playlist { playlist, before } => {
            let files: Vec<PathBuf> = reads
                .into_iter()
                .filter_map(|read| kept(read, &mut problems))
                .flat_map(|read| read.files)
                .collect();
            if !files.is_empty()
                && let Err(error) = player.insert_before(playlist, before, files).await
            {
                problems.push(chain(&error));
            }
        }
        Onto::NewPlaylists => {
            for (name, files) in new_playlists(&paths, reads, &mut problems) {
                let made = async {
                    let playlist = player.create_playlist(name).await?;
                    player.append(playlist, files).await
                };
                if let Err(error) = made.await {
                    problems.push(chain(&error));
                }
            }
        }
    }
    problems
}

/// What was read of one path, adding what was left out of it to `problems`.
fn kept(read: Result<PathRead, LeftOut>, problems: &mut Vec<String>) -> Option<PathRead> {
    match read {
        Ok(read) => {
            problems.extend(read.left_out.iter().map(|left_out| chain(left_out)));
            Some(read)
        }
        Err(left_out) => {
            problems.push(chain(&left_out));
            None
        }
    }
}

/// The playlists to make of `reads`, each a name and its files, in the order dropped: one for
/// each folder and playlist file, and one for the other files where the first of them was.
fn new_playlists(
    paths: &[PathBuf],
    reads: Vec<Result<PathRead, LeftOut>>,
    problems: &mut Vec<String>,
) -> Vec<(String, Vec<PathBuf>)> {
    let mut playlists: Vec<(String, Vec<PathBuf>)> = Vec::new();
    let mut loose = None;
    for (path, read) in paths.iter().zip(reads) {
        let Some(read) = kept(read, problems) else {
            continue;
        };
        let name = match read.kind {
            PathKind::Folder => path.file_name(),
            PathKind::Playlist => path.file_stem(),
            PathKind::File => {
                let at = *loose.get_or_insert_with(|| {
                    playlists.push((NEW_PLAYLIST.to_owned(), Vec::new()));
                    playlists.len() - 1
                });
                playlists[at].1.extend(read.files);
                continue;
            }
        };
        // Only a path such as `/` has no name.
        let name = name.map_or(path.as_path(), Path::new);
        playlists.push((name.to_string_lossy().into_owned(), read.files));
    }
    playlists
}

#[cfg(test)]
mod tests;
