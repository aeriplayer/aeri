//! What the player thread is sent.

use std::sync::Arc;
use std::time::Duration;

use aeri_core::{Job, JobId, PlaybackOrder, ReplayGainMode, Track, Volume};
use aeri_engine::{Device, Devices, EngineEvent};
use aeri_library::LibraryEvent;
use aeri_script::{Query, SortKey};
use tokio::sync::{oneshot, watch};

use crate::error::PlayerError;
use crate::ids::{EntryId, PlaylistId, QueueId};
use crate::player::Modes;
use crate::searcher::Found;
use crate::state::Seek;

/// Where a command's answer goes.
pub(crate) type Reply<T> = oneshot::Sender<Result<T, PlayerError>>;

/// One inbox for commands and engine events, so the thread waits on one receiver.
#[derive(Debug)]
pub(crate) enum Message {
    Command(Command),
    Engine(EngineEvent),
    Library(LibraryEvent),
    /// A job of this crate's own started.
    JobRunning(Job),
    /// Such a job finished with one more file.
    JobAdvanced(JobId),
    /// Such a job ended, however it did.
    JobEnded(JobId),
    /// What the search thread found for an autoplaylist.
    Searched(Found),
    /// The fade and the crossfade of the settings file, as last saved or reloaded, for the
    /// engine to take up.
    Fades {
        fade: Duration,
        crossfade: Duration,
    },
    /// The output device of the settings file, as last saved or reloaded, for the engine to
    /// take up.
    OutputDevice(Option<Device>),
    /// Sent when the last handle is dropped. The engine holds a sender to the inbox too, so
    /// closing the handles' side alone would not close it.
    Shutdown,
}

impl From<EngineEvent> for Message {
    fn from(event: EngineEvent) -> Self {
        Self::Engine(event)
    }
}

impl From<LibraryEvent> for Message {
    fn from(event: LibraryEvent) -> Self {
        Self::Library(event)
    }
}

/// Sets `modes`, makes `tracks` all there is in the playlist called `play`, and starts the first.
/// Does nothing when an open with a later `turn` has been done.
#[derive(Debug)]
pub(crate) struct Open {
    pub(crate) turn: u64,
    pub(crate) modes: Modes,
    pub(crate) tracks: Vec<Arc<Track>>,
}

#[derive(Debug)]
pub(crate) enum Command {
    /// Changes to the playlists and their entries.
    Playlist(PlaylistCommand),
    SetActive {
        playlist: PlaylistId,
        reply: Reply<()>,
    },
    /// Starts watching the output devices, if nothing has yet.
    OutputDevices(Reply<watch::Receiver<Devices>>),
    /// Numbers an open: each is given a higher number than all before it.
    TakeTurn(oneshot::Sender<u64>),
    Open(Open, Reply<()>),
    Play(Reply<()>),
    PlayEntry {
        playlist: PlaylistId,
        entry: EntryId,
        reply: Reply<()>,
    },
    Pause(Reply<()>),
    TogglePause(Reply<()>),
    Stop(Reply<()>),
    /// Answered once every message sent before it has been handled.
    Settle(Reply<()>),
    Next(Reply<()>),
    Previous(Reply<()>),
    Seek {
        seek: Seek,
        reply: Reply<()>,
    },
    Enqueue {
        playlist: PlaylistId,
        entries: Vec<EntryId>,
        before: Option<QueueId>,
        reply: Reply<()>,
    },
    EnqueueTracks {
        tracks: Vec<Arc<Track>>,
        before: Option<QueueId>,
        reply: Reply<()>,
    },
    PlayQueued {
        place: QueueId,
        reply: Reply<()>,
    },
    RemoveQueued {
        places: Vec<QueueId>,
        reply: Reply<()>,
    },
    MoveQueued {
        places: Vec<QueueId>,
        before: Option<QueueId>,
        reply: Reply<()>,
    },
    SetOrder {
        order: PlaybackOrder,
        reply: Reply<()>,
    },
    SetStopAfterCurrent {
        stop: bool,
        reply: Reply<()>,
    },
    SetVolume {
        volume: Volume,
        reply: Reply<()>,
    },
    StepVolume {
        delta_db: f32,
        reply: Reply<()>,
    },
    SetReplayGain {
        mode: ReplayGainMode,
        reply: Reply<()>,
    },
}

#[derive(Debug)]
pub(crate) enum PlaylistCommand {
    CreateAutoplaylist {
        name: String,
        query: Query,
        reply: Reply<PlaylistId>,
    },
    SetQuery {
        playlist: PlaylistId,
        query: Query,
        reply: Reply<()>,
    },
    CreatePlaylist {
        name: String,
        reply: Reply<PlaylistId>,
    },
    RenamePlaylist {
        playlist: PlaylistId,
        name: String,
        reply: Reply<()>,
    },
    DeletePlaylist {
        playlist: PlaylistId,
        reply: Reply<()>,
    },
    MovePlaylistBefore {
        playlist: PlaylistId,
        before: Option<PlaylistId>,
        reply: Reply<()>,
    },
    Insert {
        to: PlaylistId,
        before: Option<EntryId>,
        tracks: Vec<Arc<Track>>,
        reply: Reply<Vec<EntryId>>,
    },
    Remove {
        from: PlaylistId,
        entries: Vec<EntryId>,
        reply: Reply<()>,
    },
    MoveBefore {
        playlist: PlaylistId,
        entry: EntryId,
        before: Option<EntryId>,
        reply: Reply<()>,
    },
    MoveEntriesBefore {
        playlist: PlaylistId,
        entries: Vec<EntryId>,
        before: Option<EntryId>,
        reply: Reply<()>,
    },
    Sort {
        playlist: PlaylistId,
        keys: Vec<SortKey>,
        reply: Reply<()>,
    },
}

impl From<PlaylistCommand> for Command {
    fn from(command: PlaylistCommand) -> Self {
        Self::Playlist(command)
    }
}
