//! What plays next, decided in one place from plain data.
//!
//! [`Sequence`] owns the playlists, the active one, the cursor, the order, shuffle, the queue and
//! stop-after-current. Its queries ([`Sequence::peek_next`], [`Sequence::peek_skip_next`],
//! [`Sequence::peek_previous`]) are pure and idempotent, and its mutators are the only way that
//! state changes: the player thread calls them and decides nothing itself.
//!
//! - Ids come from counters and are never reused; a command naming a gone id is an error.
//! - A queued item is taken by its place, not by what it is: the same item may be queued twice.
//! - The cursor is the last entry taken from the order. Taking a queued item leaves it alone, so
//!   the order resumes where it was. Removing the cursor's entry moves it back one place.
//! - A natural advance and a skip differ: stop-after-current and repeat-track apply to the first.
//! - Shuffle keeps the pass playing and the next, so what follows the end of a pass is known
//!   without drawing, and the one before, to go back into it when the next was entered only by
//!   an entry nobody heard.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::Path;
use std::sync::Arc;

use aeri_core::{PlaybackOrder, Source, Track};
use aeri_script::SortKey;
use fastrand::Rng;

use crate::error::SequenceError;
use crate::ids::{EntryId, Ids, Item, PlaylistId, Position, QueueId, Queued, Upcoming};
use crate::playlist::{Entry, Fill, Playlist};
use crate::shuffle::Shuffle;

#[cfg(test)]
mod tests;

/// The playlists, the queue, and everything that decides what plays after what.
///
/// The `peek_*` queries do not change anything and answer the same until an edit or a
/// [`take`](Self::take). The actor above calls them and decides nothing itself.
#[derive(Debug, Clone)]
pub struct Sequence {
    ids: Ids,
    playlists: Vec<Arc<Playlist>>,
    active: Option<PlaylistId>,
    /// The last entry taken from the order, in the active playlist. Taking a queued item
    /// leaves it alone, so the order resumes where it was.
    cursor: Option<EntryId>,
    /// The last item taken from anywhere.
    current: Option<Item>,
    queue: VecDeque<Queued>,
    order: PlaybackOrder,
    stop_after_current: bool,
    /// Entries removed from the active playlist since [`take_removed`](Self::take_removed), each
    /// with the one the order had before it.
    removed: Vec<(EntryId, Option<EntryId>)>,
    /// Present exactly when the order is shuffle and there is an active playlist.
    shuffle: Option<Shuffle>,
    rng: Rng,
}

/// The order `current` is in once `moving` have moved, together and in the order they had, to
/// just before `before`, or to the end when it is `None`. When `before` is itself among them
/// they gather where the first that stays at or after it is, and when it is not in `current`
/// they go to the front.
fn order_after_move<T: Copy + Eq + Hash>(
    current: &[T],
    moving: &HashSet<T>,
    before: Option<T>,
) -> Vec<T> {
    let block: Vec<T> = current
        .iter()
        .copied()
        .filter(|id| moving.contains(id))
        .collect();
    let mut staying: Vec<T> = current
        .iter()
        .copied()
        .filter(|id| !moving.contains(id))
        .collect();
    let at = before.map_or(staying.len(), |before| {
        let Some(at) = current.iter().position(|id| *id == before) else {
            return 0;
        };
        current[at..]
            .iter()
            .find(|id| !moving.contains(id))
            .and_then(|anchor| staying.iter().position(|id| id == anchor))
            .unwrap_or(staying.len())
    });
    staying.splice(at..at, block);
    staying
}

fn find(playlists: &[Arc<Playlist>], id: PlaylistId) -> Option<&Arc<Playlist>> {
    playlists.iter().find(|playlist| playlist.id() == id)
}

/// That `list` has every one of `entries`, however many they are.
fn require_all(list: &Playlist, entries: &[EntryId]) -> Result<(), SequenceError> {
    let held: HashSet<EntryId> = list.entries().iter().map(|entry| entry.id).collect();
    match entries.iter().find(|&entry| !held.contains(entry)) {
        Some(&unknown) => Err(SequenceError::UnknownEntry(unknown)),
        None => Ok(()),
    }
}

/// Each of `gone` that is in `order`, with the last entry before it that stays.
fn staying_before(
    order: impl Iterator<Item = EntryId>,
    gone: &HashSet<EntryId>,
) -> impl Iterator<Item = (EntryId, Option<EntryId>)> {
    let mut stays = None;
    order.filter_map(move |entry| {
        if gone.contains(&entry) {
            Some((entry, stays))
        } else {
            stays = Some(entry);
            None
        }
    })
}

/// One place in a refreshed autoplaylist: an entry that stays, or a track that needs one.
enum Wanted {
    Kept(Entry),
    New(Arc<Track>),
}

