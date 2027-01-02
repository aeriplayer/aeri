//! The player thread: the one owner of the sequence and of the engine.
//!
//! One inbox carries commands, engine events and shutdown. Every track handed to the engine is a
//! fresh `Arc`, an offer, and each engine event is matched to its offer by `Arc::ptr_eq`: an event
//! that matches no outstanding offer is from before the last `play`, and is ignored. After every edit
//! or event that can change what plays next, the slot is compared with the sequence and refilled
//! only when they differ. A track that fails is skipped; after as many failures in a row as the
//! playlist has entries, the player stops and reports the error.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aeri_core::{
    Job, JobId, Moves, PlaybackState, ReplayGainMode, Source, Track, Transport, Volume,
};
use aeri_engine::{Device, Devices, Engine, EngineError, EngineEvent, Next, Transition};
use aeri_library::{Edit, Library, LibraryEvent, Snapshot};
use aeri_script::{Query, SortKey};
use tokio::sync::{mpsc, watch};

use crate::album;
use crate::block_on::block_on;
use crate::error::{PlayerError, SequenceError};
use crate::ids::{EntryId, Item, PlaylistId, Position, QueueId, Queued, Upcoming};
use crate::message::{Command, Message, Open, PlaylistCommand, Reply};
use crate::persist::{self, Kept, Restored};
use crate::player::Modes;
use crate::playlist::Fill;
use crate::plays;
use crate::searcher::{Found, Request, Searcher};
use crate::sequence::{Dropped, Sequence, newest_of};
use crate::state::{PlayerState, ResumePoint, Seek};
use crate::volume::step_volume;

/// The most slot offers kept while the engine has not said what became of them. One older
/// than that could be in flight only if this thread were that many messages behind.
const UNREPORTED_OFFERS: usize = 16;

/// A track handed to the engine. The engine is given a fresh `Arc`, so an event that names it
/// names this offer and no other, however often the same entry is offered.
#[derive(Debug)]
struct Offer {
    item: Item,
    /// Where the order was once the item had been taken, moved back if that entry is removed.
    /// It is not yet known in the slot.
    place: Option<EntryId>,
    /// The place in the queue the item comes from.
    queued: Option<Place>,
    track: Arc<Track>,
    /// Whether the slot could not open it, so the engine plays on with the track before.
    unopened: bool,
}

/// The place in the queue an offer comes from. It has left the sequence's queue once the engine
/// takes the offer, and returns to it if playback stops before the track is heard.
#[derive(Debug, Clone, Copy)]
struct Place {
    id: QueueId,
    /// Taken out of the queue by the user, so it does not return.
    removed: bool,
}

impl From<QueueId> for Place {
    fn from(id: QueueId) -> Self {
        Self { id, removed: false }
    }
}

/// How the first track of a start relates to the order and the queue.
#[derive(Debug, Clone, Copy)]
enum First {
    /// The sequence's own choice: it leaves the queue, or moves the order to it.
    Take,
    /// The user's choice: the order moves to it, and the queue stays.
    Jump,
    /// Carrying on from a resume point: neither moves.
    Resume,
}

/// Which way a start goes on after a file that cannot be opened.
#[derive(Debug, Clone, Copy)]
enum Toward {
    Next,
    Previous,
}

impl Toward {
    /// What a skip this way goes to.
    fn pick(self, sequence: &Sequence) -> Option<Upcoming> {
        match self {
            Self::Next => sequence.peek_skip_next(),
            Self::Previous => sequence.peek_previous(),
        }
    }
}

/// What to do once an autoplaylist has been filled: answer the caller that asked for it.
type Filled = Box<dyn FnOnce() + Send>;

/// The `watch` channels the player thread publishes on.
pub(crate) struct Publishers {
    pub(crate) state: watch::Sender<PlayerState>,
    /// The running jobs, in the order they started. This is the list itself, not a copy.
    pub(crate) jobs: watch::Sender<Arc<[Job]>>,
}

pub(crate) struct Actor {
    sequence: Sequence,
    engine: Engine,
    engine_state: watch::Receiver<PlaybackState>,
    publishers: Publishers,
    volume: Volume,
    replay_gain: ReplayGainMode,
    /// Offered to the engine's slot, with no report yet of what became of them.
    offers: VecDeque<Offer>,
    /// What the engine's slot holds and how it comes in, as far as this thread knows.
    in_slot: Option<(Upcoming, Transition)>,
    /// What the order has moved past since the track heard, and nobody has heard: taken from
    /// the slot by the engine, or passed over because it could not be opened. First first.
    ahead: VecDeque<Offer>,
    /// What is being heard.
    playing: Option<Offer>,
    /// Failures since a track last played.
    failures: usize,
    /// Everything the player keeps across restarts goes to the library as edits.
    library: Library,
    /// The edits of the command or event at hand, sent together before anyone is answered.
    outbox: Vec<Edit>,
    /// The files that moved, for tracks read before they did.
    moves: Moves,
    /// Where `play` starts, after a restore or an output failure.
    resume: Option<ResumePoint>,
    /// The queue as the library has it.
    stored_queue: Vec<Queued>,
    /// The rest of the state as the library has it, apart from how far into the track.
    stored: Option<Kept>,
    /// The file the library was last told is playing.
    stored_playing: Option<PathBuf>,
    /// Runs the queries of autoplaylists, off this thread.
    searcher: Searcher,
    /// The newest search asked for of each autoplaylist, until its answer is applied. An answer
    /// for any other version is out of date and ignored.
    searching: HashMap<PlaylistId, u64>,
    next_version: u64,
    /// The number the next open asked for gets.
    next_turn: u64,
    /// The number of the latest asked for of the opens done.
    opened_turn: u64,
    /// The library has told of a move and not yet of the snapshot that has it, so a search can
    /// still find the old paths.
    move_unpublished: bool,
    /// Callers waiting for their autoplaylist to be filled.
    waiting: HashMap<PlaylistId, Vec<Filled>>,
}

/// An error and its causes, innermost last: what a log line should say, since the file name
/// and the reason are in the sources, not in the top-level message.
/// The playlist that opened files replace the contents of.
const OPENED: &str = "play";

fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn fresh(track: &Track) -> Arc<Track> {
    Arc::new(track.clone())
}

/// `track` at its new path, if its file moved.
fn relocated(moves: &Moves, track: &Track, snapshot: &Snapshot) -> Option<Arc<Track>> {
    let to = moves.get(track.source.file()?)?;
    Some(snapshot.get(to).cloned().unwrap_or_else(|| {
        let mut at_new_path = track.clone();
        at_new_path.source = Source::File(to.to_owned());
        Arc::new(at_new_path)
    }))
}

