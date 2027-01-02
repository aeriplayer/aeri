//! What the player keeps across restarts, as edits the writer applies and a session it loads
//!. Ids are the player's own, stored as row ids.

use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aeri_core::{Moves, PlaybackOrder, ReplayGainMode, Track, Volume};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use crate::plays;
use crate::reconnect;
use crate::store::Store;

/// One change to what is stored.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Edit {
    /// A new, empty playlist after the others.
    CreatePlaylist {
        /// Its id.
        id: u64,
        /// Its name.
        name: String,
    },
    /// A playlist's new name.
    RenamePlaylist {
        /// The playlist.
        playlist: u64,
        /// Its new name.
        name: String,
    },
    /// A playlist taken away with its entries, and their places in the queue.
    DeletePlaylist {
        /// The playlist.
        playlist: u64,
    },
    /// A playlist moved to just before another, or to the end.
    MovePlaylistBefore {
        /// The playlist to move.
        playlist: u64,
        /// The playlist it goes before; `None` for the end.
        before: Option<u64>,
    },
    /// New entries of a playlist, each an id and the path of its track.
    Insert {
        /// The playlist.
        playlist: u64,
        /// The entry they go before; `None`, or one that is not stored, for the end.
        before: Option<u64>,
        /// The new entries, in order.
        entries: Vec<(u64, PathBuf)>,
    },
    /// Entries taken out of a playlist, and so out of the queue.
    Remove {
        /// The playlist.
        playlist: u64,
        /// The entries.
        entries: Vec<u64>,
    },
    /// An entry moved to just before another, or to the end.
    MoveBefore {
        /// The playlist.
        playlist: u64,
        /// The entry to move.
        entry: u64,
        /// The entry it goes before; `None` for the end.
        before: Option<u64>,
    },
    /// The query that fills a playlist, or `None` to make it an ordinary playlist again.
    SetQuery {
        /// The playlist.
        playlist: u64,
        /// The query's source text.
        query: Option<String>,
    },
    /// A playlist's entries in a new order. Every entry of the playlist is named.
    Reorder {
        /// The playlist.
        playlist: u64,
        /// Its entries, first to last.
        entries: Vec<u64>,
    },
    /// The whole queue, front first.
    SetQueue(Vec<StoredItem<PathBuf>>),
    /// The rest of the player's state.
    SetState(State<PathBuf>),
    /// The file of the track being played, or `None` when nothing plays. It is held for as
    /// long as that lasts, whether or not an entry or a place still names it. Nothing of it is
    /// stored: a restart plays nothing.
    SetPlaying(Option<PathBuf>),
    /// One play of the track at a path. The snapshot that has it is published.
    AddPlay {
        /// The track's path.
        path: PathBuf,
        /// When the play began.
        began: SystemTime,
    },
}

impl Edit {
    /// Whether it can change which tracks a playlist or the queue holds.
    pub(crate) fn changes_what_is_held(&self) -> bool {
        match self {
            Self::DeletePlaylist { .. }
            | Self::Insert { .. }
            | Self::Remove { .. }
            | Self::SetQuery { .. }
            | Self::SetQueue(_)
            | Self::SetState(_)
            | Self::SetPlaying(_) => true,
            Self::CreatePlaylist { .. }
            | Self::RenamePlaylist { .. }
            | Self::MovePlaylistBefore { .. }
            | Self::MoveBefore { .. }
            | Self::Reorder { .. }
            | Self::AddPlay { .. } => false,
        }
    }
}

/// The rows of the tracks that are held, each of which is in the library wherever its file is:
/// by an ordinary playlist, by the queue, or as what a restart resumes. An autoplaylist does not
/// hold its entries. [`Store`] adds what is playing now, which the database does not have.
pub(crate) fn held(connection: &Connection) -> rusqlite::Result<HashSet<i64>> {
    connection
        .prepare(
            "SELECT entry.track_id FROM playlist_entry AS entry \
             JOIN playlist ON playlist.id = entry.playlist_id WHERE playlist.query IS NULL \
             UNION SELECT coalesce(queue.track_id, entry.track_id) FROM queue \
             LEFT JOIN playlist_entry AS entry ON entry.id = queue.entry_id \
             UNION SELECT current_track FROM player_state WHERE current_track IS NOT NULL \
             UNION SELECT entry.track_id FROM player_state \
             JOIN playlist_entry AS entry ON entry.id = player_state.current_entry",
        )?
        .query_map([], |row| row.get(0))?
        .collect()
}