/// What a refresh changed in an autoplaylist, in the terms of the edits that store it.
#[derive(Debug, Default)]
pub(crate) struct Refresh {
    /// The entries taken out.
    pub(crate) removed: Vec<EntryId>,
    /// The entries added, at the end, and the tracks they are for.
    pub(crate) added: Vec<EntryId>,
    pub(crate) tracks: Vec<Arc<Track>>,
    /// The order of every entry, when it is not the old entries followed by the added ones.
    pub(crate) order: Option<Vec<EntryId>>,
}

/// An entry an autoplaylist no longer needs, and the one that stays for the same file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dropped {
    pub(crate) playlist: PlaylistId,
    pub(crate) entry: EntryId,
    pub(crate) kept: EntryId,
}

/// What a stored session holds, in the player's own types.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    pub(crate) playlists: Vec<Playlist>,
    pub(crate) queue: Vec<Item>,
    pub(crate) active: Option<PlaylistId>,
    pub(crate) order: PlaybackOrder,
    pub(crate) current: Option<Item>,
    /// The entry of the active playlist the order had reached.
    pub(crate) cursor: Option<EntryId>,
}

impl Sequence {
    /// A sequence holding `parts`. What does not hold together is dropped: a queued or current
    /// entry that is in no playlist, a cursor that is not in the active one, an active playlist
    /// that does not exist (the first playlist stands in). Ids are handed out above every id
    /// given. Shuffle draws a fresh pass.
    pub(crate) fn from_parts(seed: u64, parts: Parts) -> Self {
        let Parts {
            playlists,
            queue,
            active,
            order,
            current,
            cursor,
        } = parts;
        let mut ids = Ids::above(
            playlists.iter().map(Playlist::id).max(),
            playlists
                .iter()
                .flat_map(|list| list.entries().iter().map(|entry| entry.id))
                .max(),
        );
        let playlists: Vec<Arc<Playlist>> = playlists.into_iter().map(Arc::new).collect();
        // Made once: a stored queue may name every entry, and a playlist finds one by walking.
        let held: HashSet<Position> = playlists
            .iter()
            .flat_map(|list| {
                list.entries().iter().map(|entry| Position {
                    playlist: list.id(),
                    entry: entry.id,
                })
            })
            .collect();
        let has = |item: &Item| item.entry().is_none_or(|position| held.contains(&position));
        let active = active
            .filter(|active| find(&playlists, *active).is_some())
            .or_else(|| playlists.first().map(|list| list.id()));
        let current = current.filter(has);
        let cursor = cursor.filter(|&entry| {
            active.is_some_and(|playlist| held.contains(&Position { playlist, entry }))
        });
        let queue = queue
            .into_iter()
            .filter(has)
            .map(|item| Queued {
                id: ids.next_queued(),
                item,
            })
            .collect();
        let mut sequence = Self {
            ids,
            playlists,
            active,
            cursor,
            current,
            queue,
            order,
            ..Self::new(seed)
        };
        sequence.rebuild_shuffle();
        sequence
    }