impl Actor {
    pub(crate) fn new(
        restored: Restored,
        engine: Engine,
        publishers: Publishers,
        library: Library,
        searcher: Searcher,
    ) -> Self {
        let Restored {
            sequence,
            volume,
            replay_gain,
            resume,
        } = restored;
        let engine_state = engine.subscribe();
        let stored_queue = sequence.queue().collect();
        let stored = Some(Kept {
            active: sequence.active(),
            cursor: sequence.cursor(),
            resume: resume.clone(),
            order: sequence.order(),
            volume,
            replay_gain,
        });
        Self {
            library,
            outbox: Vec::new(),
            moves: Moves::default(),
            searcher,
            searching: HashMap::new(),
            next_version: 0,
            next_turn: 0,
            opened_turn: 0,
            move_unpublished: false,
            waiting: HashMap::new(),
            resume,
            stored_queue,
            stored_playing: None,
            stored,
            sequence,
            engine,
            engine_state,
            publishers,
            volume,
            replay_gain,
            offers: VecDeque::new(),
            in_slot: None,
            ahead: VecDeque::new(),
            playing: None,
            failures: 0,
        }
    }

    /// Runs until shutdown. Dropping `self` then drops the engine, which joins its thread.
    pub(crate) fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Message>) {
        self.refresh_all();
        self.publish();
        self.flush();
        while let Some(message) = inbox.blocking_recv() {
            match message {
                Message::Command(command) => self.handle(command),
                Message::Engine(event) => {
                    self.on_event(event);
                    self.publish();
                }
                Message::Library(event) => self.on_library(event),
                Message::JobRunning(job) => self.job_running(job),
                Message::JobAdvanced(id) => self.job_advanced(id),
                Message::JobEnded(id) => self.job_ended(id),
                Message::Searched(found) => self.searched(found),
                Message::Fades { fade, crossfade } => self.set_fades(fade, crossfade),
                Message::OutputDevice(device) => self.set_device(device),
                Message::Shutdown => {
                    self.save_position(None);
                    self.count_what_is_playing(&mut inbox);
                    break;
                }
            }
            self.flush();
        }
        self.flush();
    }

    /// Hands the engine the fade and the crossfade of the settings.
    fn set_fades(&self, fade: Duration, crossfade: Duration) {
        let set = block_on(async {
            self.engine.set_fade(fade).await?;
            self.engine.set_crossfade(crossfade).await
        });
        if let Err(error) = set {
            tracing::warn!(%error, "cannot change the fades");
        }
    }

    /// Hands the engine the output device of the settings.
    fn set_device(&self, device: Option<Device>) {
        if let Err(error) = block_on(self.engine.set_device(device)) {
            tracing::warn!(%error, "cannot change the output device");
        }
    }

    /// Answers with the engine's watch of the output devices, which this may start.
    fn output_devices(&mut self, reply: Reply<watch::Receiver<Devices>>) {
        let devices = block_on(self.engine.devices()).map_err(Into::into);
        self.answer(reply, devices);
    }

    /// Stops the engine and counts what it says it was playing: it says so before it answers
    /// the stop, and nothing reads the inbox after this.
    fn count_what_is_playing(&mut self, inbox: &mut mpsc::UnboundedReceiver<Message>) {
        if let Err(error) = block_on(self.engine.stop()) {
            tracing::warn!(%error, "cannot stop; the play under way is not counted");
        }
        while let Ok(message) = inbox.try_recv() {
            if let Message::Engine(EngineEvent::Heard {
                track,
                heard,
                began,
            }) = message
            {
                self.heard(&track, heard, began);
            }
        }
    }

    pub(crate) fn snapshot(
        sequence: &Sequence,
        playing: Option<Item>,
        resume: Option<ResumePoint>,
        volume: Volume,
        replay_gain: ReplayGainMode,
    ) -> PlayerState {
        PlayerState {
            playlists: sequence.playlists().iter().map(Arc::clone).collect(),
            active: sequence.active(),
            current: playing,
            resume,
            queue: sequence.queue().collect(),
            order: sequence.order(),
            stop_after_current: sequence.stop_after_current(),
            volume,
            replay_gain,
        }
    }

    fn publish(&mut self) {
        self.publishers.state.send_replace(Self::snapshot(
            &self.sequence,
            self.playing.as_ref().map(|offer| offer.item.clone()),
            self.resume.clone(),
            self.volume,
            self.replay_gain,
        ));
        self.persist();
    }

    // ---- what is kept ----

    /// Notes one change for the library, which [`flush`](Self::flush) sends.
    fn send(&mut self, edit: Edit) {
        self.outbox.push(edit);
    }

    /// Sends the changes noted since the last time, as one action's; the player never waits for
    /// them.
    fn flush(&mut self) {
        if !self.outbox.is_empty()
            && self
                .library
                .edits(std::mem::take(&mut self.outbox))
                .is_err()
        {
            tracing::debug!("the library had stopped; a change was not stored");
        }
    }

    /// The state to keep: the playing entry and how far in, or else where a restore left off.
    fn kept(&self, at: Option<Duration>) -> Kept {
        let resume = self
            .playing
            .as_ref()
            .map_or_else(
                || self.resume.clone(),
                |offer| {
                    Some(ResumePoint {
                        item: offer.item.clone(),
                        at: at.unwrap_or_else(|| self.offset()),
                    })
                },
            )
            .filter(|resume| self.track_at(&resume.item).is_some());
        Kept {
            active: self.sequence.active(),
            cursor: self.heard_place(),
            resume,
            order: self.sequence.order(),
            volume: self.volume,
            replay_gain: self.replay_gain,
        }
    }

    /// The queued items ahead of the track heard, first to play first. An entry or a place
    /// removed since is not one.
    fn unheard(&self) -> impl DoubleEndedIterator<Item = Queued> + '_ {
        self.ahead
            .iter()
            .filter(|offer| self.track_at(&offer.item).is_some())
            .filter_map(|offer| {
                Some(Queued {
                    id: offer.queued.filter(|place| !place.removed)?.id,
                    item: offer.item.clone(),
                })
            })
    }

    /// Where the order is for what is being heard. What is ahead of it does not yet count.
    fn heard_place(&self) -> Option<EntryId> {
        match &self.playing {
            Some(offer) if !self.ahead.is_empty() => offer.place,
            _ => self.sequence.cursor(),
        }
    }

    fn offset(&self) -> Duration {
        match &*self.engine_state.borrow() {
            PlaybackState::Active { position, .. } => *position,
            _ => Duration::ZERO,
        }
    }

    /// Stores the queue and the state when they have changed. How far into the track is not a
    /// change: it is stored by [`save_position`](Self::save_position), on pause, seek and exit.
    fn persist(&mut self) {
        for (gone, before) in self.sequence.take_removed() {
            for offer in self.playing.iter_mut().chain(&mut self.ahead) {
                if offer.place == Some(gone) {
                    offer.place = before;
                }
            }
        }
        // What is only decoded has left the queue, but has not been heard.
        let queue: Vec<Queued> = self.unheard().chain(self.sequence.queue()).collect();
        if queue != self.stored_queue {
            self.send(persist::queue(&queue));
            self.stored_queue = queue;
        }
        // The offer's own track, which is there when the entry is not. The library follows
        // it when its file moves.
        let playing = self
            .playing
            .as_ref()
            .and_then(|offer| offer.track.source.file());
        if playing != self.stored_playing.as_deref() {
            let playing = playing.map(Path::to_owned);
            self.send(persist::playing(playing.as_deref()));
            self.stored_playing = playing;
        }
        let kept = self.kept(None);
        if self
            .stored
            .as_ref()
            .is_none_or(|stored| stored.differs_apart_from_the_offset(&kept))
        {
            self.send(kept.edit());
            self.stored = Some(kept);
        }
    }

    /// Stores how far into the track playback is, at `at` when the engine has not caught up.
    fn save_position(&mut self, at: Option<Duration>) {
        let kept = self.kept(at);
        self.send(kept.edit());
        self.stored = Some(kept);
    }

    /// Forgets a resume point whose entry is no longer there.
    fn prune_resume(&mut self) {
        if self
            .resume
            .as_ref()
            .is_some_and(|resume| self.track_at(&resume.item).is_none())
        {
            self.resume = None;
        }
    }

    // ---- commands ----

    /// Publishes the state and then answers, so a caller that has its answer reads a state
    /// that already includes the command.
    fn answer<T>(&mut self, reply: Reply<T>, result: Result<T, PlayerError>) {
        self.publish();
        // So that what the caller asks of the library next comes after it.
        self.flush();
        if reply.send(result).is_err() {
            tracing::debug!("a caller stopped waiting for its reply");
        }
    }

    /// Applies an edit to the sequence, then refills the slot, which the edit may have changed.
    fn edited<T>(
        &mut self,
        reply: Reply<T>,
        edit: impl FnOnce(&mut Sequence) -> Result<T, SequenceError>,
    ) {
        let result = edit(&mut self.sequence).map_err(PlayerError::from);
        self.prune_resume();
        self.refill();
        self.answer(reply, result);
    }

    fn create_playlist(&mut self, name: &str, reply: Reply<PlaylistId>) {
        let id = self.sequence.create_playlist(name.to_owned());
        self.send(persist::create_playlist(id, name));
        self.answer(reply, Ok(id));
    }

    fn rename_playlist(&mut self, playlist: PlaylistId, name: &str, reply: Reply<()>) {
        let result = self.sequence.rename_playlist(playlist, name.to_owned());
        if result.is_ok() {
            self.send(persist::rename_playlist(playlist, name));
        }
        self.answer(reply, result.map_err(PlayerError::from));
    }

    fn delete_playlist(&mut self, playlist: PlaylistId, reply: Reply<()>) {
        let result = self.sequence.delete_playlist(playlist);
        if result.is_ok() {
            self.send(persist::delete_playlist(playlist));
            self.searching.remove(&playlist);
        }
        self.prune_resume();
        self.refill();
        self.answer(reply, result.map_err(PlayerError::from));
        for done in self.waiting.remove(&playlist).unwrap_or_default() {
            done();
        }
    }

    fn move_playlist_before(
        &mut self,
        playlist: PlaylistId,
        before: Option<PlaylistId>,
        reply: Reply<()>,
    ) {
        let result = self.sequence.move_playlist_before(playlist, before);
        if result.is_ok() {
            self.send(persist::move_playlist_before(playlist, before));
        }
        self.answer(reply, result.map_err(PlayerError::from));
    }

    /// Refuses a hand edit of an autoplaylist's entries.
    fn manual(&self, playlist: PlaylistId) -> Result<(), PlayerError> {
        if self
            .sequence
            .playlist(playlist)
            .is_some_and(|list| list.is_autoplaylist())
        {
            return Err(PlayerError::ReadOnly(playlist));
        }
        Ok(())
    }

    fn create_autoplaylist(&mut self, name: &str, query: Query, reply: Reply<PlaylistId>) {
        let id = self.sequence.create_playlist(name.to_owned());
        self.send(persist::create_playlist(id, name));
        self.fill(id, query);
        self.publish();
        self.reply_when_filled(id, reply, id);
    }

    fn set_query(&mut self, playlist: PlaylistId, query: Query, reply: Reply<()>) {
        match self.sequence.playlist(playlist) {
            None => self.answer(reply, Err(SequenceError::UnknownPlaylist(playlist).into())),
            Some(list) if !list.is_autoplaylist() => {
                self.answer(reply, Err(PlayerError::NotAnAutoplaylist(playlist)));
            }
            Some(_) => {
                self.fill(playlist, query);
                self.publish();
                self.reply_when_filled(playlist, reply, ());
            }
        }
    }

    /// Makes `playlist` an autoplaylist of `query`, stores that, and asks for its entries.
    fn fill(&mut self, playlist: PlaylistId, query: Query) {
        self.send(persist::set_query(playlist, Some(&query)));
        if self
            .sequence
            .set_fill(playlist, Some(Fill::Query(query)))
            .is_ok()
        {
            self.search(playlist);
        }
    }

    /// Answers `reply` with `value` once the search asked for is applied, or at once when none is
    /// under way.
    fn reply_when_filled<T: Send + 'static>(
        &mut self,
        playlist: PlaylistId,
        reply: Reply<T>,
        value: T,
    ) {
        self.flush();
        let send = move || {
            if reply.send(Ok(value)).is_err() {
                tracing::debug!("a caller stopped waiting for its reply");
            }
        };
        if self.searching.contains_key(&playlist) {
            self.waiting
                .entry(playlist)
                .or_default()
                .push(Box::new(send));
        } else {
            send();
        }
    }

    fn on_library(&mut self, event: LibraryEvent) {
        match event {
            LibraryEvent::Changed => {
                self.move_unpublished = false;
                self.follow_library();
                self.refresh_all();
            }
            LibraryEvent::Moved(moved) => self.moved(moved),
            LibraryEvent::JobRunning(job) => self.job_running(job),
            LibraryEvent::JobEnded(id) => self.job_ended(id),
            _ => tracing::debug!("ignoring a library event this player does not know"),
        }
    }

    /// Lists `job`, in place of what was listed of it before.
    fn job_running(&self, job: Job) {
        self.publishers.jobs.send_modify(|jobs| {
            let mut list = jobs.to_vec();
            match list.iter_mut().find(|listed| listed.id == job.id) {
                Some(listed) => *listed = job,
                None => list.push(job),
            }
            *jobs = list.into();
        });
    }

    /// Counted here, so that the threads doing the job share no count.
    fn job_advanced(&self, id: JobId) {
        self.publishers.jobs.send_modify(|jobs| {
            let mut list = jobs.to_vec();
            if let Some(job) = list.iter_mut().find(|listed| listed.id == id) {
                job.done = job.done.saturating_add(1);
            }
            *jobs = list.into();
        });
    }

    fn job_ended(&self, id: JobId) {
        self.publishers.jobs.send_modify(|jobs| {
            *jobs = jobs.iter().filter(|job| job.id != id).cloned().collect();
        });
    }

    /// Follows tracks to where their files are now. No search is answered until the change that
    /// follows, which runs every query again.
    fn moved(&mut self, moved: Vec<(PathBuf, PathBuf)>) {
        for (from, to) in moved {
            self.moves.add(from, to);
        }
        self.move_unpublished = true;
        let snapshot = Arc::clone(&self.library.snapshot().borrow());
        self.follow_moves(&snapshot);
        self.publish();
    }

    /// Gives the entries of moved files their new paths.
    fn follow_moves(&mut self, snapshot: &Snapshot) {
        let dropped = self
            .sequence
            .relocate(|track| relocated(&self.moves, track, snapshot));
        for Dropped {
            playlist,
            entry,
            kept,
        } in dropped
        {
            let gone = Item::Entry(Position { playlist, entry });
            let kept = Item::Entry(Position {
                playlist,
                entry: kept,
            });
            let resume = self.resume.as_mut().map(|resume| &mut resume.item);
            let offered = self
                .playing
                .iter_mut()
                .chain(&mut self.ahead)
                .chain(&mut self.offers);
            for item in resume
                .into_iter()
                .chain(offered.map(|offer| &mut offer.item))
            {
                if *item == gone {
                    *item = kept.clone();
                }
            }
            for offer in self.playing.iter_mut().chain(&mut self.ahead) {
                if offer.place == Some(entry) {
                    offer.place = kept.entry().map(|position| position.entry);
                }
            }
            self.send(persist::remove(playlist, &[entry]));
        }
        // Taken out while the tracks are changed, which borrows all of `self`.
        let moves = std::mem::take(&mut self.moves);
        self.retrack(|track| relocated(&moves, track, snapshot));
        self.moves = moves;
        // The slot may hold a track by its old path, which can no longer be opened. A dropped
        // entry there needs nothing: the refill takes it out.
        let stale = self.in_slot.as_ref().is_some_and(|(next, _)| {
            self.track_at(&next.item).is_some_and(|track| {
                let offered = self.offers.iter().rev().find(|o| o.item == next.item);
                offered.is_some_and(|offer| offer.track.source != track.source)
            })
        });
        if stale {
            self.in_slot = None;
        }
        self.refill();
    }

    /// Gives ordinary playlists the tracks as the library has them now.
    fn follow_library(&mut self) {
        let snapshot = Arc::clone(&self.library.snapshot().borrow());
        // A new file where a moved one was is its own track.
        self.moves.forget(|path| snapshot.get(path).is_some());
        self.follow_moves(&snapshot);
        let newest = |path: &Path| snapshot.get(path).cloned();
        let entries = self.sequence.follow(newest);
        if self.retrack(|track| newest_of(track, newest)) || entries {
            // New tags can change whether the slot's track follows on.
            self.refill();
            self.publish();
        }
    }

    /// Gives every track held on its own, here and in the sequence, the one `newer` answers
    /// with for it. Says whether there was one.
    fn retrack(&mut self, newer: impl Fn(&Track) -> Option<Arc<Track>>) -> bool {
        let mut changed = self.sequence.retrack(&newer);
        let resume = self.resume.as_mut().map(|resume| &mut resume.item);
        let offered = self
            .playing
            .iter_mut()
            .chain(&mut self.ahead)
            .chain(&mut self.offers);
        for item in resume
            .into_iter()
            .chain(self.in_slot.as_mut().map(|(next, _)| &mut next.item))
            .chain(offered.map(|offer| &mut offer.item))
        {
            changed |= item.retrack(&newer);
        }
        changed
    }

    /// Asks every autoplaylist's query to be run again over the library as it is now.
    fn refresh_all(&mut self) {
        let lists: Vec<PlaylistId> = self
            .sequence
            .playlists()
            .iter()
            .filter(|list| matches!(list.fill(), Some(Fill::Query(_))))
            .map(|list| list.id())
            .collect();
        for playlist in lists {
            self.search(playlist);
        }
    }

    /// Sends an autoplaylist's query to the search thread with the library as it is now. A
    /// playlist whose query did not parse is left as it is.
    fn search(&mut self, playlist: PlaylistId) {
        let Some(Fill::Query(query)) = self
            .sequence
            .playlist(playlist)
            .and_then(|list| list.fill())
        else {
            return;
        };
        let version = self.next_version;
        let request = Request {
            playlist,
            version,
            query: query.clone(),
            snapshot: Arc::clone(&self.library.snapshot().borrow()),
        };
        if self.searcher.request(request) {
            self.next_version += 1;
            self.searching.insert(playlist, version);
        }
    }

    /// Applies what a search found, unless a newer one has been asked for since or a move is
    /// unpublished, and answers those waiting for the playlist.
    fn searched(&mut self, found: Found) {
        let Found {
            playlist,
            version,
            tracks,
        } = found;
        if self.move_unpublished || self.searching.get(&playlist) != Some(&version) {
            return;
        }
        self.searching.remove(&playlist);
        self.refresh(playlist, tracks);
        self.publish();
        // As in `answer`, for the callers that waited for this search.
        self.flush();
        for done in self.waiting.remove(&playlist).unwrap_or_default() {
            done();
        }
    }

    /// Makes an autoplaylist's entries `found`, storing the difference as ordinary edits.
    fn refresh(&mut self, playlist: PlaylistId, found: Vec<Arc<Track>>) {
        let Ok(change) = self.sequence.refresh(playlist, found) else {
            return;
        };
        if !change.removed.is_empty() {
            self.send(persist::remove(playlist, &change.removed));
        }
        if !change.added.is_empty() {
            self.send(persist::insert(
                playlist,
                None,
                &change.added,
                &change.tracks,
            ));
        }
        if let Some(order) = &change.order {
            self.send(persist::reorder(playlist, order));
        }
        self.prune_resume();
        self.refill();
    }

    fn insert(
        &mut self,
        to: PlaylistId,
        before: Option<EntryId>,
        tracks: Vec<Arc<Track>>,
        reply: Reply<Vec<EntryId>>,
    ) {
        if let Err(error) = self.manual(to) {
            return self.answer(reply, Err(error));
        }
        let tracks = self.current_versions(tracks);
        let kept = tracks.clone();
        // Stored as before the entry only while it is there, as the sequence places them.
        let before = before.filter(|&before| {
            self.sequence
                .playlist(to)
                .is_some_and(|list| list.contains(before))
        });
        let result = self.sequence.insert_before(to, before, tracks);
        if let Ok(ids) = &result {
            self.send(persist::insert(to, before, ids, &kept));
        }
        self.refill();
        self.answer(reply, result.map_err(PlayerError::from));
    }

    /// The library may have published since these tracks were read, and `follow_library` has
    /// then already run without them.
    fn current_versions(&self, tracks: Vec<Arc<Track>>) -> Vec<Arc<Track>> {
        let snapshot = Arc::clone(&self.library.snapshot().borrow());
        tracks
            .into_iter()
            .map(|track| {
                relocated(&self.moves, &track, &snapshot)
                    .or_else(|| newest_of(&track, |path| snapshot.get(path).cloned()))
                    .unwrap_or(track)
            })
            .collect()
    }

    fn remove(&mut self, from: PlaylistId, entries: &[EntryId], reply: Reply<()>) {
        if let Err(error) = self.manual(from) {
            return self.answer(reply, Err(error));
        }
        let result = self.sequence.remove(from, entries);
        if result.is_ok() {
            self.send(persist::remove(from, entries));
        }
        self.prune_resume();
        self.refill();
        self.answer(reply, result.map_err(PlayerError::from));
    }

    fn take_turn(&mut self, reply: tokio::sync::oneshot::Sender<u64>) {
        if reply.send(self.next_turn).is_err() {
            tracing::debug!("an open was given up before it had its turn");
        }
        self.next_turn += 1;
    }

    /// What [`Player::play_files`](crate::Player::play_files) asks: each step is the one a
    /// frontend's command for it would take.
    fn open(&mut self, open: Open) -> Result<(), PlayerError> {
        let Open {
            turn,
            modes,
            tracks,
        } = open;
        if tracks.is_empty() {
            return Err(PlayerError::NothingToPlay);
        }
        // Overtaken: reading its files took until after a later one was done.
        if turn < self.opened_turn {
            return Ok(());
        }
        let (playlist, entries) = self.opened()?;
        // Only now: an open that is refused overtakes none.
        self.opened_turn = turn;
        let Modes {
            order,
            volume,
            replay_gain,
        } = modes;
        if let Some(order) = order {
            self.sequence.set_order(order);
        }
        if let Some(volume) = volume {
            self.set_volume(volume)?;
        }
        if let Some(mode) = replay_gain {
            self.set_replay_gain(mode)?;
        }
        if !entries.is_empty() {
            self.sequence.remove(playlist, &entries)?;
            self.send(persist::remove(playlist, &entries));
            self.prune_resume();
        }
        let tracks = self.current_versions(tracks);
        let kept = tracks.clone();
        let added = self.sequence.insert_before(playlist, None, tracks)?;
        self.send(persist::insert(playlist, None, &added, &kept));
        self.sequence.set_active(playlist)?;
        // Should the first not start, the engine plays on, with nothing removed in its slot.
        self.refill();
        let first = added.first().copied().ok_or(PlayerError::NothingToPlay)?;
        self.begin(
            Position {
                playlist,
                entry: first,
            }
            .into(),
            true,
        )
    }

    /// The playlist that opened files go in, made when there is none, and what is in it.
    fn opened(&mut self) -> Result<(PlaylistId, Vec<EntryId>), PlayerError> {
        let found = self
            .sequence
            .playlists()
            .iter()
            .find(|list| list.name() == OPENED)
            .map(|list| {
                let entries = list.entries().iter().map(|entry| entry.id).collect();
                (list.id(), entries)
            });
        let Some((playlist, entries)) = found else {
            let playlist = self.sequence.create_playlist(OPENED.to_owned());
            self.send(persist::create_playlist(playlist, OPENED));
            return Ok((playlist, Vec::new()));
        };
        self.manual(playlist)?;
        Ok((playlist, entries))
    }

    fn enqueue_tracks(
        &mut self,
        tracks: Vec<Arc<Track>>,
        before: Option<QueueId>,
        reply: Reply<()>,
    ) {
        let tracks = self.current_versions(tracks);
        self.edited(reply, |sequence| {
            sequence.enqueue_tracks(tracks, before);
            Ok(())
        });
    }

    fn remove_queued(&mut self, places: Vec<QueueId>, reply: Reply<()>) {
        let places: HashSet<QueueId> = places.into_iter().collect();
        self.sequence.remove_queued(&places);
        // The engine may have taken one of them already, or still take it from the slot.
        let offers = self.offers.iter_mut().chain(&mut self.ahead);
        for place in offers.filter_map(|offer| offer.queued.as_mut()) {
            place.removed |= places.contains(&place.id);
        }
        self.refill();
        self.answer(reply, Ok(()));
    }

    fn move_queued(&mut self, places: Vec<QueueId>, before: Option<QueueId>, reply: Reply<()>) {
        let places: HashSet<QueueId> = places.into_iter().collect();
        self.sequence.move_queued(&places, before);
        self.refill();
        self.answer(reply, Ok(()));
    }

    fn move_before(
        &mut self,
        playlist: PlaylistId,
        entry: EntryId,
        before: Option<EntryId>,
        reply: Reply<()>,
    ) {
        if let Err(error) = self.manual(playlist) {
            return self.answer(reply, Err(error));
        }
        let result = self.sequence.move_before(playlist, entry, before);
        if result.is_ok() {
            self.send(persist::move_before(playlist, entry, before));
        }
        self.refill();
        self.answer(reply, result.map_err(PlayerError::from));
    }

    fn move_entries_before(
        &mut self,
        playlist: PlaylistId,
        entries: &[EntryId],
        before: Option<EntryId>,
        reply: Reply<()>,
    ) {
        if let Err(error) = self.manual(playlist) {
            return self.answer(reply, Err(error));
        }
        let result = self.sequence.move_entries_before(playlist, entries, before);
        if let Ok(order) = &result {
            self.send(persist::reorder(playlist, order));
        }
        self.refill();
        self.answer(reply, result.map(|_| ()).map_err(PlayerError::from));
    }

    fn sort(&mut self, playlist: PlaylistId, keys: &[SortKey], reply: Reply<()>) {
        if let Err(error) = self.manual(playlist) {
            return self.answer(reply, Err(error));
        }
        let result = self.sequence.sort(playlist, keys);
        if let Ok(order) = &result {
            self.send(persist::reorder(playlist, order));
        }
        self.refill();
        self.answer(reply, result.map(|_| ()).map_err(PlayerError::from));
    }

    /// The entries the order has moved past and nobody has heard, first first.
    fn unheard_entries(&self) -> Vec<Position> {
        self.ahead
            .iter()
            .filter(|offer| offer.queued.is_none())
            .filter_map(|offer| offer.item.entry())
            .collect()
    }

    /// The sequence as it is for what is being heard: what is ahead of it is still to come.
    /// `None` when nothing is.
    fn sequence_as_heard(&self) -> Option<Sequence> {
        let playing = self.playing.as_ref().filter(|_| !self.ahead.is_empty())?;
        let mut sequence = self.sequence.clone();
        sequence.return_to(playing.place, &self.unheard_entries());
        sequence.requeue(playing.item.clone(), self.unheard());
        Some(sequence)
    }

    /// Starts what `pick` names, counting from what is being heard. Nothing changes when it
    /// names nothing.
    fn skip(&mut self, toward: Toward) -> Result<(), PlayerError> {
        let as_heard = self.sequence_as_heard();
        let Some(target) = toward.pick(as_heard.as_ref().unwrap_or(&self.sequence)) else {
            return Ok(());
        };
        self.begin_at(target, First::Take, Duration::ZERO, toward)
    }

    /// Makes the sequence what [`sequence_as_heard`](Self::sequence_as_heard) says, for good:
    /// the engine will not go on to what was ahead.
    fn rewind_to_heard(&mut self) {
        if let Some(sequence) = self.sequence_as_heard() {
            self.sequence = sequence;
            self.ahead.clear();
        }
    }

    fn handle_playlist(&mut self, command: PlaylistCommand) {
        match command {
            PlaylistCommand::CreatePlaylist { name, reply } => self.create_playlist(&name, reply),
            PlaylistCommand::CreateAutoplaylist { name, query, reply } => {
                self.create_autoplaylist(&name, query, reply);
            }
            PlaylistCommand::SetQuery {
                playlist,
                query,
                reply,
            } => self.set_query(playlist, query, reply),
            PlaylistCommand::RenamePlaylist {
                playlist,
                name,
                reply,
            } => self.rename_playlist(playlist, &name, reply),
            PlaylistCommand::DeletePlaylist { playlist, reply } => {
                self.delete_playlist(playlist, reply);
            }
            PlaylistCommand::MovePlaylistBefore {
                playlist,
                before,
                reply,
            } => self.move_playlist_before(playlist, before, reply),
            PlaylistCommand::Insert {
                to,
                before,
                tracks,
                reply,
            } => self.insert(to, before, tracks, reply),
            PlaylistCommand::Remove {
                from,
                entries,
                reply,
            } => self.remove(from, &entries, reply),
            PlaylistCommand::MoveBefore {
                playlist,
                entry,
                before,
                reply,
            } => self.move_before(playlist, entry, before, reply),
            PlaylistCommand::MoveEntriesBefore {
                playlist,
                entries,
                before,
                reply,
            } => self.move_entries_before(playlist, &entries, before, reply),
            PlaylistCommand::Sort {
                playlist,
                keys,
                reply,
            } => self.sort(playlist, &keys, reply),
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Playlist(command) => self.handle_playlist(command),
            Command::SetActive { playlist, reply } => {
                self.edited(reply, |sequence| sequence.set_active(playlist));
            }
            Command::Enqueue {
                playlist,
                entries,
                before,
                reply,
            } => self.edited(reply, |sequence| {
                sequence.enqueue(playlist, &entries, before)
            }),
            Command::EnqueueTracks {
                tracks,
                before,
                reply,
            } => self.enqueue_tracks(tracks, before, reply),
            Command::RemoveQueued { places, reply } => self.remove_queued(places, reply),
            Command::MoveQueued {
                places,
                before,
                reply,
            } => self.move_queued(places, before, reply),
            Command::SetOrder { order, reply } => self.edited(reply, |sequence| {
                sequence.set_order(order);
                Ok(())
            }),
            Command::SetStopAfterCurrent { stop, reply } => self.edited(reply, |sequence| {
                sequence.set_stop_after_current(stop);
                Ok(())
            }),
            Command::OutputDevices(reply) => self.output_devices(reply),
            Command::TakeTurn(reply) => self.take_turn(reply),
            Command::Open(open, reply) => {
                let result = self.open(open);
                self.answer(reply, result);
            }
            Command::Play(reply) => {
                let result = self.play();
                self.answer(reply, result);
            }
            Command::PlayEntry {
                playlist,
                entry,
                reply,
            } => {
                let result = self.begin(Position { playlist, entry }.into(), true);
                self.answer(reply, result);
            }
            Command::PlayQueued { place, reply } => {
                let result = self.play_queued(place);
                self.answer(reply, result);
            }
            Command::Pause(reply) => {
                let result = self.pause();
                self.answer(reply, result);
                self.save_position(None);
            }
            Command::TogglePause(reply) => {
                let result = self.toggle_pause();
                self.answer(reply, result);
                self.save_position(None);
            }
            Command::Stop(reply) => {
                let result = self.stop();
                self.answer(reply, result);
            }
            Command::Settle(reply) => self.answer(reply, Ok(())),
            Command::Next(reply) => {
                let result = self.skip(Toward::Next);
                self.answer(reply, result);
            }
            Command::Previous(reply) => {
                let result = self.skip(Toward::Previous);
                self.answer(reply, result);
            }
            Command::Seek { seek, reply } => {
                let result = self.seek(seek);
                let target = result.as_ref().ok().copied();
                self.answer(reply, result.map(|_| ()));
                if let Some(target) = target {
                    self.save_position(Some(target));
                }
            }
            Command::SetVolume { volume, reply } => {
                let result = self.set_volume(volume);
                self.answer(reply, result);
            }
            Command::StepVolume { delta_db, reply } => {
                let result = self.set_volume(step_volume(self.volume, delta_db));
                self.answer(reply, result);
            }
            Command::SetReplayGain { mode, reply } => {
                let result = self.set_replay_gain(mode);
                self.answer(reply, result);
            }
        }
    }

    fn transport(&self) -> Option<Transport> {
        match &*self.engine_state.borrow() {
            PlaybackState::Active { transport, .. } => Some(*transport),
            _ => None,
        }
    }

    fn play(&mut self) -> Result<(), PlayerError> {
        match self.transport() {
            Some(Transport::Paused) => block_on(self.engine.resume()).map_err(Into::into),
            Some(_) => Ok(()),
            None => {
                self.prune_resume();
                if let Some(resume) = self.resume.clone() {
                    let next = Upcoming {
                        item: resume.item,
                        queued: None,
                    };
                    return self.begin_at(next, First::Resume, resume.at, Toward::Next);
                }
                let first = self
                    .sequence
                    .peek_skip_next()
                    .or_else(|| self.first_of_active().map(Upcoming::from))
                    .ok_or(PlayerError::NothingToPlay)?;
                self.begin(first, false)
            }
        }
    }

    fn first_of_active(&self) -> Option<Position> {
        let list = self.sequence.playlist(self.sequence.active()?)?;
        Some(Position {
            playlist: list.id(),
            entry: list.entries().first()?.id,
        })
    }

    /// Starts what is queued at `place`, counting from what is being heard, so that a place
    /// taken and not yet heard can still be named. One that has gone is ignored.
    fn play_queued(&mut self, place: QueueId) -> Result<(), PlayerError> {
        let as_heard = self.sequence_as_heard();
        let sequence = as_heard.as_ref().unwrap_or(&self.sequence);
        let found = sequence.queue().find(|queued| queued.id == place);
        let Some(queued) = found else {
            return Ok(());
        };
        self.begin(queued.into(), false)
    }

    fn pause(&self) -> Result<(), PlayerError> {
        match self.transport() {
            Some(Transport::Paused) | None => Ok(()),
            Some(_) => block_on(self.engine.pause()).map_err(Into::into),
        }
    }

    fn set_volume(&mut self, volume: Volume) -> Result<(), PlayerError> {
        self.volume = volume;
        block_on(self.engine.set_volume(volume)).map_err(Into::into)
    }

    fn set_replay_gain(&mut self, mode: ReplayGainMode) -> Result<(), PlayerError> {
        self.replay_gain = mode;
        block_on(self.engine.set_replay_gain(mode)).map_err(Into::into)
    }

    fn toggle_pause(&mut self) -> Result<(), PlayerError> {
        match self.transport() {
            Some(Transport::Paused) => block_on(self.engine.resume()).map_err(Into::into),
            Some(_) => block_on(self.engine.pause()).map_err(Into::into),
            None => self.play(),
        }
    }

    fn stop(&mut self) -> Result<(), PlayerError> {
        block_on(self.engine.stop())?;
        block_on(self.engine.set_next(None))?;
        self.rewind_to_heard();
        self.resume = None;
        self.forget_playback();
        Ok(())
    }

    fn seek(&self, seek: Seek) -> Result<Duration, PlayerError> {
        let position = match &*self.engine_state.borrow() {
            PlaybackState::Active { position, .. } => *position,
            _ => Duration::ZERO,
        };
        let target = match seek {
            Seek::To(to) => to,
            Seek::Forward(by) => position.saturating_add(by),
            Seek::Back(by) => position.saturating_sub(by),
        };
        block_on(self.engine.seek(target))?;
        Ok(target)
    }

    // ---- starting a track ----

    fn track_at(&self, item: &Item) -> Option<Arc<Track>> {
        match item {
            Item::Entry(position) => {
                let list = self.sequence.playlist(position.playlist)?;
                list.get(position.entry)
                    .map(|entry| Arc::clone(&entry.track))
            }
            Item::Track(track) => Some(Arc::clone(track)),
        }
    }

    /// Whether, after this many failures in a row, another is to be tried. With no entry for
    /// the order to repeat, only the queue is left, which ends by itself.
    fn may_try_another(&self) -> bool {
        let entries = self
            .sequence
            .active()
            .and_then(|active| self.sequence.playlist(active))
            .map_or(0, |list| list.len());
        entries == 0 || self.failures < entries
    }

    /// Starts `start` now. A track that cannot be opened is skipped for the next one the
    /// order names, until as many have failed in a row as the playlist has entries.
    fn begin(&mut self, start: Upcoming, jump: bool) -> Result<(), PlayerError> {
        let first = if jump { First::Jump } else { First::Take };
        self.begin_at(start, first, Duration::ZERO, Toward::Next)
    }

    /// As [`begin`](Self::begin), the first track starting `at` into it, and going on `toward`
    /// after one that cannot be opened. The order and the queue count from what is
    /// being heard, and stay as they are if the engine plays on.
    fn begin_at(
        &mut self,
        start: Upcoming,
        first: First,
        at: Duration,
        toward: Toward,
    ) -> Result<(), PlayerError> {
        let before = self.playing.is_some().then(|| self.sequence.clone());
        if let Some(sequence) = self.sequence_as_heard() {
            self.sequence = sequence;
            // Those passed over are to be tried again, and will be counted again.
            self.failures = 0;
        }
        let result = self.start(start, first, at, toward);
        // Still holding what it was playing, the engine plays on: nothing could be started.
        if let Some(before) = before
            && result.is_err()
            && self.playing.is_some()
        {
            self.sequence = before;
        }
        result
    }

    fn start(
        &mut self,
        start: Upcoming,
        first: First,
        at: Duration,
        toward: Toward,
    ) -> Result<(), PlayerError> {
        let mut next = start;
        let mut first = Some(first);
        loop {
            let how = first.take();
            let item = next.item.clone();
            match how {
                Some(First::Jump) => self.sequence.jump_to(item.clone())?,
                Some(First::Resume) => self.sequence.resume(item.clone())?,
                Some(First::Take) | None => self.sequence.take(next.clone()),
            }
            let from = if how.is_some() { at } else { Duration::ZERO };
            let Some(track) = self.track_at(&item) else {
                // Only an entry can be gone.
                let gone = item.entry().map(|position| position.entry);
                return gone.map_or(Ok(()), |entry| {
                    Err(SequenceError::UnknownEntry(entry).into())
                });
            };
            let offer = Offer {
                item: item.clone(),
                place: self.sequence.cursor(),
                queued: next.queued.map(Place::from),
                track: fresh(&track),
                unopened: false,
            };
            let started = if from.is_zero() {
                block_on(self.engine.play(Arc::clone(&offer.track)))
            } else {
                block_on(self.engine.play_from(Arc::clone(&offer.track), from))
            };
            match started {
                Ok(()) => {
                    self.resume = None;
                    self.forget_playback();
                    self.playing = Some(offer);
                    self.refill();
                    return Ok(());
                }
                Err(error @ EngineError::Decode(_)) => {
                    self.failures += 1;
                    tracing::warn!(
                        file = %track.source,
                        reason = %chain(&error),
                        "skipping a track that cannot be played"
                    );
                    // Going back, coming round to the track heard would only start it again.
                    let after = toward.pick(&self.sequence).filter(|after| {
                        matches!(toward, Toward::Next)
                            || self
                                .playing
                                .as_ref()
                                .is_none_or(|heard| heard.item != after.item)
                    });
                    match after {
                        Some(after) if self.may_try_another() => next = after,
                        _ => {
                            self.failures = 0;
                            return Err(PlayerError::CannotPlay {
                                track: offer.track.source.clone(),
                                source: error,
                            });
                        }
                    }
                }
                // The engine dropped what it was playing to try the output, or is gone.
                Err(error @ (EngineError::Output(_) | EngineError::Stopped)) => {
                    self.forget_playback();
                    self.resume = Some(ResumePoint { item, at: from });
                    self.save_position(None);
                    return Err(error.into());
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Drops everything known about what the engine was doing.
    fn forget_playback(&mut self) {
        self.offers.clear();
        self.ahead.clear();
        self.in_slot = None;
        self.playing = None;
        self.failures = 0;
    }

    // ---- the slot ----

    fn is_active(&self) -> bool {
        self.playing.is_some() || !self.ahead.is_empty()
    }

    /// The track the engine is decoding, as the tags are now: what the slot's track follows.
    fn decoding(&self) -> Option<Arc<Track>> {
        let offer = self
            .ahead
            .iter()
            .rev()
            .find(|offer| !offer.unopened)
            .or(self.playing.as_ref())?;
        let now = self.track_at(&offer.item);
        Some(now.unwrap_or_else(|| Arc::clone(&offer.track)))
    }

    /// Makes the engine's slot hold what the sequence says plays next, to come in as
    /// [`album::transition`] says.
    fn refill(&mut self) {
        self.fill_slot(false);
    }

    /// As [`refill`](Self::refill); with `resend`, also when the slot is thought to hold that
    /// already.
    fn fill_slot(&mut self, resend: bool) {
        if !self.is_active() {
            return;
        }
        let wanted = match self.sequence.peek_next() {
            None => None,
            Some(next) => {
                let Some(track) = self.track_at(&next.item) else {
                    return;
                };
                let transition = self.decoding().map_or(Transition::Crossfade, |before| {
                    album::transition(&before, &track)
                });
                Some((next, transition, track))
            }
        };
        // Compared before the track is copied for an offer, which most calls do not need.
        let held = self.in_slot.as_ref();
        if !resend
            && wanted
                .as_ref()
                .map(|(next, transition, _)| (next, *transition))
                == held.map(|(next, transition)| (next, *transition))
        {
            return;
        }
        let (wanted, offer, handed) = match wanted {
            None => (None, None, None),
            Some((next, transition, track)) => {
                let offer = Offer {
                    item: next.item.clone(),
                    place: None,
                    queued: next.queued.map(Place::from),
                    track: fresh(&track),
                    unopened: false,
                };
                let handed = Next {
                    track: Arc::clone(&offer.track),
                    transition,
                };
                (Some((next, transition)), Some(offer), Some(handed))
            }
        };
        match block_on(self.engine.set_next(handed)) {
            Ok(()) => {
                self.in_slot = wanted;
                if let Some(offer) = offer {
                    if self.offers.len() == UNREPORTED_OFFERS {
                        self.offers.pop_front();
                    }
                    self.offers.push_back(offer);
                }
            }
            Err(error) => tracing::warn!(%error, "the engine did not take the next track"),
        }
    }

    // ---- engine events ----

    fn on_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::TookNext(track) => self.took_next(&track),
            EngineEvent::PutBack(track) => self.put_back(&track),
            EngineEvent::NowPlaying(track) => self.now_playing(&track),
            EngineEvent::Failed(track) => self.failed(&track),
            EngineEvent::Heard {
                track,
                heard,
                began,
            } => self.heard(&track, heard, began),
            EngineEvent::Ended => self.ended(),
            EngineEvent::OutputFailed { track, at } => self.output_failed(&track, at),
            _ => tracing::debug!("ignoring an engine event this player does not know"),
        }
    }

    /// Stores a play of `track` when enough of it was heard. Every track counts, so no offer
    /// is looked for: the engine may say this of one long since replaced.
    fn heard(&mut self, track: &Track, heard: Duration, began: SystemTime) {
        if plays::counts(heard, track.properties.duration)
            && let Some(path) = track.source.file()
        {
            self.send(persist::add_play(path, began));
        }
    }

    /// Removes the offer for `track` and every older one, which cannot still be taken.
    fn claim(offers: &mut VecDeque<Offer>, track: &Arc<Track>) -> Option<Offer> {
        let at = offers
            .iter()
            .position(|offer| Arc::ptr_eq(&offer.track, track))?;
        offers.drain(..at);
        offers.pop_front()
    }

    fn took_next(&mut self, track: &Arc<Track>) {
        let Some(offer) = Self::claim(&mut self.offers, track) else {
            tracing::debug!("ignoring a stale slot event");
            return;
        };
        if self.offers.is_empty() {
            self.in_slot = None;
        }
        self.move_past(offer);
        self.refill();
    }

    /// A seek put `track`, taken and not yet heard, back in the engine's slot: the order and
    /// the queue go back to the track heard, and the slot is chosen again.
    fn put_back(&mut self, track: &Arc<Track>) {
        let Some(at) = self
            .ahead
            .iter()
            .position(|offer| Arc::ptr_eq(&offer.track, track))
        else {
            tracing::debug!("ignoring a stale put-back event");
            return;
        };
        let as_heard = self.sequence_as_heard();
        let offer = self.ahead.remove(at);
        if let Some(sequence) = as_heard {
            self.sequence = sequence;
            // What would not open is offered again, and counted again when it fails.
            let unopened = self.ahead.iter().filter(|offer| offer.unopened).count();
            self.failures = self.failures.saturating_sub(unopened);
            self.ahead.clear();
        }
        // The engine can take it again before it reads what is sent next.
        if let Some(offer) = offer {
            self.offers.push_front(offer);
        }
        // What was sent since the seek has replaced it, so the engine is told in any case.
        self.fill_slot(true);
    }

    /// Moves the order past `offer`, which nobody has heard yet.
    fn move_past(&mut self, mut offer: Offer) {
        self.sequence.take(Upcoming {
            item: offer.item.clone(),
            queued: offer.queued.map(|place| place.id),
        });
        offer.place = self.sequence.cursor();
        self.ahead.push_back(offer);
    }

    fn now_playing(&mut self, track: &Arc<Track>) {
        let Some(offer) = Self::claim(&mut self.ahead, track) else {
            tracing::debug!("ignoring a stale playing event");
            return;
        };
        self.playing = Some(offer);
        self.failures = 0;
    }

    fn failed(&mut self, track: &Arc<Track>) {
        if let Some(mut offer) = Self::claim(&mut self.offers, track) {
            offer.unopened = true;
            if self.offers.is_empty() {
                self.in_slot = None;
            }
            self.move_past(offer);
            self.failures += 1;
            if self.may_try_another() {
                self.refill();
            }
        } else if self.heard_or_ahead(track).is_some() {
            self.failures += 1;
        } else {
            tracing::debug!("ignoring a stale failure event");
        }
    }

    fn heard_or_ahead(&self, track: &Arc<Track>) -> Option<&Offer> {
        self.playing
            .iter()
            .chain(&self.ahead)
            .find(|offer| Arc::ptr_eq(&offer.track, track))
    }

    /// Playback stopped on its own. If the sequence has something after all (the slot could
    /// not be opened, or was filled too late), play it; otherwise stop for good. When nothing
    /// more can be heard, the order and the queue go back to the track heard, as for a stop.
    fn ended(&mut self) {
        if !self.is_active() || self.transport().is_some() {
            tracing::debug!("ignoring a stale end event");
            return;
        }
        let Some(next) = self.sequence.peek_next() else {
            self.rewind_to_heard();
            self.forget_playback();
            self.sequence.stopped();
            return;
        };
        let heard = self
            .sequence_as_heard()
            .unwrap_or_else(|| self.sequence.clone());
        self.forget_playback_keeping_failures();
        if let Err(error) = self.begin(next, false) {
            if matches!(error, PlayerError::CannotPlay { .. }) {
                self.sequence = heard;
            }
            tracing::warn!(%error, "cannot continue after the track ended");
        }
    }

    /// The output failed, so playback stops as if the user had stopped it: continuing would
    /// open whatever output is the default now, such as the speakers once headphones are
    /// unplugged. Unlike after a stop, `play` then continues with `track` from `at`.
    fn output_failed(&mut self, track: &Arc<Track>, at: Option<Duration>) {
        // The engine can name a track before it has said that it is playing it.
        if self
            .ahead
            .iter()
            .any(|offer| Arc::ptr_eq(&offer.track, track))
        {
            self.now_playing(track);
        }
        let Some(item) = self
            .playing
            .as_ref()
            .filter(|offer| Arc::ptr_eq(&offer.track, track))
            .map(|offer| offer.item.clone())
        else {
            tracing::debug!("ignoring a stale output failure");
            return;
        };
        // Rewound before stopping, which fails when the engine is gone.
        self.rewind_to_heard();
        if let Err(error) = self.stop() {
            tracing::warn!(%error, "cannot stop after the output failed");
        }
        if let Err(error) = self.sequence.resume(item.clone()) {
            tracing::debug!(%error, "the interrupted entry has been removed");
        }
        // Heard to its end: stop-after-current has been honored, as at a natural end.
        if at.is_none() {
            self.sequence.stopped();
        }
        self.resume = at.map(|at| ResumePoint { item, at });
        self.prune_resume();
        self.save_position(None);
    }

    fn forget_playback_keeping_failures(&mut self) {
        let failures = self.failures;
        self.forget_playback();
        self.failures = failures;
    }
}

#[cfg(test)]
#[cfg(feature = "test-util")]
mod tests;
