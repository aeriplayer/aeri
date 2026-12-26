//! What a widget asks the player to do.
//!
//! A widget sends a [`Command`] and does not wait: the player's answer arrives as a new state on
//! the models. A command that fails leaves its error in [`Models::error`](crate::models::Models),
//! until the next command succeeds.

use std::cell::RefCell;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::task::Poll;

use aeri_core::{ChangeSet, ReplayGainMode, Track, Volume};
use aeri_player::{
    ApplyReport, CheckReport, Cover, EntryId, PlaybackOrder, Player, PlayerError, PlaylistId, Seek,
};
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
    /// Choose which `ReplayGain` value is applied.
    SetReplayGain(ReplayGainMode),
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
type Ask<R> = Rc<dyn Fn(Arc<ChangeSet>, &mut App) -> Task<Answer<R>>>;

/// The player's answer about a change set, or `None` once the player is released.
pub(crate) type Answer<R> = Option<Result<R, PlayerError>>;

/// What [`Commands::reviewing`] records, for a test.
#[cfg(test)]
#[derive(Debug, PartialEq)]
pub(crate) enum Review {
    Check(Arc<ChangeSet>),
    Apply(Arc<ChangeSet>),
}

/// Where widgets send commands, and every handle on the player that the window has.
///
/// The handle is held here, and a clone of it only by work lent from here, so that
/// [`release`](Self::release) is the last drop of the [`Player`], which stores where playback was
/// and waits for the library to write it.
#[derive(Clone)]
pub(crate) struct Commands {
    send: Sender,
    fetch: Fetch,
    check: Ask<CheckReport>,
    apply: Ask<ApplyReport>,
    lender: Rc<Lender>,
}

/// The window's handle on the player, and the work that holds a clone of it.
#[derive(Default)]
struct Lender {
    player: RefCell<Option<Player>>,
    lent: RefCell<Vec<Weak<dyn Recall>>>,
}

impl Lender {
    /// Runs on GPUI's executor what `work` makes of a handle on the player. `None` once the
    /// player is released. Work that [`recall`](Self::recall) drops has no answer: its task
    /// yields `None` if it runs again, and nothing wakes it to.
    fn lend<T: 'static, F: Future<Output = Option<T>> + 'static>(
        &self,
        cx: &App,
        work: impl FnOnce(Player) -> F,
    ) -> Task<Option<T>> {
        let Some(player) = self.player.borrow().clone() else {
            return Task::ready(None);
        };
        let loan = Rc::new(Loan(RefCell::new(Some(Box::pin(work(player))))));
        let recall = Rc::downgrade(&loan);
        let mut lent = self.lent.borrow_mut();
        lent.retain(|loan| loan.upgrade().is_some());
        lent.push(recall);
        cx.spawn(async move |_| poll_fn(move |cx| loan.poll(cx)).await)
    }

    /// Drops all the work, then the window's handle, which is then the last.
    fn recall(&self) {
        for loan in self.lent.take().iter().filter_map(Weak::upgrade) {
            loan.recall();
        }
        drop(self.player.take());
    }
}

/// Work that holds a handle on the player, kept where it can be dropped at once: dropping a GPUI
/// task only schedules that, and quitting runs no more tasks.
struct Loan<F>(RefCell<Option<Pin<Box<F>>>>);

impl<T, F: Future<Output = Option<T>>> Loan<F> {
    fn poll(&self, cx: &mut std::task::Context<'_>) -> Poll<Option<T>> {
        let mut work = self.0.borrow_mut();
        work.as_mut()
            .map_or(Poll::Ready(None), |work| work.as_mut().poll(cx))
    }
}

trait Recall {
    fn recall(&self);
}

impl<F> Recall for Loan<F> {
    fn recall(&self) {
        drop(self.0.take());
    }
}

impl Commands {
    /// Commands that `player` carries out on GPUI's executor, recording each outcome in `error`.
    pub(crate) fn to(player: Player, error: Entity<LastError>) -> Self {
        let lender = Rc::new(Lender {
            player: RefCell::new(Some(player)),
            ..Lender::default()
        });
        let sending = Rc::clone(&lender);
        let fetching = Rc::clone(&lender);
        let checking = Rc::clone(&lender);
        let applying = Rc::clone(&lender);
        Self {
            send: Rc::new(move |command, cx| {
                let error = error.clone();
                let mut app = cx.to_async();
                sending
                    .lend(cx, |player| async move {
                        let outcome = carry_out(&player, command).await;
                        let message = outcome.err().map(|error| format!("{error}").into());
                        error.update(&mut app, |error, cx| {
                            *error = message;
                            cx.notify();
                        });
                        Some(())
                    })
                    .detach();
            }),
            fetch: Rc::new(move |track, cx| {
                // A cover that cannot be read is no cover: nothing is drawn, and the track plays.
                fetching.lend(cx, |player| async move {
                    player.cover(&track).await.ok().flatten()
                })
            }),
            check: Rc::new(move |changes, cx| {
                checking.lend(
                    cx,
                    |player| async move { Some(player.check(changes).await) },
                )
            }),
            apply: Rc::new(move |changes, cx| {
                applying.lend(
                    cx,
                    |player| async move { Some(player.apply(changes).await) },
                )
            }),
            lender,
        }
    }

