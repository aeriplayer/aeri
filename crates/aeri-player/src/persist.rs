//! The player's state in the library's terms, and back.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use aeri_core::{PlaybackOrder, ReplayGainMode, Source, Track, Volume};
use aeri_library::{Edit, Resume, Session, State, StoredItem};
use aeri_script::{Fallbacks, Query};

use crate::ids::{EntryId, Item, PlaylistId, Position, Queued};
use crate::playlist::{Entry, Fill, Playlist};
use crate::sequence::{Parts, Sequence};
use crate::state::ResumePoint;

/// What a stored session turns into.
pub(crate) struct Restored {
    pub(crate) sequence: Sequence,
    pub(crate) volume: Volume,
    pub(crate) replay_gain: ReplayGainMode,
    pub(crate) resume: Option<ResumePoint>,
}

/// One play of the track at `path`, which began at `began`.
pub(crate) fn add_play(path: &Path, began: SystemTime) -> Edit {
    Edit::AddPlay {
        path: path.to_owned(),
        began,
    }
}

/// A sequence, volume, gain and resume point from what was stored. Anything stored that does not
/// name something that exists is left out. A stored query is parsed with `fallbacks`; one that no
/// longer parses is kept as text, with a warning, and its playlist keeps its entries.
pub(crate) fn restore(seed: u64, session: Session, fallbacks: &Fallbacks) -> Restored {
    let mut playlists = Vec::with_capacity(session.playlists.len());
    let mut homes: HashMap<EntryId, PlaylistId> = HashMap::new();
    for stored in session.playlists {
        let Some(id) = PlaylistId::from_stored(stored.id) else {
            tracing::warn!(
                id = stored.id,
                "ignoring a stored playlist with no valid id"
            );
            continue;
        };
        let fill = stored.query.map(|source| match Query::parse(&source, fallbacks) {
            Ok(query) => Fill::Query(query),
            Err(error) => {
                tracing::warn!(playlist = %stored.name, %error, "the stored query of this autoplaylist no longer parses, so it keeps its entries until the query is replaced");
                Fill::Stale(source)
            }
        });
        let mut list = Playlist::new(id, stored.name).filled_by(fill);
        for entry in stored.entries {
            let Some(entry_id) = EntryId::from_stored(entry.id) else {
                tracing::warn!(id = entry.id, "ignoring a stored entry with no valid id");
                continue;
            };
            homes.insert(entry_id, id);
            let at = list.len();
            list.insert(
                at,
                Entry {
                    id: entry_id,
                    track: entry.track,
                },
            );
        }
        playlists.push(list);
    }
    let position_of = |entry: u64| {
        let entry = EntryId::from_stored(entry)?;
        Some(Position {
            playlist: *homes.get(&entry)?,
            entry,
        })
    };
    let item_of = |stored: &StoredItem<Arc<Track>>| match stored {
        StoredItem::Entry(entry) => position_of(*entry).map(Item::Entry),
        StoredItem::Track(track) => Some(Item::Track(Arc::clone(track))),
    };
    let queue = session.queue.iter().filter_map(item_of).collect();

    let state = session.state;
    let resume = state
        .as_ref()
        .and_then(|state| state.resume.as_ref())
        .and_then(|resume| {
            Some(ResumePoint {
                item: item_of(&resume.item)?,
                at: resume.position,
            })
        });
    let sequence = Sequence::from_parts(
        seed,
        Parts {
            playlists,
            queue,
            active: state
                .as_ref()
                .and_then(|state| state.active)
                .and_then(PlaylistId::from_stored),
            order: state
                .as_ref()
                .map_or_else(PlaybackOrder::default, |state| state.order),
            current: resume.as_ref().map(|resume| resume.item.clone()),
            cursor: state
                .as_ref()
                .and_then(|state| state.cursor)
                .and_then(EntryId::from_stored),
        },
    );
    Restored {
        sequence,
        volume: state.as_ref().map_or(Volume::UNITY, |state| state.volume),
        replay_gain: state
            .as_ref()
            .map_or_else(ReplayGainMode::default, |state| state.replay_gain),
        resume,
    }
}

pub(crate) fn create_playlist(id: PlaylistId, name: &str) -> Edit {
    Edit::CreatePlaylist {
        id: id.get(),
        name: name.to_owned(),
    }
}

pub(crate) fn rename_playlist(id: PlaylistId, name: &str) -> Edit {
    Edit::RenamePlaylist {
        playlist: id.get(),
        name: name.to_owned(),
    }
}

pub(crate) fn delete_playlist(id: PlaylistId) -> Edit {
    Edit::DeletePlaylist { playlist: id.get() }
}

pub(crate) fn move_playlist_before(id: PlaylistId, before: Option<PlaylistId>) -> Edit {
    Edit::MovePlaylistBefore {
        playlist: id.get(),
        before: before.map(PlaylistId::get),
    }
}

/// The entries added, each with the file its track is: a track that is not a file is not stored.
pub(crate) fn insert(
    playlist: PlaylistId,
    before: Option<EntryId>,
    ids: &[EntryId],
    tracks: &[Arc<Track>],
) -> Edit {
    let entries = ids
        .iter()
        .zip(tracks)
        .filter_map(|(id, track)| match &track.source {
            Source::File(path) => Some((id.get(), path.clone())),
            _ => None,
        })
        .collect();
    Edit::Insert {
        playlist: playlist.get(),
        before: before.map(EntryId::get),
        entries,
    }
}