/// What the queue holds, and what was playing: an entry of a playlist, or a track in none.
///
/// A track on its own is named by its path in an [`Edit`], and is loaded as the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredItem<T> {
    /// The entry with this id.
    Entry(u64),
    /// A track on its own.
    Track(T),
}

/// The player's state apart from its playlists and queue.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State<T> {
    /// The playlist the order is read from.
    pub active: Option<u64>,
    /// The entry of that playlist the order had reached.
    pub cursor: Option<u64>,
    /// What was playing, and how far in.
    pub resume: Option<Resume<T>>,
    /// How the active playlist is played through.
    pub order: PlaybackOrder,
    /// The output volume.
    pub volume: Volume,
    /// Which `ReplayGain` value is applied.
    pub replay_gain: ReplayGainMode,
}

/// Where playback was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resume<T> {
    /// What was playing.
    pub item: StoredItem<T>,
    /// How far into its track.
    pub position: Duration,
}

/// Everything stored, as it was last written.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Session {
    /// The playlists, in tab order.
    pub playlists: Vec<StoredPlaylist>,
    /// The queue, front first.
    pub queue: Vec<StoredItem<Arc<Track>>>,
    /// The player's state, if it was ever stored.
    pub state: Option<State<Arc<Track>>>,
}

/// A playlist as stored.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StoredPlaylist {
    /// Its id.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// The source of the query that fills it, for an autoplaylist.
    pub query: Option<String>,
    /// Its entries, in order.
    pub entries: Vec<StoredEntry>,
}

/// An entry as stored: its id, and its track whether or not the file is there now.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StoredEntry {
    /// Its id.
    pub id: u64,
    /// Its track, with the tags it had when the file was last read.
    pub track: Arc<Track>,
}

