//! What a widget asks the player to do (the Phase 7 brief's D5).
//!
//! A widget sends a [`Command`] and does not wait: the player's answer arrives as a new state on
//! the models. A command that fails leaves its error in [`Models::error`](crate::models::Models),
//! until the next command succeeds.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::{Track, Volume};
use aeri_player::{Cover, EntryId, PlaybackOrder, Player, PlayerError, PlaylistId, Seek};
use aeri_script::{Query, SortKey};
use gpui_kit::{App, Entity, SharedString, Task};

/// One request to the player.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Command {
    /// Play this entry now.
    PlayEntry {
        playlist: PlaylistId,
        entry: EntryId,
    },
    /// Take these entries out of a playlist.
    Remove {
        playlist: PlaylistId,
        entries: Vec<EntryId>,
    },
    /// Move these entries together to just before `before`, or to the end.
    MoveEntriesBefore {
        playlist: PlaylistId,
        entries: Vec<EntryId>,
        before: Option<EntryId>,
    },
    /// Reorder a playlist by these keys.
    Sort {
        playlist: PlaylistId,
        keys: Vec<SortKey>,
    },
    /// Start playing where the player left off.
    Play,
    /// Pause when playing, resume when paused.
    TogglePause,
    /// Stop and unload.
    Stop,
    /// Skip to the next entry.
    Next,
    /// Skip to the previous entry.
    Previous,
    /// Move within the track that is playing.
    Seek(Seek),
    /// Change how the active playlist is played through.
    SetOrder(PlaybackOrder),
    /// Stop, or not, when the current entry ends.
    SetStopAfterCurrent(bool),
    /// Set the output volume.
    SetVolume(Volume),
    /// Make a playlist of these tracks, and play from the one at `play`, if any.
    SendToNewPlaylist {
        name: String,
        tracks: Arc<[Arc<Track>]>,
        play: Option<usize>,
    },
    /// Make an empty playlist.
    CreatePlaylist { name: String },
    /// Give a playlist another name.
    RenamePlaylist { playlist: PlaylistId, name: String },
    /// Delete a playlist, which nothing undoes.
    DeletePlaylist { playlist: PlaylistId },
    /// Move a playlist's tab to just before `before`, or to the end.
    MovePlaylistBefore {
        playlist: PlaylistId,
        before: Option<PlaylistId>,
    },
    /// Replace the query that fills an autoplaylist.
    SetQuery { playlist: PlaylistId, query: Query },
}

/// The last command's error, or `None` when it succeeded.
pub(crate) type LastError = Option<SharedString>;

type Sender = Rc<dyn Fn(Command, &mut App)>;
type Fetch = Rc<dyn Fn(Arc<Track>, &mut App) -> Task<Option<Cover>>>;

/// Where widgets send commands, and the one handle on the player that the window keeps.
///
/// The handle is held here and nowhere else, so that [`release`](Self::release) is the last drop
/// of the [`Player`], which stores where playback was and waits for the library to write it
/// (ADR 0041).
#[derive(Clone)]
pub(crate) struct Commands {
    send: Sender,
    fetch: Fetch,
    player: Rc<RefCell<Option<Player>>>,
}

impl Commands {
    /// Commands that `player` carries out on GPUI's executor, recording each outcome in `error`.
    pub(crate) fn to(player: Player, error: Entity<LastError>) -> Self {
        let held = Rc::new(RefCell::new(Some(player)));
        let source = Rc::clone(&held);
        let fetching = Rc::clone(&held);
        Self {
            send: Rc::new(move |command, cx| {
                let Some(player) = source.borrow().clone() else {
                    return;
                };
                let error = error.clone();
                cx.spawn(async move |cx| {
                    let outcome = carry_out(&player, command).await;
                    let message = outcome.err().map(|error| format!("{error}").into());
                    error.update(cx, |error, cx| {
                        *error = message;
                        cx.notify();
                    });
                })
                .detach();
            }),
            fetch: Rc::new(move |track, cx| {
                let Some(player) = fetching.borrow().clone() else {
                    return Task::ready(None);
                };
                // A cover that cannot be read is no cover: nothing is drawn, and the track plays.
                cx.spawn(async move |_| player.cover(&track).await.ok().flatten())
            }),
            player: held,
        }
    }

    /// Commands that `record` receives, for a test.
    #[cfg(test)]
    pub(crate) fn recorded_by(record: impl Fn(Command) + 'static) -> Self {
        Self {
            send: Rc::new(move |command, _| record(command)),
            fetch: Rc::new(|_, _| Task::ready(None)),
            player: Rc::new(RefCell::new(None)),
        }
    }

    /// The same commands, with `cover` as the cover of every track, for a test.
    #[cfg(test)]
    pub(crate) fn covering(mut self, cover: Cover) -> Self {
        self.fetch = Rc::new(move |_, _| Task::ready(Some(cover.clone())));
        self
    }

    /// The cover of `track`, read on a thread of its own (ADR 0051), or `None` when it has none.
    pub(crate) fn cover(&self, track: Arc<Track>, cx: &mut App) -> Task<Option<Cover>> {
        (self.fetch)(track, cx)
    }

    /// Sends `command`, which does nothing after [`release`](Self::release).
    pub(crate) fn send(&self, command: Command, cx: &mut App) {
        (self.send)(command, cx);
    }

    /// Lets go of the player, so that it stops once the commands in flight have finished.
    pub(crate) fn release(&self) {
        drop(self.player.borrow_mut().take());
    }
}

async fn carry_out(player: &Player, command: Command) -> Result<(), PlayerError> {
    match command {
        Command::PlayEntry { playlist, entry } => player.play_entry(playlist, entry).await,
        Command::Remove { playlist, entries } => player.remove(playlist, entries).await,
        Command::MoveEntriesBefore {
            playlist,
            entries,
            before,
        } => player.move_entries_before(playlist, entries, before).await,
        Command::Sort { playlist, keys } => player.sort(playlist, keys).await,
        Command::Play => player.play().await,
        Command::TogglePause => player.toggle_pause().await,
        Command::Stop => player.stop().await,
        Command::Next => player.next().await,
        Command::Previous => player.previous().await,
        Command::Seek(seek) => player.seek(seek).await,
        Command::SetOrder(order) => player.set_order(order).await,
        Command::SetStopAfterCurrent(stop) => player.set_stop_after_current(stop).await,
        Command::SetVolume(volume) => player.set_volume(volume).await,
        Command::SendToNewPlaylist { name, tracks, play } => {
            let playlist = player.create_playlist(name).await?;
            let paths = tracks
                .iter()
                .filter_map(|track| track.source.file().map(std::path::Path::to_path_buf))
                .collect();
            let entries = player.append(playlist, paths).await?;
            match play.and_then(|at| entries.get(at)) {
                Some(entry) => player.play_entry(playlist, *entry).await,
                None => Ok(()),
            }
        }
        Command::CreatePlaylist { name } => player.create_playlist(name).await.map(drop),
        Command::RenamePlaylist { playlist, name } => player.rename_playlist(playlist, name).await,
        Command::DeletePlaylist { playlist } => player.delete_playlist(playlist).await,
        Command::MovePlaylistBefore { playlist, before } => {
            player.move_playlist_before(playlist, before).await
        }
        Command::SetQuery { playlist, query } => player.set_query(playlist, query).await,
    }
}

#[cfg(test)]
mod tests;
