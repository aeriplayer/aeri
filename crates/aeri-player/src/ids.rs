//! Ids that name playlists, entries and places in the queue, handed out by counters and never
//! reused.

use std::fmt;
use std::num::NonZeroU64;
use std::sync::Arc;

use aeri_core::Track;

/// Names a playlist. An index names a position, and positions move under every edit; an id
/// names the playlist itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlaylistId(NonZeroU64);

/// Names one entry of a playlist, so the same track can appear twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(NonZeroU64);

/// Names one place in the queue, so the same entry or track can be queued twice. It is not
/// stored: the queue gets new ones when the player is restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QueueId(NonZeroU64);

impl PlaylistId {
    /// The playlist a stored number names; zero names none.
    pub(crate) fn from_stored(id: u64) -> Option<Self> {
        NonZeroU64::new(id).map(Self)
    }

    /// The id as a number, for display.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

impl EntryId {
    /// The entry a stored number names; zero names none.
    pub(crate) fn from_stored(id: u64) -> Option<Self> {
        NonZeroU64::new(id).map(Self)
    }

    /// The id as a number, for display.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

impl QueueId {
    /// The id as a number, for display.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

impl fmt::Display for PlaylistId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for EntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for QueueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An entry, named by the playlist it is in and its own id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    /// The playlist the entry is in.
    pub playlist: PlaylistId,
    /// The entry.
    pub entry: EntryId,
}

/// What is queued or played: an entry of a playlist, or a track on its own, which is in none.
///
/// Two tracks on their own are the same item when they are the same file, whatever their tags
/// say: the file is what is queued, and its tags may be read again while it waits.
#[derive(Debug, Clone)]
pub enum Item {
    /// An entry of a playlist.
    Entry(Position),
    /// A track on its own.
    Track(Arc<Track>),
}

impl Item {
    /// The entry, unless this is a track on its own.
    #[must_use]
    pub const fn entry(&self) -> Option<Position> {
        match self {
            Self::Entry(position) => Some(*position),
            Self::Track(_) => None,
        }
    }

    /// Gives a track on its own the one `newer` answers with for it. Says whether it did.
    pub(crate) fn retrack(&mut self, newer: impl Fn(&Track) -> Option<Arc<Track>>) -> bool {
        let Self::Track(track) = self else {
            return false;
        };
        let Some(newer) =
            newer(track).filter(|newer| !Arc::ptr_eq(newer, track) && **newer != **track)
        else {
            return false;
        };
        *track = newer;
        true
    }
}

impl From<Position> for Item {
    fn from(position: Position) -> Self {
        Self::Entry(position)
    }
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Entry(one), Self::Entry(other)) => one == other,
            (Self::Track(one), Self::Track(other)) => one.source == other.source,
            _ => false,
        }
    }
}

impl Eq for Item {}

/// One place in the queue, and what is queued there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    /// The place.
    pub id: QueueId,
    /// What is queued in it.
    pub item: Item,
}

/// What plays next, and the place in the queue it comes from, if any. An entry from no place
/// is the order's own choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upcoming {
    /// The entry or track.
    pub item: Item,
    /// Its place in the queue.
    pub queued: Option<QueueId>,
}

impl From<Position> for Upcoming {
    fn from(position: Position) -> Self {
        Self {
            item: Item::Entry(position),
            queued: None,
        }
    }
}

impl From<Queued> for Upcoming {
    fn from(queued: Queued) -> Self {
        Self {
            item: queued.item,
            queued: Some(queued.id),
        }
    }
}

/// The counters. Starting at one keeps every id non-zero.
#[derive(Debug, Clone)]
pub(crate) struct Ids {
    playlist: NonZeroU64,
    entry: NonZeroU64,
    queued: NonZeroU64,
}

impl Ids {
    pub(crate) const fn new() -> Self {
        Self {
            playlist: NonZeroU64::MIN,
            entry: NonZeroU64::MIN,
            queued: NonZeroU64::MIN,
        }
    }

    /// Counters that hand out ids above every id given.
    pub(crate) fn above(playlists: Option<PlaylistId>, entries: Option<EntryId>) -> Self {
        let next = |highest: Option<NonZeroU64>| {
            highest.map_or(NonZeroU64::MIN, |highest| {
                highest.checked_add(1).unwrap_or(highest)
            })
        };
        Self {
            playlist: next(playlists.map(|id| id.0)),
            entry: next(entries.map(|id| id.0)),
            queued: NonZeroU64::MIN,
        }
    }

    pub(crate) fn next_playlist(&mut self) -> PlaylistId {
        PlaylistId(bump(&mut self.playlist))
    }

    pub(crate) fn next_entry(&mut self) -> EntryId {
        EntryId(bump(&mut self.entry))
    }

    pub(crate) fn next_queued(&mut self) -> QueueId {
        QueueId(bump(&mut self.queued))
    }
}

fn bump(counter: &mut NonZeroU64) -> NonZeroU64 {
    let id = *counter;
    *counter = id
        .checked_add(1)
        .expect("a u64 counter that advances once per edit cannot run out");
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_count_up_from_one_and_are_not_shared_between_kinds() {
        let mut ids = Ids::new();

        assert_eq!(ids.next_playlist().get(), 1);
        assert_eq!(ids.next_playlist().get(), 2);
        assert_eq!(ids.next_entry().get(), 1);
        assert_eq!(ids.next_entry().get(), 2);
        assert_eq!(ids.next_playlist().get(), 3);
    }

    #[test]
    fn counters_made_above_ids_hand_out_the_next_ones() {
        let mut ids = Ids::above(PlaylistId::from_stored(7), EntryId::from_stored(40));

        assert_eq!(ids.next_playlist().get(), 8);
        assert_eq!(ids.next_entry().get(), 41);
        assert_eq!(Ids::above(None, None).next_entry().get(), 1);
    }

    #[test]
    fn zero_names_no_stored_id() {
        assert_eq!(PlaylistId::from_stored(0), None);
        assert_eq!(EntryId::from_stored(0), None);
        assert_eq!(EntryId::from_stored(5).map(EntryId::get), Some(5));
    }

    #[test]
    fn ids_display_as_their_number() {
        let mut ids = Ids::new();
        let _ = ids.next_entry();

        assert_eq!(ids.next_entry().to_string(), "2");
        assert_eq!(ids.next_playlist().to_string(), "1");
    }

    #[test]
    fn an_optional_id_is_no_larger_than_the_id() {
        assert_eq!(size_of::<Option<EntryId>>(), size_of::<EntryId>());
    }
}