fn row(id: u64) -> rusqlite::Result<i64> {
    i64::try_from(id).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn identifier(id: i64) -> rusqlite::Result<u64> {
    u64::try_from(id).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

/// Writes `edit` in one transaction. For a play, returns the row of its track, which the caller
/// passes to [`Store::played`] to show it. An error means that nothing was written.
pub(crate) fn apply(store: &mut Store, edit: &Edit) -> rusqlite::Result<Option<i64>> {
    let mut played = None;
    let transaction = store.connection.transaction()?;
    match edit {
        Edit::CreatePlaylist { id, name } => {
            transaction.execute(
                "INSERT INTO playlist (id, name, position) \
                 VALUES (?1, ?2, (SELECT COALESCE(MAX(position) + 1, 0) FROM playlist))",
                params![row(*id)?, name],
            )?;
        }
        Edit::RenamePlaylist { playlist, name } => {
            transaction.execute(
                "UPDATE playlist SET name = ?1 WHERE id = ?2",
                params![name, row(*playlist)?],
            )?;
        }
        Edit::DeletePlaylist { playlist } => {
            transaction.execute("DELETE FROM playlist WHERE id = ?1", [row(*playlist)?])?;
        }
        Edit::MovePlaylistBefore { playlist, before } => {
            move_playlist_before(&transaction, row(*playlist)?, before.map(row).transpose()?)?;
        }
        Edit::Insert {
            playlist,
            before,
            entries,
        } => {
            let before = before.map(row).transpose()?;
            insert(&transaction, &store.moves, row(*playlist)?, before, entries)?;
        }
        Edit::Remove { playlist, entries } => {
            let mut delete = transaction
                .prepare("DELETE FROM playlist_entry WHERE id = ?1 AND playlist_id = ?2")?;
            for entry in entries {
                delete.execute(params![row(*entry)?, row(*playlist)?])?;
            }
        }
        Edit::MoveBefore {
            playlist,
            entry,
            before,
        } => move_before(
            &transaction,
            row(*playlist)?,
            row(*entry)?,
            before.map(row).transpose()?,
        )?,
        Edit::SetQuery { playlist, query } => {
            transaction.execute(
                "UPDATE playlist SET query = ?1 WHERE id = ?2",
                params![query, row(*playlist)?],
            )?;
        }
        Edit::Reorder { playlist, entries } => {
            let mut update = transaction.prepare(
                "UPDATE playlist_entry SET position = ?1 WHERE id = ?2 AND playlist_id = ?3",
            )?;
            for (position, entry) in entries.iter().enumerate() {
                update.execute(params![
                    i64::try_from(position).unwrap_or(i64::MAX),
                    row(*entry)?,
                    row(*playlist)?
                ])?;
            }
        }
        Edit::SetQueue(items) => {
            transaction.execute("DELETE FROM queue", [])?;
            let mut insert = transaction
                .prepare("INSERT INTO queue (position, entry_id, track_id) VALUES (?1, ?2, ?3)")?;
            for (position, item) in items.iter().enumerate() {
                let (entry, track) = columns(&transaction, &store.moves, item)?;
                insert.execute(params![
                    i64::try_from(position).unwrap_or(i64::MAX),
                    entry,
                    track
                ])?;
            }
        }
        Edit::SetState(state) => set_state(&transaction, &store.moves, state)?,
        Edit::SetPlaying(path) => {
            let path = path.as_deref().map(|path| {
                reconnect::moved_to(&transaction, &store.moves, path)
                    .map(|to| to.unwrap_or(path).to_owned())
            });
            store.playing = path.transpose()?;
        }
        Edit::AddPlay { path, began } => {
            let path = reconnect::moved_to(&transaction, &store.moves, path)?.unwrap_or(path);
            let track = track_row(&transaction, path)?;
            plays::record(&transaction, track, *began)?;
            played = Some(track);
        }
    }
    transaction.commit()?;
    Ok(played)
}

fn insert(
    transaction: &Transaction<'_>,
    moves: &Moves,
    playlist: i64,
    before: Option<i64>,
    entries: &[(u64, PathBuf)],
) -> rusqlite::Result<()> {
    let target: Option<i64> = before
        .map(|before| {
            transaction
                .query_row(
                    "SELECT position FROM playlist_entry WHERE id = ?1 AND playlist_id = ?2",
                    [before, playlist],
                    |row| row.get(0),
                )
                .optional()
        })
        .transpose()?
        .flatten();
    let first: i64 = match target {
        Some(target) => {
            let count = i64::try_from(entries.len()).unwrap_or(i64::MAX);
            transaction.execute(
                "UPDATE playlist_entry SET position = position + ?3 \
                 WHERE playlist_id = ?1 AND position >= ?2",
                [playlist, target, count],
            )?;
            target
        }
        None => transaction.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_entry WHERE playlist_id = ?1",
            [playlist],
            |row| row.get(0),
        )?,
    };
    let mut insert = transaction.prepare(
        "INSERT INTO playlist_entry (id, playlist_id, position, track_id) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (offset, (id, path)) in entries.iter().enumerate() {
        let track = current_row(transaction, moves, path)?;
        let position = first.saturating_add(i64::try_from(offset).unwrap_or(i64::MAX));
        insert.execute(params![row(*id)?, playlist, position, track])?;
    }
    Ok(())
}

/// The row for the file that was at `path` when it was asked for, which may have moved since.
fn current_row(transaction: &Transaction<'_>, moves: &Moves, path: &Path) -> rusqlite::Result<i64> {
    let path = reconnect::moved_to(transaction, moves, path)?.unwrap_or(path);
    track_row(transaction, path)
}

/// The entry and track columns for `item`: one of the two.
fn columns(
    transaction: &Transaction<'_>,
    moves: &Moves,
    item: &StoredItem<PathBuf>,
) -> rusqlite::Result<(Option<i64>, Option<i64>)> {
    Ok(match item {
        StoredItem::Entry(entry) => (Some(row(*entry)?), None),
        StoredItem::Track(path) => (None, Some(current_row(transaction, moves, path)?)),
    })
}

/// The row for the file at `path`; a file the library has never seen gets a row marked missing,
/// which a scan fills in if the file turns out to exist.
pub(crate) fn track_row(transaction: &Transaction<'_>, path: &Path) -> rusqlite::Result<i64> {
    let bytes = path.as_os_str().as_bytes();
    if let Some(id) = transaction
        .query_row("SELECT id FROM track WHERE path = ?1", [bytes], |row| {
            row.get(0)
        })
        .optional()?
    {
        return Ok(id);
    }
    transaction.execute(
        "INSERT INTO track (path, size, mtime_ns, missing) VALUES (?1, 0, 0, 1)",
        [bytes],
    )?;
    Ok(transaction.last_insert_rowid())
}

fn move_before(
    transaction: &Transaction<'_>,
    playlist: i64,
    entry: i64,
    before: Option<i64>,
) -> rusqlite::Result<()> {
    let target = match before {
        Some(before) => transaction.query_row(
            "SELECT position FROM playlist_entry WHERE id = ?1 AND playlist_id = ?2",
            [before, playlist],
            |row| row.get::<_, i64>(0),
        )?,
        None => transaction.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_entry WHERE playlist_id = ?1",
            [playlist],
            |row| row.get(0),
        )?,
    };
    transaction.execute(
        "UPDATE playlist_entry SET position = position + 1 \
         WHERE playlist_id = ?1 AND position >= ?2",
        [playlist, target],
    )?;
    transaction.execute(
        "UPDATE playlist_entry SET position = ?1 WHERE id = ?2 AND playlist_id = ?3",
        [target, entry, playlist],
    )?;
    Ok(())
}