pub(crate) fn remove(playlist: PlaylistId, entries: &[EntryId]) -> Edit {
    Edit::Remove {
        playlist: playlist.get(),
        entries: entries.iter().map(|entry| entry.get()).collect(),
    }
}

pub(crate) fn move_before(playlist: PlaylistId, entry: EntryId, before: Option<EntryId>) -> Edit {
    Edit::MoveBefore {
        playlist: playlist.get(),
        entry: entry.get(),
        before: before.map(EntryId::get),
    }
}

pub(crate) fn set_query(playlist: PlaylistId, query: Option<&Query>) -> Edit {
    Edit::SetQuery {
        playlist: playlist.get(),
        query: query.map(|query| query.source().to_owned()),
    }
}

pub(crate) fn reorder(playlist: PlaylistId, order: &[EntryId]) -> Edit {
    Edit::Reorder {
        playlist: playlist.get(),
        entries: order.iter().map(|entry| entry.get()).collect(),
    }
}

/// The file being played, which the library holds whether or not an entry still names it.
pub(crate) fn playing(path: Option<&Path>) -> Edit {
    Edit::SetPlaying(path.map(Path::to_owned))
}

pub(crate) fn queue(queue: &[Queued]) -> Edit {
    Edit::SetQueue(
        queue
            .iter()
            .filter_map(|place| stored(&place.item))
            .collect(),
    )
}

/// `item` as it is stored; a track that is not a file is not.
fn stored(item: &Item) -> Option<StoredItem<PathBuf>> {
    match item {
        Item::Entry(position) => Some(StoredItem::Entry(position.entry.get())),
        Item::Track(track) => track
            .source
            .file()
            .map(|path| StoredItem::Track(path.to_owned())),
    }
}

/// The player's state apart from playlists and queue, with where playback was.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Kept {
    pub(crate) active: Option<PlaylistId>,
    pub(crate) cursor: Option<EntryId>,
    pub(crate) resume: Option<ResumePoint>,
    pub(crate) order: PlaybackOrder,
    pub(crate) volume: Volume,
    pub(crate) replay_gain: ReplayGainMode,
}

impl Kept {
    /// Whether anything but how far into the track playback was has changed.
    pub(crate) fn differs_apart_from_the_offset(&self, other: &Self) -> bool {
        fn item(kept: &Kept) -> Option<&Item> {
            kept.resume.as_ref().map(|resume| &resume.item)
        }
        self.active != other.active
            || self.cursor != other.cursor
            || item(self) != item(other)
            || self.order != other.order
            || self.volume != other.volume
            || self.replay_gain != other.replay_gain
    }

    pub(crate) fn edit(&self) -> Edit {
        Edit::SetState(State {
            active: self.active.map(PlaylistId::get),
            cursor: self.cursor.map(EntryId::get),
            resume: self.resume.as_ref().and_then(|resume| {
                Some(Resume {
                    item: stored(&resume.item)?,
                    position: resume.at,
                })
            }),
            order: self.order,
            volume: self.volume,
            replay_gain: self.replay_gain,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn kept() -> Kept {
        let entry = EntryId::from_stored(4).expect("non-zero");
        let playlist = PlaylistId::from_stored(2).expect("non-zero");
        Kept {
            active: Some(playlist),
            cursor: Some(entry),
            resume: Some(ResumePoint {
                item: Item::Entry(Position { playlist, entry }),
                at: Duration::from_secs(30),
            }),
            order: PlaybackOrder::Default,
            volume: Volume::UNITY,
            replay_gain: ReplayGainMode::Album,
        }
    }

    #[test]
    fn the_same_state_does_not_differ() {
        assert!(!kept().differs_apart_from_the_offset(&kept()));
    }

    #[test]
    fn how_far_into_the_track_is_not_a_difference() {
        let mut later = kept();
        later.resume = later.resume.map(|resume| ResumePoint {
            at: Duration::from_secs(90),
            ..resume
        });

        assert!(!kept().differs_apart_from_the_offset(&later));
    }

    #[test]
    fn each_other_field_is_a_difference_on_its_own() {
        let playlist = PlaylistId::from_stored(9);
        let elsewhere = ResumePoint {
            item: Item::Entry(Position {
                playlist: playlist.expect("non-zero"),
                entry: EntryId::from_stored(8).expect("non-zero"),
            }),
            at: Duration::from_secs(30),
        };
        let changes = [
            Kept {
                active: playlist,
                ..kept()
            },
            Kept {
                resume: Some(elsewhere),
                ..kept()
            },
            Kept {
                cursor: None,
                ..kept()
            },
            Kept {
                resume: None,
                ..kept()
            },
            Kept {
                order: PlaybackOrder::Shuffle,
                ..kept()
            },
            Kept {
                volume: Volume::SILENT,
                ..kept()
            },
            Kept {
                replay_gain: ReplayGainMode::Off,
                ..kept()
            },
        ];

        for changed in changes {
            assert!(
                kept().differs_apart_from_the_offset(&changed),
                "{changed:?}"
            );
            assert!(
                changed.differs_apart_from_the_offset(&kept()),
                "{changed:?}"
            );
        }
    }
}
