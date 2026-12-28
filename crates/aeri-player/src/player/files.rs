//! Playlists as M3U and M3U8 files, written only when the user asks.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use aeri_core::Source;

use super::Player;
use crate::error::{PlayerError, SequenceError};
use crate::ids::{EntryId, PlaylistId};
use crate::m3u::{SkippedLine, write_m3u};
use crate::message::Command;
use crate::paths::{Opening, files_to_open, is_playlist, on_reader_thread, read_playlist};

/// A playlist made from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Imported {
    /// The new playlist, named after the file.
    pub playlist: PlaylistId,
    /// Its entries, in the file's order.
    pub entries: Vec<EntryId>,
    /// The lines of the file that were left out.
    pub left_out: Vec<SkippedLine>,
}

/// A playlist written to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Exported {
    /// How many entries were written.
    pub written: usize,
    /// The entries that could not be written (see [`M3uExport`](crate::M3uExport)).
    pub skipped: Vec<Source>,
}

impl Player {
    /// Opens what `paths` name, as [`read_paths`](crate::read_paths) reads them: replaces what is
    /// in the playlist called `play` with their files, making it when there is none, and plays
    /// it from the start. Every one of `paths` must give a file, or nothing is changed.
    pub async fn play_paths(&self, paths: Vec<PathBuf>) -> Opening<()> {
        let Opening { left_out, outcome } = files_to_open(paths).await;
        let outcome = match outcome {
            Ok(files) => self.play_files(files).await.map_err(Into::into),
            Err(error) => Err(error),
        };
        Opening { left_out, outcome }
    }

    /// As [`play_paths`](Self::play_paths), for files already read, as
    /// [`files_to_open`](crate::files_to_open) gives them.
    ///
    /// # Errors
    ///
    /// [`PlayerError::NothingToPlay`] when `files` is empty, [`PlayerError::Library`] if the
    /// library fails, [`PlayerError::ReadOnly`] when `play` is an autoplaylist, and as
    /// [`play_entry`](Self::play_entry) when the first file cannot be started.
    pub async fn play_files(&self, files: Vec<PathBuf>) -> Result<(), PlayerError> {
        let tracks = self.library.tracks(files).await?;
        // One command, so that no other can come between emptying the playlist and starting it.
        self.request(|reply| Command::Open { tracks, reply }).await
    }

    /// Makes a playlist named after `file` (without its extension) from the paths it lists,
    /// read as [`read_paths`](crate::read_paths) reads them. A relative path is taken from the
    /// file's own directory; the library reads the tags.
    ///
    /// # Errors
    ///
    /// [`PlayerError::NotAPlaylist`] when `file` is not named `.m3u` or `.m3u8`,
    /// [`PlayerError::Io`] when it cannot be read, [`PlayerError::ReadPaths`] when the thread
    /// that reads it fails, [`PlayerError::Library`] when the library fails.
    pub async fn import_m3u(&self, file: &Path) -> Result<Imported, PlayerError> {
        let (Some(file_name), true) = (file.file_name(), is_playlist(file)) else {
            return Err(PlayerError::NotAPlaylist(file.to_owned()));
        };
        // Resolved, so that the paths it lists can be written relative again by an export.
        let resolved = fs_err::canonicalize(directory_of(file))?.join(file_name);
        let list = on_reader_thread(move || read_playlist(&resolved)).await??;
        let paths: Vec<PathBuf> = list
            .sources
            .into_iter()
            .filter_map(|source| match source {
                Source::File(path) => Some(path),
                _ => None,
            })
            .collect();
        let name = file.file_stem().map_or_else(
            || "playlist".to_owned(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        let playlist = self.create_playlist(name).await?;
        let entries = self.append(playlist, paths).await?;
        Ok(Imported {
            playlist,
            entries,
            left_out: list.skipped,
        })
    }

    /// Writes `playlist` to `to` as M3U8, all at once or not at all. A file already there is
    /// replaced only when `overwrite` is set.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] when the playlist does not exist, [`PlayerError::Exists`] when
    /// `to` exists and `overwrite` is not set, [`PlayerError::Io`] when the directory cannot be
    /// resolved or the file written.
    pub fn export_m3u(
        &self,
        playlist: PlaylistId,
        to: &Path,
        overwrite: bool,
    ) -> Result<Exported, PlayerError> {
        let list = self
            .state
            .borrow()
            .playlists
            .iter()
            .find(|list| list.id() == playlist)
            .cloned()
            .ok_or(SequenceError::UnknownPlaylist(playlist))?;
        let name = to.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the destination has no file name",
            )
        })?;
        let directory = fs_err::canonicalize(directory_of(to))?;
        let destination = directory.join(name);

        let export = write_m3u(&list, &destination);
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(export.text.as_bytes())?;
        let persisted = if overwrite {
            file.persist(&destination)
        } else {
            file.persist_noclobber(&destination)
        };
        persisted.map_err(|failed| {
            if failed.error.kind() == io::ErrorKind::AlreadyExists {
                PlayerError::Exists(destination.clone())
            } else {
                PlayerError::Io(failed.error)
            }
        })?;
        Ok(Exported {
            written: list.len() - export.skipped.len(),
            skipped: export.skipped,
        })
    }
}

/// The directory a file is in; the current one for a bare name.
fn directory_of(file: &Path) -> &Path {
    file.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}