fn move_playlist_before(
    transaction: &Transaction<'_>,
    playlist: i64,
    before: Option<i64>,
) -> rusqlite::Result<()> {
    let target = match before {
        Some(before) => transaction.query_row(
            "SELECT position FROM playlist WHERE id = ?1",
            [before],
            |row| row.get::<_, i64>(0),
        )?,
        None => transaction.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist",
            [],
            |row| row.get(0),
        )?,
    };
    transaction.execute(
        "UPDATE playlist SET position = position + 1 WHERE position >= ?1",
        [target],
    )?;
    transaction.execute(
        "UPDATE playlist SET position = ?1 WHERE id = ?2",
        [target, playlist],
    )?;
    Ok(())
}

fn set_state(
    transaction: &Transaction<'_>,
    moves: &Moves,
    state: &State<PathBuf>,
) -> rusqlite::Result<()> {
    let position_ns = state.resume.as_ref().map_or(0, |resume| {
        i64::try_from(resume.position.as_nanos()).unwrap_or(i64::MAX)
    });
    let (entry, track) = state
        .resume
        .as_ref()
        .map(|resume| columns(transaction, moves, &resume.item))
        .transpose()?
        .unwrap_or_default();
    transaction.execute(
        "INSERT OR REPLACE INTO player_state \
         (id, active_playlist, current_entry, position_ns, playback_order, volume, replay_gain, \
          current_track, order_entry) \
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            state.active.map(row).transpose()?,
            entry,
            position_ns,
            state.order.name(),
            f64::from(state.volume.linear()),
            state.replay_gain.name(),
            track,
            state.cursor.map(row).transpose()?,
        ],
    )?;
    Ok(())
}