    /// Commands that `record` receives, for a test.
    #[cfg(test)]
    pub(crate) fn recorded_by(record: impl Fn(Command) + 'static) -> Self {
        Self {
            send: Rc::new(move |command, _| record(command)),
            fetch: Rc::new(|_, _| Task::ready(None)),
            check: Rc::new(|_, _| Task::ready(None)),
            apply: Rc::new(|_, _| Task::ready(None)),
            lender: Rc::default(),
        }
    }

    /// The same commands, with `cover` as the cover of every track, for a test.
    #[cfg(test)]
    pub(crate) fn covering(mut self, cover: Cover) -> Self {
        self.fetch = Rc::new(move |_, _| Task::ready(Some(cover.clone())));
        self
    }

    /// The same commands, which answer the checks with `check` and the applies with `apply`, one
    /// answer to a call in order, and record each call in `calls`, for a test. A call past the
    /// last answer is never answered.
    #[cfg(test)]
    pub(crate) fn reviewing(
        mut self,
        check: impl IntoIterator<Item = Result<CheckReport, PlayerError>>,
        apply: impl IntoIterator<Item = Result<ApplyReport, PlayerError>>,
        calls: Rc<RefCell<Vec<Review>>>,
    ) -> Self {
        self.check = answering(check, Review::Check, Rc::clone(&calls));
        self.apply = answering(apply, Review::Apply, calls);
        self
    }

    /// Says what [`apply`](Self::apply) would do to each file, and writes nothing. `None` after
    /// [`release`](Self::release). Dropping the task, or releasing the player, ends the check.
    pub(crate) fn check(&self, changes: Arc<ChangeSet>, cx: &mut App) -> Task<Answer<CheckReport>> {
        (self.check)(changes, cx)
    }

    /// Writes the files of `changes`. `None` after [`release`](Self::release). Dropping the
    /// task, or releasing the player, ends the write between two files.
    pub(crate) fn apply(&self, changes: Arc<ChangeSet>, cx: &mut App) -> Task<Answer<ApplyReport>> {
        (self.apply)(changes, cx)
    }

    /// The cover of `track`, read on a thread of its own, or `None` when it has none.
    pub(crate) fn cover(&self, track: Arc<Track>, cx: &mut App) -> Task<Option<Cover>> {
        (self.fetch)(track, cx)
    }

    /// Sends `command`, which does nothing after [`release`](Self::release).
    pub(crate) fn send(&self, command: Command, cx: &mut App) {
        (self.send)(command, cx);
    }

    /// Lets go of the player when the application quits, however it is asked to.
    pub(crate) fn release_on_quit(&self, cx: &App) {
        let commands = self.clone();
        // The player stores where playback was as it is dropped, and the process would otherwise
        // end without running that drop.
        cx.on_app_quit(move |_| {
            commands.release();
            std::future::ready(())
        })
        .detach();
    }

    /// Lets go of the player and drops what is in flight, and returns once the player has
    /// stopped. A write ends after the file it is on, which this waits for.
    pub(crate) fn release(&self) {
        self.lender.recall();
    }
}

#[cfg(test)]
fn answering<R: 'static>(
    answers: impl IntoIterator<Item = Result<R, PlayerError>>,
    call: fn(Arc<ChangeSet>) -> Review,
    calls: Rc<RefCell<Vec<Review>>>,
) -> Ask<R> {
    let answers = RefCell::new(
        answers
            .into_iter()
            .collect::<std::collections::VecDeque<_>>(),
    );
    Rc::new(move |changes, cx| {
        calls.borrow_mut().push(call(changes));
        let answer = answers.borrow_mut().pop_front();
        cx.spawn(async move |_| match answer {
            Some(answer) => Some(answer),
            None => std::future::pending().await,
        })
    })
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
        Command::SetReplayGain(mode) => player.set_replay_gain(mode).await,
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