    /// An empty sequence. `seed` makes shuffle repeatable.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            ids: Ids::new(),
            playlists: Vec::new(),
            active: None,
            cursor: None,
            current: None,
            queue: VecDeque::new(),
            order: PlaybackOrder::Default,
            stop_after_current: false,
            removed: Vec::new(),
            shuffle: None,
            rng: Rng::with_seed(seed),
        }
    }

    /// Every playlist, in tab order: the order they were created, until one is moved.
    #[must_use]
    pub fn playlists(&self) -> &[Arc<Playlist>] {
        &self.playlists
    }

    /// The playlist with this id.
    #[must_use]
    pub fn playlist(&self, id: PlaylistId) -> Option<&Arc<Playlist>> {
        find(&self.playlists, id)
    }

    /// The playlist the order is read from.
    #[must_use]
    pub const fn active(&self) -> Option<PlaylistId> {
        self.active
    }

    /// The last item taken, queued or not.
    #[must_use]
    pub fn current(&self) -> Option<Item> {
        self.current.clone()
    }

    /// The queued items, first to play first.
    pub fn queue(&self) -> impl ExactSizeIterator<Item = Queued> + '_ {
        self.queue.iter().cloned()
    }

    /// The entry of the active playlist the order has reached.
    pub(crate) const fn cursor(&self) -> Option<EntryId> {
        self.cursor
    }

    /// The playback order.
    #[must_use]
    pub const fn order(&self) -> PlaybackOrder {
        self.order
    }

    /// Whether playback stops when the current entry ends.
    #[must_use]
    pub const fn stop_after_current(&self) -> bool {
        self.stop_after_current
    }

    fn require(&self, playlist: PlaylistId) -> Result<&Arc<Playlist>, SequenceError> {
        find(&self.playlists, playlist).ok_or(SequenceError::UnknownPlaylist(playlist))
    }

    fn require_entry(&self, position: Position) -> Result<(), SequenceError> {
        if self.require(position.playlist)?.contains(position.entry) {
            Ok(())
        } else {
            Err(SequenceError::UnknownEntry(position.entry))
        }
    }

    // ---- queries ----

    /// What plays when the current item ends: nothing when stop-after-current is set, else
    /// the queue's front, else the order's choice.
    #[must_use]
    pub fn peek_next(&self) -> Option<Upcoming> {
        if self.stop_after_current {
            return None;
        }
        self.queued_next()
            .or_else(|| self.ordered_next(false).map(Upcoming::from))
    }

    /// What plays when the user skips forward. Stop-after-current and repeat-track do not
    /// apply to a skip.
    #[must_use]
    pub fn peek_skip_next(&self) -> Option<Upcoming> {
        self.queued_next()
            .or_else(|| self.ordered_next(true).map(Upcoming::from))
    }

    fn queued_next(&self) -> Option<Upcoming> {
        self.queue.front().cloned().map(Upcoming::from)
    }

    fn ordered_next(&self, skip: bool) -> Option<Position> {
        let list = find(&self.playlists, self.active?)?;
        let entries = list.entries();
        let at = self.cursor.and_then(|cursor| list.position(cursor));
        let entry = match self.order {
            PlaybackOrder::RepeatTrack if skip => entries.get(at.map_or(0, |at| at + 1))?.id,
            PlaybackOrder::RepeatTrack => entries.get(at.unwrap_or(0))?.id,
            PlaybackOrder::RepeatPlaylist => {
                entries.get(at.map_or(0, |at| (at + 1) % entries.len()))?.id
            }
            PlaybackOrder::Shuffle => self.shuffle.as_ref()?.peek()?,
            PlaybackOrder::Default | _ => entries.get(at.map_or(0, |at| at + 1))?.id,
        };
        Some(Position {
            playlist: list.id(),
            entry,
        })
    }

    /// The entry before the cursor, never the cursor itself. When the current item came from
    /// the queue, that is the cursor's entry.
    #[must_use]
    pub fn peek_previous(&self) -> Option<Upcoming> {
        let list = find(&self.playlists, self.active?)?;
        let cursor = self.cursor?;
        let here = Position {
            playlist: list.id(),
            entry: cursor,
        };
        if self
            .current
            .as_ref()
            .is_some_and(|current| *current != Item::Entry(here))
        {
            return Some(Upcoming::from(here));
        }
        let entries = list.entries();
        let at = list.position(cursor)?;
        let entry = match self.order {
            PlaybackOrder::RepeatPlaylist => {
                // The only entry of a playlist is its own last one.
                let before = at
                    .checked_sub(1)
                    .or_else(|| entries.len().checked_sub(1).filter(|&last| last != at))?;
                entries.get(before)?.id
            }
            PlaybackOrder::Shuffle => self.shuffle.as_ref()?.peek_previous()?,
            PlaybackOrder::Default | PlaybackOrder::RepeatTrack | _ => {
                entries.get(at.checked_sub(1)?)?.id
            }
        };
        Some(Upcoming::from(Position {
            playlist: list.id(),
            entry,
        }))
    }

    // ---- taking an item ----

    /// The engine took `next` from the slot, or the user skipped to it: it is now the
    /// current one. A queued item leaves its place, if that is still there, and the cursor
    /// stays; an entry from the order becomes the cursor. An entry that is no longer there is
    /// not made current.
    pub fn take(&mut self, next: Upcoming) {
        let Upcoming { item, queued } = next;
        if let Some(id) = queued {
            self.queue.retain(|place| place.id != id);
        }
        let entry = item.entry();
        if entry.is_some_and(|position| self.require_entry(position).is_err()) {
            return;
        }
        self.current = Some(item);
        if queued.is_none()
            && let Some(position) = entry
        {
            self.enter(position);
        }
    }

    /// Plays `item` now. An entry is played from the middle of the order; a track on its own
    /// leaves the order where it was.
    ///
    /// # Errors
    ///
    /// [`SequenceError`] when the playlist or entry does not exist.
    pub fn jump_to(&mut self, item: Item) -> Result<(), SequenceError> {
        if let Some(position) = item.entry() {
            self.require_entry(position)?;
            self.enter(position);
        }
        self.current = Some(item);
        Ok(())
    }

    /// Puts the order back where it was, after it ran ahead to entries that were never heard:
    /// at `cursor` in the active playlist, or at its start when `cursor` is not in it, as after
    /// another playlist was made the active one. `unheard` are those entries, in the order they
    /// were taken, and shuffle has them still to play.
    pub(crate) fn return_to(&mut self, cursor: Option<EntryId>, unheard: &[Position]) {
        let Some(active) = self.active else {
            return;
        };
        if let Some(shuffle) = &mut self.shuffle {
            for position in unheard.iter().rev() {
                if position.playlist == active {
                    shuffle.give_back(position.entry);
                }
            }
        }
        let position = cursor
            .map(|entry| Position {
                playlist: active,
                entry,
            })
            .filter(|&position| self.require_entry(position).is_ok());
        match position {
            Some(position) => self.enter(position),
            None => self.cursor = None,
        }
    }

    /// Makes `item` current again, to be played from a resume point. Neither the order nor the
    /// queue moves: both are already as they were when `item` was interrupted.
    ///
    /// # Errors
    ///
    /// [`SequenceError`] when the playlist or entry does not exist.
    pub(crate) fn resume(&mut self, item: Item) -> Result<(), SequenceError> {
        if let Some(position) = item.entry() {
            self.require_entry(position)?;
        }
        self.current = Some(item);
        Ok(())
    }

    /// Makes `heard` the current item again, and puts `unheard`, the queued items taken after
    /// it and still there, first taken first, back at the front of the queue, in the places
    /// they had. [`return_to`](Self::return_to) does the same for the order, and comes first.
    pub(crate) fn requeue(
        &mut self,
        heard: Item,
        unheard: impl DoubleEndedIterator<Item = Queued>,
    ) {
        for place in unheard.rev() {
            self.queue.push_front(place);
        }
        self.current = Some(heard);
    }

    fn enter(&mut self, position: Position) {
        if self.active != Some(position.playlist) {
            self.active = Some(position.playlist);
            self.cursor = None;
            self.rebuild_shuffle();
        }
        self.cursor = Some(position.entry);
        if let Some(shuffle) = &mut self.shuffle {
            shuffle.take(position.entry, &mut self.rng);
        }
    }

    /// Takes whatever [`peek_next`](Self::peek_next) names. When nothing plays next, clears
    /// stop-after-current, which has now taken effect.
    pub fn advance(&mut self) -> Option<Upcoming> {
        let next = self.peek_next();
        match next.clone() {
            Some(upcoming) => self.take(upcoming),
            None => self.stopped(),
        }
        next
    }

    /// Playback stopped on its own. Stop-after-current has done its work.
    pub fn stopped(&mut self) {
        self.stop_after_current = false;
    }

    // ---- edits ----

    /// Creates an empty playlist. The first one created becomes the active playlist.
    pub fn create_playlist(&mut self, name: String) -> PlaylistId {
        let id = self.ids.next_playlist();
        self.playlists.push(Arc::new(Playlist::new(id, name)));
        if self.active.is_none() {
            self.active = Some(id);
            self.rebuild_shuffle();
        }
        id
    }

    /// Gives a playlist a new name.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when it does not exist.
    pub fn rename_playlist(
        &mut self,
        playlist: PlaylistId,
        name: String,
    ) -> Result<(), SequenceError> {
        self.require(playlist)?;
        if let Some(list) = self
            .playlists
            .iter_mut()
            .find(|candidate| candidate.id() == playlist)
        {
            Arc::make_mut(list).rename(name);
        }
        Ok(())
    }

    /// Takes a playlist away, with its entries and their places in the queue. Deleting the active
    /// playlist leaves none active. The current entry is left as it is, as when its entry is
    /// removed: it plays on, and nothing follows it from the deleted playlist.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when it does not exist.
    pub fn delete_playlist(&mut self, playlist: PlaylistId) -> Result<(), SequenceError> {
        self.require(playlist)?;
        self.playlists
            .retain(|candidate| candidate.id() != playlist);
        self.queue
            .retain(|place| place.item.entry().is_none_or(|at| at.playlist != playlist));
        if self.active == Some(playlist) {
            self.active = None;
            self.cursor = None;
            self.rebuild_shuffle();
        }
        Ok(())
    }

    /// Moves `playlist` to just before `before`, or to the end when `before` is `None`.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when either does not exist.
    pub fn move_playlist_before(
        &mut self,
        playlist: PlaylistId,
        before: Option<PlaylistId>,
    ) -> Result<(), SequenceError> {
        self.require(playlist)?;
        if let Some(before) = before {
            self.require(before)?;
            if before == playlist {
                return Ok(());
            }
        }
        if let Some(from) = self
            .playlists
            .iter()
            .position(|candidate| candidate.id() == playlist)
        {
            let moved = self.playlists.remove(from);
            let to = before
                .and_then(|before| {
                    self.playlists
                        .iter()
                        .position(|candidate| candidate.id() == before)
                })
                .unwrap_or(self.playlists.len());
            self.playlists.insert(to, moved);
        }
        Ok(())
    }

    /// Adds an entry for each track, at the end, and returns their ids in order.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when `to` does not exist.
    pub fn append(
        &mut self,
        to: PlaylistId,
        tracks: Vec<Arc<Track>>,
    ) -> Result<Vec<EntryId>, SequenceError> {
        self.insert_before(to, None, tracks)
    }

    /// Adds an entry for each track, in order, just before `before`, and returns their ids. They
    /// go at the end when `before` is `None` or is no longer in the playlist.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when `to` does not exist.
    pub fn insert_before(
        &mut self,
        to: PlaylistId,
        before: Option<EntryId>,
        tracks: Vec<Arc<Track>>,
    ) -> Result<Vec<EntryId>, SequenceError> {
        self.require(to)?;
        let Some(list) = self
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id() == to)
            .map(Arc::make_mut)
        else {
            return Err(SequenceError::UnknownPlaylist(to));
        };
        let at = before
            .and_then(|before| list.position(before))
            .unwrap_or_else(|| list.len());
        let mut added = Vec::with_capacity(tracks.len());
        for (offset, track) in tracks.into_iter().enumerate() {
            let id = self.ids.next_entry();
            list.insert(at + offset, Entry { id, track });
            added.push(id);
        }
        if self.active == Some(to)
            && let Some(shuffle) = &mut self.shuffle
        {
            for &id in &added {
                shuffle.add(id, &mut self.rng);
            }
        }
        Ok(added)
    }

    /// Removes the entries from the playlist and from the queue. Removing the entry the order
    /// is at lets it continue with that entry's successor.
    ///
    /// # Errors
    ///
    /// [`SequenceError`] when the playlist or any entry does not exist; nothing is removed.
    pub fn remove(&mut self, from: PlaylistId, entries: &[EntryId]) -> Result<(), SequenceError> {
        require_all(self.require(from)?, entries)?;
        self.remove_together(from, &entries.iter().copied().collect());
        Ok(())
    }

    /// Takes all of `gone` out at once, in one pass over each thing that names them.
    fn remove_together(&mut self, from: PlaylistId, gone: &HashSet<EntryId>) {
        // A playlist with nothing to lose is not copied for those still reading it.
        if gone.is_empty() {
            return;
        }
        let Some(list) = self
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id() == from)
        else {
            return;
        };
        let mut removed: Vec<_> =
            staying_before(list.entries().iter().map(|entry| entry.id), gone).collect();
        Arc::make_mut(list).remove(gone);
        self.queue.retain(|place| {
            place
                .item
                .entry()
                .is_none_or(|at| at.playlist != from || !gone.contains(&at.entry))
        });
        if self.active != Some(from) {
            return;
        }
        // Under shuffle the order is the one the pass was taken in.
        if let Some(shuffle) = &mut self.shuffle {
            let taken: HashMap<_, _> =
                staying_before(shuffle.taken().iter().copied(), gone).collect();
            for (entry, before) in &mut removed {
                *before = taken.get(entry).copied().flatten();
            }
            shuffle.remove(gone);
        }
        if let Some(cursor) = self.cursor.filter(|cursor| gone.contains(cursor)) {
            self.cursor = self.shuffle.as_ref().map_or_else(
                || {
                    removed
                        .iter()
                        .find(|(entry, _)| *entry == cursor)
                        .and_then(|&(_, before)| before)
                },
                Shuffle::last_taken,
            );
        }
        self.removed.append(&mut removed);
    }

    /// What has been removed from the order since this was last asked, so that a place kept
    /// outside the sequence can move back as the cursor does.
    pub(crate) fn take_removed(&mut self) -> Vec<(EntryId, Option<EntryId>)> {
        std::mem::take(&mut self.removed)
    }

    /// Makes `playlist` an autoplaylist filled by `fill`, or an ordinary one when it is `None`.
    /// Its entries are not touched: [`refresh`](Self::refresh) does that.
    pub(crate) fn set_fill(
        &mut self,
        playlist: PlaylistId,
        fill: Option<Fill>,
    ) -> Result<(), SequenceError> {
        self.require(playlist)?;
        if let Some(list) = self
            .playlists
            .iter_mut()
            .find(|candidate| candidate.id() == playlist)
        {
            Arc::make_mut(list).set_fill(fill);
        }
        Ok(())
    }

    /// Makes the entries of `playlist` the files of `tracks`, in that order. An entry whose file
    /// is still there keeps its id and takes the newer track; the others are removed, and a file
    /// with no entry gets a new one.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when it does not exist.
    pub(crate) fn refresh(
        &mut self,
        playlist: PlaylistId,
        tracks: Vec<Arc<Track>>,
    ) -> Result<Refresh, SequenceError> {
        let list = self.require(playlist)?;
        let before: Vec<EntryId> = list.entries().iter().map(|entry| entry.id).collect();
        let mut by_file: HashMap<&Path, EntryId> = HashMap::new();
        for entry in list.entries() {
            if let Source::File(path) = &entry.track.source {
                by_file.entry(path.as_path()).or_insert(entry.id);
            }
        }
        let mut claimed = HashSet::new();
        let plan: Vec<Wanted> = tracks
            .into_iter()
            .map(|track| {
                let id = match &track.source {
                    Source::File(path) => by_file.get(path.as_path()).copied(),
                    _ => None,
                };
                match id {
                    Some(id) if claimed.insert(id) => Wanted::Kept(Entry { id, track }),
                    _ => Wanted::New(track),
                }
            })
            .collect();
        let removed: Vec<EntryId> = before
            .iter()
            .copied()
            .filter(|id| !claimed.contains(id))
            .collect();
        let fresh: Vec<Arc<Track>> = plan
            .iter()
            .filter_map(|slot| match slot {
                Wanted::New(track) => Some(Arc::clone(track)),
                Wanted::Kept(_) => None,
            })
            .collect();

        self.remove(playlist, &removed)?;
        let added = self.append(playlist, fresh.clone())?;

        let mut new_ids = added.iter().copied();
        let entries: Vec<Entry> = plan
            .into_iter()
            .filter_map(|slot| match slot {
                Wanted::Kept(entry) => Some(entry),
                Wanted::New(track) => new_ids.next().map(|id| Entry { id, track }),
            })
            .collect();
        let order: Vec<EntryId> = entries.iter().map(|entry| entry.id).collect();
        let natural: Vec<EntryId> = before
            .iter()
            .copied()
            .filter(|id| claimed.contains(id))
            .chain(added.iter().copied())
            .collect();
        if let Some(list) = self
            .playlists
            .iter_mut()
            .find(|candidate| candidate.id() == playlist)
        {
            Arc::make_mut(list).set_entries(entries);
        }
        Ok(Refresh {
            removed,
            added,
            tracks: fresh,
            order: (order != natural).then_some(order),
        })
    }

    /// Gives each entry of every ordinary playlist the track `newest` has for its file, when that
    /// differs from the one it holds. Ids, order and the queue stay as they are. Says whether
    /// anything changed.
    ///
    /// The track playing now keeps the tags it was offered with until it is next started. So does
    /// the one in the engine's slot, unless the new tags change whether it follows on gaplessly,
    /// and it is offered again.
    pub(crate) fn follow(&mut self, newest: impl Fn(&Path) -> Option<Arc<Track>>) -> bool {
        let newer = |entry: &Entry| {
            newest_of(&entry.track, &newest)
                .filter(|track| !Arc::ptr_eq(track, &entry.track) && **track != *entry.track)
        };
        let mut changed = false;
        for list in &mut self.playlists {
            if list.is_autoplaylist() {
                continue;
            }
            if list.entries().iter().all(|entry| newer(entry).is_none()) {
                continue;
            }
            let entries = list
                .entries()
                .iter()
                .map(|entry| Entry {
                    id: entry.id,
                    track: newer(entry).unwrap_or_else(|| Arc::clone(&entry.track)),
                })
                .collect();
            Arc::make_mut(list).set_entries(entries);
            changed = true;
        }
        changed
    }

    /// Gives each entry whose file moved the track `moved` answers with, keeping its id. An
    /// autoplaylist that then holds that file twice keeps the older entry, which takes the
    /// other's places in the queue and as the current one.
    pub(crate) fn relocate(
        &mut self,
        moved: impl Fn(&Track) -> Option<Arc<Track>>,
    ) -> Vec<Dropped> {
        let mut dropped = Vec::new();
        for list in &mut self.playlists {
            if !list
                .entries()
                .iter()
                .any(|entry| moved(&entry.track).is_some())
            {
                continue;
            }
            let mut arrived = HashSet::new();
            let entries: Vec<Entry> = list
                .entries()
                .iter()
                .map(|entry| {
                    let track = moved(&entry.track).inspect(|track| {
                        arrived.extend(track.source.file().map(Path::to_owned));
                    });
                    Entry {
                        id: entry.id,
                        track: track.unwrap_or_else(|| Arc::clone(&entry.track)),
                    }
                })
                .collect();
            if list.is_autoplaylist() {
                let mut oldest = HashMap::new();
                let mut by_age: Vec<&Entry> = entries.iter().collect();
                by_age.sort_unstable_by_key(|entry| entry.id);
                for entry in by_age {
                    let Some(path) = entry.track.source.file().filter(|p| arrived.contains(*p))
                    else {
                        continue;
                    };
                    let kept = *oldest.entry(path).or_insert(entry.id);
                    if kept != entry.id {
                        dropped.push(Dropped {
                            playlist: list.id(),
                            entry: entry.id,
                            kept,
                        });
                    }
                }
            }
            Arc::make_mut(list).set_entries(entries);
        }
        self.drop_duplicates(&dropped);
        dropped
    }

    /// Takes out the `dropped` entries, those of each playlist side by side, oldest first,
    /// after handing their places to the entries kept.
    fn drop_duplicates(&mut self, dropped: &[Dropped]) {
        let kept: HashMap<Position, Position> = dropped
            .iter()
            .map(|drop| {
                let at = |entry| Position {
                    playlist: drop.playlist,
                    entry,
                };
                (at(drop.entry), at(drop.kept))
            })
            .collect();
        let queued = self.queue.iter_mut().map(|place| &mut place.item);
        for item in queued.chain(&mut self.current) {
            if let Some(&position) = item.entry().and_then(|gone| kept.get(&gone)) {
                *item = Item::Entry(position);
            }
        }
        for drops in dropped.chunk_by(|a, b| a.playlist == b.playlist) {
            let Some(playlist) = drops.first().map(|drop| drop.playlist) else {
                continue;
            };
            let mut gone: Vec<EntryId> = drops.iter().map(|drop| drop.entry).collect();
            let cursor = drops
                .iter()
                .position(|drop| self.active == Some(playlist) && self.cursor == Some(drop.entry));
            // Shuffle takes the entry kept for the cursor's with the older drops gone and the
            // younger still there: which of its passes it is taken into depends on both.
            if let Some(at) = cursor {
                let younger = gone.split_off(at);
                self.remove_together(playlist, &gone.into_iter().collect());
                gone = younger;
                self.cursor = Some(drops[at].kept);
                if let Some(shuffle) = &mut self.shuffle {
                    shuffle.take(drops[at].kept, &mut self.rng);
                }
            }
            self.remove_together(playlist, &gone.into_iter().collect());
        }
    }

    /// Removes every entry from the playlist and from the queue.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when it does not exist.
    pub fn clear(&mut self, playlist: PlaylistId) -> Result<(), SequenceError> {
        let all: Vec<EntryId> = self
            .require(playlist)?
            .entries()
            .iter()
            .map(|entry| entry.id)
            .collect();
        self.remove(playlist, &all)?;
        if let Some(list) = self
            .playlists
            .iter_mut()
            .find(|candidate| candidate.id() == playlist)
        {
            Arc::make_mut(list).clear();
        }
        Ok(())
    }

    /// Moves `entry` to just before `before`, or to the end when `before` is `None`.
    ///
    /// # Errors
    ///
    /// [`SequenceError`] when the playlist, the entry, or `before` does not exist.
    pub fn move_before(
        &mut self,
        playlist: PlaylistId,
        entry: EntryId,
        before: Option<EntryId>,
    ) -> Result<(), SequenceError> {
        let list = self.require(playlist)?;
        for id in std::iter::once(entry).chain(before) {
            if !list.contains(id) {
                return Err(SequenceError::UnknownEntry(id));
            }
        }
        if let Some(list) = self
            .playlists
            .iter_mut()
            .find(|candidate| candidate.id() == playlist)
        {
            Arc::make_mut(list).move_before(entry, before);
        }
        Ok(())
    }

    /// Moves a selection to just before `before`, or to the end when `before` is `None`, as one
    /// edit. The moved entries keep the order they had in the playlist and end up side by side.
    /// When `before` is itself among them, they gather where the first entry that stays at or
    /// after it is. Returns the playlist's new order, for storing.
    ///
    /// # Errors
    ///
    /// [`SequenceError`] when the playlist, an entry, or `before` does not exist; nothing moves.
    pub fn move_entries_before(
        &mut self,
        playlist: PlaylistId,
        entries: &[EntryId],
        before: Option<EntryId>,
    ) -> Result<Vec<EntryId>, SequenceError> {
        let list = self.require(playlist)?;
        require_all(list, entries)?;
        if let Some(entry) = before {
            self.require_entry(Position { playlist, entry })?;
        }
        let current: Vec<EntryId> = list.entries().iter().map(|entry| entry.id).collect();
        let moving: HashSet<EntryId> = entries.iter().copied().collect();
        let order = order_after_move(&current, &moving, before);
        self.set_order_of(playlist, &order);
        Ok(order)
    }

    /// Sorts a playlist by `keys`, stably, as one edit. Returns the new order, for
    /// storing. With no keys nothing changes.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when it does not exist.
    pub fn sort(
        &mut self,
        playlist: PlaylistId,
        keys: &[SortKey],
    ) -> Result<Vec<EntryId>, SequenceError> {
        let list = self.require(playlist)?;
        let entries = list.entries();
        let tracks: Vec<Arc<Track>> = entries
            .iter()
            .map(|entry| Arc::clone(&entry.track))
            .collect();
        let order: Vec<EntryId> = aeri_script::sort(keys, &tracks)
            .into_iter()
            .filter_map(|at| entries.get(at).map(|entry| entry.id))
            .collect();
        self.set_order_of(playlist, &order);
        Ok(order)
    }

    fn set_order_of(&mut self, playlist: PlaylistId, order: &[EntryId]) {
        if let Some(list) = self
            .playlists
            .iter_mut()
            .find(|candidate| candidate.id() == playlist)
        {
            Arc::make_mut(list).reorder(order);
        }
    }

    /// Makes `playlist` the one the order is read from, starting from its beginning.
    ///
    /// # Errors
    ///
    /// [`SequenceError::UnknownPlaylist`] when it does not exist.
    pub fn set_active(&mut self, playlist: PlaylistId) -> Result<(), SequenceError> {
        self.require(playlist)?;
        if self.active != Some(playlist) {
            self.active = Some(playlist);
            self.cursor = None;
            self.rebuild_shuffle();
        }
        Ok(())
    }

    /// Adds the entries to the queue, together and in the order given, just before `before`,
    /// or at the end when it is `None`. When `before` has gone, they go to the front. One may be
    /// queued more than once.
    ///
    /// # Errors
    ///
    /// [`SequenceError`] when the playlist or an entry does not exist; nothing is queued.
    pub fn enqueue(
        &mut self,
        playlist: PlaylistId,
        entries: &[EntryId],
        before: Option<QueueId>,
    ) -> Result<(), SequenceError> {
        require_all(self.require(playlist)?, entries)?;
        let items = entries
            .iter()
            .map(|&entry| Item::Entry(Position { playlist, entry }));
        self.insert_queued(items, before);
        Ok(())
    }

    /// Adds each track, on its own, to the queue, where [`enqueue`](Self::enqueue) would put
    /// it.
    pub fn enqueue_tracks(&mut self, tracks: Vec<Arc<Track>>, before: Option<QueueId>) {
        self.insert_queued(tracks.into_iter().map(Item::Track), before);
    }

    fn insert_queued(&mut self, items: impl Iterator<Item = Item>, before: Option<QueueId>) {
        let at = before.map_or(self.queue.len(), |before| {
            let found = self.queue.iter().position(|queued| queued.id == before);
            found.unwrap_or(0)
        });
        let mut behind = self.queue.split_off(at);
        self.queue.extend(items.map(|item| Queued {
            id: self.ids.next_queued(),
            item,
        }));
        self.queue.append(&mut behind);
    }

    /// Takes these places out of the queue. One that has gone is ignored, and the playlists and
    /// the order stay as they are.
    pub fn remove_queued(&mut self, places: &HashSet<QueueId>) {
        self.queue.retain(|queued| !places.contains(&queued.id));
    }

    /// Moves these places, together and in the order they had, to just before `before`, or to
    /// the end when it is `None`. A place that has gone is ignored, and when `before` has, they
    /// go to the front. The playlists and the order stay as they are.
    pub fn move_queued(&mut self, places: &HashSet<QueueId>, before: Option<QueueId>) {
        let current: Vec<QueueId> = self.queue.iter().map(|queued| queued.id).collect();
        let moved: HashMap<QueueId, usize> = order_after_move(&current, places, before)
            .into_iter()
            .zip(0..)
            .collect();
        self.queue
            .make_contiguous()
            .sort_by_key(|queued| moved.get(&queued.id).copied());
    }

    /// Gives each track queued or current on its own the one `newer` answers with for it. Says
    /// whether there was one.
    pub(crate) fn retrack(&mut self, newer: impl Fn(&Track) -> Option<Arc<Track>>) -> bool {
        let mut changed = false;
        let queued = self.queue.iter_mut().map(|place| &mut place.item);
        for item in queued.chain(&mut self.current) {
            changed |= item.retrack(&newer);
        }
        changed
    }

    /// Changes the playback order. Shuffle draws a new permutation, with the entry the order
    /// is at counted as played.
    pub fn set_order(&mut self, order: PlaybackOrder) {
        if self.order != order {
            self.order = order;
            self.rebuild_shuffle();
        }
    }

    /// Sets whether playback stops when the current entry ends.
    pub const fn set_stop_after_current(&mut self, stop: bool) {
        self.stop_after_current = stop;
    }

    fn rebuild_shuffle(&mut self) {
        self.shuffle = None;
        if self.order != PlaybackOrder::Shuffle {
            return;
        }
        let Some(list) = self.active.and_then(|active| find(&self.playlists, active)) else {
            return;
        };
        let entries: Vec<EntryId> = list.entries().iter().map(|entry| entry.id).collect();
        self.shuffle = Some(Shuffle::new(&entries, self.cursor, &mut self.rng));
    }
}

/// The track `newest` has for the file of `track`. `None` when it has none or `track` is not a
/// file, and then `track` is the one to keep.
pub(crate) fn newest_of(
    track: &Track,
    newest: impl Fn(&Path) -> Option<Arc<Track>>,
) -> Option<Arc<Track>> {
    let Source::File(path) = &track.source else {
        return None;
    };
    newest(path)
}