/// Everything stored. A track is the catalog's own `Arc` when its file is present, so a
/// playlist costs no second copy of it.
pub(crate) fn load(store: &mut Store) -> rusqlite::Result<Session> {
    let mut tracks = Tracks::default();
    let mut playlists = Vec::new();
    let mut at: HashMap<i64, usize> = HashMap::new();
    {
        let mut statement = store
            .connection
            .prepare("SELECT id, name, query FROM playlist ORDER BY position, id")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for found in rows {
            let (id, name, query) = found?;
            at.insert(id, playlists.len());
            playlists.push(StoredPlaylist {
                id: identifier(id)?,
                name,
                query,
                entries: Vec::new(),
            });
        }
    }
    let entries: Vec<(i64, i64, i64)> = {
        let mut statement = store.connection.prepare(
            "SELECT id, playlist_id, track_id FROM playlist_entry ORDER BY playlist_id, position, id",
        )?;
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, playlist, track_id) in entries {
        let track = tracks.get(store, track_id)?;
        if let Some(list) = at
            .get(&playlist)
            .and_then(|index| playlists.get_mut(*index))
        {
            list.entries.push(StoredEntry {
                id: identifier(id)?,
                track,
            });
        }
    }

    let stored: Vec<(Option<i64>, Option<i64>)> = {
        let mut statement = store
            .connection
            .prepare("SELECT entry_id, track_id FROM queue ORDER BY position")?;
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut queue = Vec::with_capacity(stored.len());
    for (entry, track) in stored {
        queue.extend(tracks.item(store, entry, track)?);
    }
    let state = load_state(store, &mut tracks)?;
    Ok(Session {
        playlists,
        queue,
        state,
    })
}

/// The tracks a load has looked up, so that each is read once.
#[derive(Default)]
struct Tracks(HashMap<i64, Arc<Track>>);

impl Tracks {
    fn get(&mut self, store: &mut Store, id: i64) -> rusqlite::Result<Arc<Track>> {
        if let Some(track) = self.0.get(&id) {
            return Ok(Arc::clone(track));
        }
        let track = store
            .track(id)?
            .unwrap_or_else(|| Arc::new(Track::new(aeri_core::Source::File(PathBuf::new()))));
        self.0.insert(id, Arc::clone(&track));
        Ok(track)
    }

    /// What the two columns name, if they name anything.
    fn item(
        &mut self,
        store: &mut Store,
        entry: Option<i64>,
        track: Option<i64>,
    ) -> rusqlite::Result<Option<StoredItem<Arc<Track>>>> {
        Ok(match (entry, track) {
            (Some(entry), _) => Some(StoredItem::Entry(identifier(entry)?)),
            (None, Some(track)) => Some(StoredItem::Track(self.get(store, track)?)),
            (None, None) => None,
        })
    }
}

fn load_state(
    store: &mut Store,
    tracks: &mut Tracks,
) -> rusqlite::Result<Option<State<Arc<Track>>>> {
    let found = store
        .connection
        .query_row(
            "SELECT active_playlist, current_entry, position_ns, playback_order, volume, replay_gain, \
             current_track, order_entry FROM player_state WHERE id = 1",
            [],
            |row| {
                let entry: Option<i64> = row.get(1)?;
                let position_ns: i64 = row.get(2)?;
                let order: String = row.get(3)?;
                let volume: f64 = row.get(4)?;
                let gain: String = row.get(5)?;
                let state = State {
                    active: row.get::<_, Option<i64>>(0)?.map(identifier).transpose()?,
                    cursor: row.get::<_, Option<i64>>(7)?.map(identifier).transpose()?,
                    resume: None,
                    order: PlaybackOrder::from_name(&order).unwrap_or_default(),
                    #[expect(clippy::cast_possible_truncation, reason = "a volume was stored from an f32")]
                    volume: Volume::from_linear(volume as f32).unwrap_or(Volume::UNITY),
                    replay_gain: ReplayGainMode::from_name(&gain).unwrap_or_default(),
                };
                let position = Duration::from_nanos(u64::try_from(position_ns).unwrap_or(0));
                Ok((state, entry, row.get::<_, Option<i64>>(6)?, position))
            },
        )
        .optional()?;
    let Some((mut state, entry, track, position)) = found else {
        return Ok(None);
    };
    state.resume = tracks
        .item(store, entry, track)?
        .map(|item| Resume { item, position });
    Ok(Some(state))
}

#[cfg(test)]
mod tests;
