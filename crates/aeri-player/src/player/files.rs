//! Playlists as M3U and M3U8 files, written only when the user asks.

use std::future::Future;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{PlaybackOrder, ReplayGainMode, Source, Track, Volume};

use tokio::sync::oneshot;

use super::Player;
use crate::error::{PlayerError, SequenceError};
use crate::ids::{EntryId, PlaylistId};
use crate::m3u::{SkippedLine, write_m3u};
use crate::message::{Command, Message, Open};
use crate::paths::{Opening, files_to_open, is_playlist, on_reader_thread, read_playlist};

/// When an open was asked for, from [`Player::open_turn`].
#[derive(Debug)]
#[must_use]
pub struct OpenTurn(oneshot::Receiver<u64>);

/// What an open sets beside what it plays. `None` leaves it as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Modes {
    /// The playback order.
    pub order: Option<PlaybackOrder>,
    /// The volume.
    pub volume: Option<Volume>,
    /// The `ReplayGain` mode.
    pub replay_gain: Option<ReplayGainMode>,
}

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
    ///
    /// Take `turn` with [`open_turn`](Self::open_turn) as soon as the open is asked for: should
    /// an open with a later turn be done while these paths are read, this one changes nothing.
    pub async fn play_paths(&self, turn: OpenTurn, paths: Vec<PathBuf>) -> Opening<()> {
        let Opening { left_out, outcome } = files_to_open(paths).await;
        let outcome = match outcome {
            Ok(files) => self
                .play_files(turn, files, Modes::default())
                .await
                .map_err(Into::into),
            Err(error) => Err(error),
        };
        Opening { left_out, outcome }
    }

    /// As [`play_paths`](Self::play_paths), for files already read, as
    /// [`files_to_open`] gives them, setting `modes` before they play. An open that is overtaken
    /// sets none of them.
    ///
    /// # Errors
    ///
    /// [`PlayerError::NothingToPlay`] when `files` is empty, [`PlayerError::Library`] if the
    /// library fails, [`PlayerError::ReadOnly`] when `play` is an autoplaylist, and as
    /// [`play_entry`](Self::play_entry) when the first file cannot be started.
    pub async fn play_files(
        &self,
        turn: OpenTurn,
        files: Vec<PathBuf>,
        modes: Modes,
    ) -> Result<(), PlayerError> {
        let tracks = self.library.tracks(files).await?;
        self.open_read(turn, tracks, modes).await
    }

    /// As [`play_files`](Self::play_files), unless `give_up` resolves before the library has
    /// added the files: then nothing is played or changed, and this is `None`. The library may
    /// keep the part of them it has stored.
    pub(crate) async fn play_files_unless(
        &self,
        turn: OpenTurn,
        files: Vec<PathBuf>,
        modes: Modes,
        give_up: impl Future<Output = ()>,
    ) -> Result<Option<()>, PlayerError> {
        match self.library.tracks_unless(files, give_up).await? {
            Some(tracks) => self.open_read(turn, tracks, modes).await.map(Some),
            None => Ok(None),
        }
    }

    async fn open_read(
        &self,
        turn: OpenTurn,
        tracks: Vec<Arc<Track>>,
        modes: Modes,
    ) -> Result<(), PlayerError> {
        let turn = turn.0.await.map_err(|_| PlayerError::Stopped)?;
        // One command, so that no other can come between emptying the playlist and starting it.
        let open = Open {
            turn,
            modes,
            tracks,
        };
        let opened = self.request(|reply| Command::Open(open, reply)).await;
        // The entries are there whether or not the first of them could be started.
        self.library.settled().await?;
        opened
    }

    /// Sets `modes` without opening anything.
    ///
    /// # Errors
    ///
    /// As [`set_order`](Self::set_order), [`set_volume`](Self::set_volume) and
    /// [`set_replay_gain`](Self::set_replay_gain).
    pub async fn set_modes(&self, modes: Modes) -> Result<(), PlayerError> {
        let Modes {
            order,
            volume,
            replay_gain,
        } = modes;
        if let Some(order) = order {
            self.set_order(order).await?;
        }
        if let Some(volume) = volume {
            self.set_volume(volume).await?;
        }
        if let Some(mode) = replay_gain {
            self.set_replay_gain(mode).await?;
        }
        Ok(())
    }

    /// The place of an open among all asked of this player, taken as this is called. Opens are
    /// done in the order of their turns: see [`play_paths`](Self::play_paths).
    pub fn open_turn(&self) -> OpenTurn {
        let (reply, turn) = oneshot::channel();
        let asked = Message::Command(Command::TakeTurn(reply));
        // With the player thread gone the reply is dropped here, and using the turn says so.
        if self.inner.inbox.send(asked).is_err() {
            tracing::debug!("the player thread had already exited");
        }
        OpenTurn(turn)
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
