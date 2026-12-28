//! What a frontend reads from the player.

use std::sync::Arc;
use std::time::Duration;

use aeri_core::{PlaybackOrder, ReplayGainMode, Track, Volume};
use serde::{Deserialize, Serialize};

use crate::ids::{Item, PlaylistId, Position, Queued};
use crate::playlist::Playlist;

/// Where to move the playing track to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Seek {
    /// To this position from the start.
    To(Duration),
    /// Ahead by this much from where it is now.
    Forward(Duration),
    /// Back by this much from where it is now, to the start at the soonest.
    Back(Duration),
}

/// Where a restored session, or a failure of the output, left off: what was playing, and how
/// far into its track. `play` starts it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePoint {
    /// The entry or track that was playing.
    pub item: Item,
    /// How far into its track.
    pub at: Duration,
}

/// Where `current` is in its playlist: its place from 1, and the playlist's length. `None`
/// when there is none, or its entry has been removed.
#[must_use]
pub fn place(playlists: &[Arc<Playlist>], current: Option<Position>) -> Option<(usize, usize)> {
    let current = current?;
    let playlist = playlists
        .iter()
        .find(|list| list.id() == current.playlist)?;
    let index = playlist
        .entries()
        .iter()
        .position(|entry| entry.id == current.entry)?;
    Some((index + 1, playlist.len()))
}

/// Everything a frontend renders except playback position, which is on
/// [`Player::playback`](crate::Player::playback).
///
/// Snapshots are shared, not copied: an edit builds a new [`Playlist`] and publishes a new state.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlayerState {
    /// Every playlist, in tab order: the order they were created, until one is moved.
    pub playlists: Arc<[Arc<Playlist>]>,
    /// The playlist the playback order is read from.
    pub active: Option<PlaylistId>,
    /// The entry or track being heard. An entry may have been removed from its playlist since.
    pub current: Option<Item>,
    /// Where `play` will start, when the player was restored part-way through a track, or the
    /// output failed during one or could not be opened for one.
    pub resume: Option<ResumePoint>,
    /// What is queued, the first to play first.
    pub queue: Arc<[Queued]>,
    /// How the active playlist is played through.
    pub order: PlaybackOrder,
    /// Whether playback stops when the current entry ends.
    pub stop_after_current: bool,
    /// The output volume.
    pub volume: Volume,
    /// Which `ReplayGain` value is applied.
    pub replay_gain: ReplayGainMode,
}

impl PlayerState {
    /// The track of `item`: its own, or that of the entry, unless the entry has been removed.
    #[must_use]
    pub fn track<'a>(&'a self, item: &'a Item) -> Option<&'a Arc<Track>> {
        match item {
            Item::Entry(position) => self
                .playlists
                .iter()
                .find(|playlist| playlist.id() == position.playlist)?
                .get(position.entry)
                .map(|entry| &entry.track),
            Item::Track(track) => Some(track),
        }
    }
}
