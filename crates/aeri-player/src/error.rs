//! What can go wrong in the sequence and in the player.

use crate::ids::{EntryId, PlaylistId};

/// Why an edit to the sequence was refused. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SequenceError {
    /// No playlist has this id, because it never existed.
    #[error("playlist {0} does not exist")]
    UnknownPlaylist(PlaylistId),
    /// The playlist has no entry with this id, because it was removed or never added.
    #[error("entry {0} is not in the playlist")]
    UnknownEntry(EntryId),
}

/// Why a [`Player`](crate::Player) command failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PlayerError {
    /// The player's thread could not be started.
    #[error("failed to start the player thread")]
    Spawn(#[source] std::io::Error),

    /// The player's thread has exited, so no command can reach it.
    #[error("the player has stopped")]
    Stopped,

    /// There is nothing to play: the active playlist is empty, or there is none.
    #[error("there is nothing to play")]
    NothingToPlay,

    /// A playlist or an entry named by the command does not exist.
    #[error("no such playlist or entry")]
    Sequence(#[from] SequenceError),

    /// The playlist is an autoplaylist: its entries are the result of its query, so they cannot
    /// be edited by hand.
    #[error("playlist {0} is an autoplaylist; change its query instead of its entries")]
    ReadOnly(PlaylistId),

    /// The playlist is not an autoplaylist, so it has no query to change.
    #[error("playlist {0} is not an autoplaylist")]
    NotAnAutoplaylist(PlaylistId),

    /// A playlist file could not be read or written.
    #[error("cannot read or write the playlist file")]
    Io(#[from] std::io::Error),

    /// The file to import is not named `.m3u` or `.m3u8`.
    #[error("{} is not an M3U or M3U8 file", .0.display())]
    NotAPlaylist(std::path::PathBuf),

    /// The playlist file could not be read off the calling thread.
    #[error(transparent)]
    ReadPaths(#[from] crate::paths::ReadPathsError),

    /// Files a change cannot be planned for.
    #[error(transparent)]
    Unplannable(#[from] crate::tag_edit::UnplannableError),

    /// The folder to move files to could not be made into a full path.
    #[error("cannot use the folder to move to")]
    Destination(#[source] std::io::Error),

    /// The playlist file exists and was not to be overwritten.
    #[error("{} already exists", .0.display())]
    Exists(std::path::PathBuf),

    /// Another aeri has the database open.
    #[error("another aeri has {} open; close it and try again", .database.display())]
    InUse {
        /// The database both players would have used.
        database: std::path::PathBuf,
    },

    /// The lock that keeps one player to a database could not be taken.
    #[error("cannot take the lock {}", .path.display())]
    Lock {
        /// The lock file, `<database>.lock`.
        path: std::path::PathBuf,
        /// What the operating system said.
        #[source]
        source: std::io::Error,
    },

    /// The cover of a track could not be looked for.
    #[error("cannot look for the cover")]
    Cover(#[from] aeri_library::CoverError),

    /// No track could be measured.
    #[error("cannot measure loudness")]
    Scan(#[from] aeri_analysis::ScanError),

    /// The library failed.
    #[error("the library failed")]
    Library(#[from] aeri_library::LibraryError),

    /// A copy of the database could not be restored.
    #[error(transparent)]
    Restore(#[from] aeri_library::RestoreError),

    /// The settings file could not be used.
    #[error("the settings file cannot be used")]
    Settings(#[from] crate::settings::SettingsError),

    /// A change to the settings was not written. The file is as it was.
    #[error("the setting was not changed")]
    SettingsNotSaved(#[from] crate::config_file::ConfigEditError<crate::settings::SettingsError>),

    /// The settings file has a problem, so nothing in it can be changed until it is fixed and
    /// [reloaded](crate::Player::reload_settings).
    #[error("fix the settings file, then reload it")]
    SettingsProblem(#[source] std::sync::Arc<crate::settings::SettingsError>),

    /// The track could not be opened or decoded, and nothing after it could be tried.
    #[error("cannot play {track}")]
    CannotPlay {
        /// The last track that was tried.
        track: aeri_core::Source,
        /// Why it could not be played.
        #[source]
        source: aeri_engine::EngineError,
    },

    /// The playback engine refused the command.
    #[error("playback failed")]
    Engine(#[from] aeri_engine::EngineError),
}

impl PlayerError {
    /// Whether the database itself could not be opened, so that putting back a copy of it with
    /// [`restore`](crate::restore()) may help.
    #[must_use]
    pub const fn restore_may_help(&self) -> bool {
        matches!(
            self,
            Self::Library(
                aeri_library::LibraryError::NewerSchema { .. }
                    | aeri_library::LibraryError::Database { .. }
                    | aeri_library::LibraryError::Backup { .. }
            )
        )
    }
}
