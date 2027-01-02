//! What a widget asks the player to do.
//!
//! A widget sends a [`Command`] and does not wait: the player's answer arrives as a new state on
//! the models. A command that fails leaves its error in [`Models::error`](crate::models::Models),
//! until the next command succeeds.

use std::cell::RefCell;
use std::future::{Future as _, poll_fn};
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::task::{Context as Polling, Poll, Waker};

use aeri_core::{ChangeSet, ReplayGainMode, Track, Volume};
use aeri_player::{
    ApplyReport, BringForward, CheckReport, Cover, DoubtfulMatch, EntryId, Exported, FileAction,
    FilePlan, HealthReport, Imported, Listener, OpenTurn, Opening, PlaybackOrder, Player,
    PlayerError, PlaylistId, QueueId, ReplayGainPlan, ReplayGainReport, ScanReport, Seek,
    SettingsChange, SettingsState, Snapshot,
};
use aeri_script::{Format, Query, SortKey};
use gpui_kit::{App, AppContext as _, Entity, ForegroundExecutor, SharedString, Task};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::sync::{oneshot, watch};

use crate::file_drop::{self, Onto};
use crate::opened::Opened;
use crate::startup::chain;

/// What a new playlist is called until it is renamed.
pub(crate) const NEW_PLAYLIST: &str = "New playlist";

/// What a new autoplaylist is called until it is renamed.
pub(crate) const NEW_AUTOPLAYLIST: &str = "New autoplaylist";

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
    /// Play what is queued in this place now.
    PlayQueued { place: QueueId },
    /// Take these places out of the queue.
    RemoveQueued { places: Vec<QueueId> },
    /// Move these places of the queue to just before `before`, or to the end.
    MoveQueued {
        places: Vec<QueueId>,
        before: Option<QueueId>,
    },
    /// Add these entries to the queue just before `before`, or at the end.
    Enqueue {
        playlist: PlaylistId,
        entries: Vec<EntryId>,
        before: Option<QueueId>,
    },
    /// Add these tracks, on their own, to the queue just before `before`, or at the end.
    EnqueueTracks {
        tracks: Arc<[Arc<Track>]>,
        before: Option<QueueId>,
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
    /// Add these tracks to the end of a playlist.
    Append {
        playlist: PlaylistId,
        tracks: Arc<[Arc<Track>]>,
    },
    /// Open and play what was asked for, as [`Player::play_paths`] does.
    Open(Opened),
    /// Add what `paths` hold, as files dropped from the file manager do.
    AddFiles { paths: Vec<PathBuf>, onto: Onto },
    /// Make an empty playlist.
    CreatePlaylist { name: String },
    /// Make a playlist that `query` fills.
    CreateAutoplaylist { name: String, query: Query },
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

/// The last playlist a command made empty or from a query, which is then shown and named.
pub(crate) type Made = Option<PlaylistId>;

type Measure = Rc<dyn Fn(ReplayGainPlan, &mut App) -> Task<Answer<ReplayGainReport>>>;
type CheckFiles = Rc<dyn Fn(&mut App) -> Task<Answer<HealthReport>>>;
type Sender = Rc<dyn Fn(Command, &mut App)>;
type Find = Rc<dyn Fn(&mut App) -> Task<Answer<Vec<DoubtfulMatch>>>>;
type Accept = Rc<dyn Fn(Moves, &mut App) -> Task<Answer<Moves>>>;
type Dismiss = Rc<dyn Fn(Vec<PathBuf>, &mut App) -> Task<Answer<()>>>;

/// Tracks to move, each as the path it had and the one to give it.
type Moves = Vec<(PathBuf, PathBuf)>;
type Fetch = Rc<dyn Fn(Arc<Track>, &mut App) -> Task<Option<Cover>>>;
type Plan = Rc<dyn Fn(PlanFiles, &mut App) -> Planned>;
type Planned = Task<Answer<FilePlan>>;
type PlanTrash = Rc<dyn Fn(Arc<Snapshot>, Vec<PathBuf>, &mut App) -> Task<Answer<ChangeSet>>>;
type Ask<R> = Rc<dyn Fn(Arc<ChangeSet>, &mut App) -> Task<Answer<R>>>;
type LeaveOut = Rc<dyn Fn(Arc<ChangeSet>, Vec<PathBuf>, &mut App) -> Task<Answer<ChangeSet>>>;

/// The arguments of [`Player::plan_files`].
pub(crate) struct PlanFiles {
    pub(crate) library: Arc<Snapshot>,
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) action: FileAction,
    pub(crate) format: Format,
}

/// The player's answer about a change set, or `None` once the player is released.
pub(crate) type Answer<R> = Option<Result<R, PlayerError>>;

/// What [`Commands::reviewing`] records, for a test.
#[cfg(test)]
#[derive(Debug, PartialEq)]
pub(crate) enum Review {
    Check(Arc<ChangeSet>),
    Apply(Arc<ChangeSet>),
    LeaveOut(Arc<ChangeSet>, Vec<PathBuf>),
}

/// Where widgets send commands, and every handle on the player that the window has.
///
/// The handle is held here, and a clone of it only by the [`Listener`] and by work lent or
/// started from here, so that [`release`](Self::release) is the last drop of the [`Player`], which
/// stores where playback was and waits for the library to write it.
#[derive(Clone)]
pub(crate) struct Commands {
    send: Sender,
    fetch: Fetch,
    check: Ask<CheckReport>,
    apply: Ask<ApplyReport>,
    leave_out: LeaveOut,
    plan: Plan,
    plan_trash: PlanTrash,
    find: Find,
    accept: Accept,
    dismiss: Dismiss,
    measure: Measure,
    check_files: CheckFiles,
    lender: Rc<Lender>,
}

/// The window's handle on the player, and the work that holds a clone of it.
#[derive(Default)]
struct Lender {
    player: RefCell<Option<Player>>,
    /// Does what other `aeri` commands ask of the player, on a handle of its own.
    listener: RefCell<Option<Listener>>,
    lent: RefCell<Vec<Weak<dyn Recall>>>,
    /// The work that runs on background threads, each job with a handle of its own.
    jobs: RefCell<Vec<(ForegroundExecutor, Task<()>)>>,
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

    /// Runs what `work` makes of a handle on the player on a background thread, for work that
    /// reads or writes files on the thread that calls it. Unlike [`lend`](Self::lend)'s, a job
    /// runs to its end: [`recall`](Self::recall) waits for it, since a task whose thread is in
    /// the middle of it cannot be dropped. `None` once the player is released.
    fn in_background<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        cx: &App,
        work: impl FnOnce(Player) -> F,
    ) -> Task<Option<T>> {
        let Some(player) = self.player.borrow().clone() else {
            return Task::ready(None);
        };
        let (reply, answer) = oneshot::channel();
        let work = work(player);
        // Nobody may be waiting for the answer: the window can close first.
        let job = cx.background_spawn(async move { drop(reply.send(work.await)) });
        let mut jobs = self.jobs.borrow_mut();
        jobs.retain(|(_, job)| !job.is_ready());
        jobs.push((cx.foreground_executor().clone(), job));
        cx.spawn(async move |_| answer.await.ok())
    }

    /// Stops listening, drops the work it can and waits for the rest, then drops the window's
    /// handle, which is then the last.
    fn recall(&self) {
        // Answers the requests under way first: the listener holds a handle too.
        drop(self.listener.take());
        for loan in self.lent.take().iter().filter_map(Weak::upgrade) {
            loan.recall();
        }
        for (executor, job) in self.jobs.take() {
            executor.block_on(job);
        }
        drop(self.player.take());
    }
}

/// Work that holds a handle on the player, kept where it can be dropped at once: dropping a GPUI
/// task only schedules that, and quitting runs no more tasks.
struct Loan<F>(RefCell<Option<Pin<Box<F>>>>);

impl<T, F: Future<Output = Option<T>>> Loan<F> {
    fn poll(&self, cx: &mut Polling<'_>) -> Poll<Option<T>> {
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
    pub(crate) fn to(player: Player, error: Entity<LastError>, made: Entity<Made>) -> Self {
        let lender = Rc::new(Lender {
            player: RefCell::new(Some(player)),
            ..Lender::default()
        });
        let sending = Rc::clone(&lender);
        let fetching = Rc::clone(&lender);
        let checking = Rc::clone(&lender);
        let applying = Rc::clone(&lender);
        let leaving_out = Rc::clone(&lender);
        let planning = Rc::clone(&lender);
        let trashing = Rc::clone(&lender);
        let finding = Rc::clone(&lender);
        let accepting = Rc::clone(&lender);
        let dismissing = Rc::clone(&lender);
        let measuring = Rc::clone(&lender);
        let checking_files = Rc::clone(&lender);
        Self {
            send: Rc::new(move |command, cx| {
                let (error, made) = (error.clone(), made.clone());
                let mut app = cx.to_async();
                sending
                    .lend(cx, |player| {
                        let carried = carry_out(&player, command);
                        async move {
                            let outcome = carried.await;
                            let message = match outcome {
                                Ok(playlist) => {
                                    if playlist.is_some() {
                                        made.update(&mut app, |made, cx| {
                                            *made = playlist;
                                            cx.notify();
                                        });
                                    }
                                    None
                                }
                                Err(error) => Some(chain(&error).into()),
                            };
                            error.update(&mut app, |error, cx| {
                                *error = message;
                                cx.notify();
                            });
                            Some(())
                        }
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
            leave_out: Rc::new(move |changes, left_out, cx| {
                leaving_out.lend(cx, |player| async move {
                    Some(player.leave_out(changes, left_out).await)
                })
            }),
            plan: plans(planning),
            plan_trash: Rc::new(move |library, paths, cx| {
                trashing.lend(cx, |player| async move {
                    Some(player.plan_trash(library, paths).await)
                })
            }),
            find: Rc::new(move |cx| {
                finding.lend(
                    cx,
                    |player| async move { Some(player.doubtful_matches().await) },
                )
            }),
            accept: Rc::new(move |moves, cx| {
                accepting.lend(cx, |player| async move {
                    Some(player.accept_matches(moves).await)
                })
            }),
            dismiss: Rc::new(move |paths, cx| {
                dismissing.lend(cx, |player| async move {
                    Some(player.dismiss_matches(paths).await)
                })
            }),
            measure: Rc::new(move |plan, cx| {
                measuring.lend(cx, |player| async move {
                    Some(player.measure_replay_gain(plan).await)
                })
            }),
            check_files: Rc::new(move |cx| {
                checking_files.lend(cx, |player| async move { Some(player.check_files().await) })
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
            leave_out: Rc::new(|_, _, _| Task::ready(None)),
            plan: Rc::new(|_, _| Task::ready(None)),
            plan_trash: Rc::new(|_, _, _| Task::ready(None)),
            find: Rc::new(|_| Task::ready(None)),
            accept: Rc::new(|_, _| Task::ready(None)),
            dismiss: Rc::new(|_, _| Task::ready(None)),
            measure: Rc::new(|_, _| Task::ready(None)),
            check_files: Rc::new(|_| Task::ready(None)),
            lender: Rc::default(),
        }
    }

    /// The same commands, whose check of the files never ends, for a test.
    #[cfg(test)]
    pub(crate) fn checking_forever(mut self) -> Self {
        self.check_files = Rc::new(|cx| cx.spawn(async |_| std::future::pending().await));
        self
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

    /// The same commands, which plan `rest` when files are left out and record the call in
    /// `calls`, for a test.
    #[cfg(test)]
    pub(crate) fn replanning(mut self, rest: ChangeSet, calls: Rc<RefCell<Vec<Review>>>) -> Self {
        self.leave_out = Rc::new(move |changes, left_out, _| {
            calls.borrow_mut().push(Review::LeaveOut(changes, left_out));
            Task::ready(Some(Ok(rest.clone())))
        });
        self
    }

    /// The same commands, whose plans of moved and trashed files, checks, writes and second
    /// plans `player` makes before the call returns, for a test.
    #[cfg(test)]
    pub(crate) fn moving_files(mut self, player: &Player) -> Self {
        use crate::testing::block_on;
        let (planning, checking) = (player.clone(), player.clone());
        let (applying, leaving_out) = (player.clone(), player.clone());
        let trashing = player.clone();
        self.plan_trash = Rc::new(move |library, paths, _| {
            Task::ready(Some(block_on(trashing.plan_trash(library, paths))))
        });
        self.plan = Rc::new(move |asked, _| {
            let PlanFiles {
                library,
                paths,
                action,
                format,
            } = asked;
            let planned = planning.plan_files(library, paths, action, format);
            Task::ready(Some(block_on(planned)))
        });
        self.check =
            Rc::new(move |changes, _| Task::ready(Some(block_on(checking.check(changes)))));
        self.apply =
            Rc::new(move |changes, _| Task::ready(Some(block_on(applying.apply(changes)))));
        self.leave_out = Rc::new(move |changes, left_out, _| {
            Task::ready(Some(block_on(leaving_out.leave_out(changes, left_out))))
        });
        self
    }

    /// The same commands, which answer the plans with what `answers` sends, one receiver to a
    /// call in order, and record each format asked for in `asked`, for a test.
    #[cfg(test)]
    pub(crate) fn planning_when_told(
        mut self,
        answers: impl IntoIterator<Item = oneshot::Receiver<FilePlan>>,
        asked: Rc<RefCell<Vec<Format>>>,
    ) -> Self {
        let answers = RefCell::new(
            answers
                .into_iter()
                .collect::<std::collections::VecDeque<_>>(),
        );
        self.plan = Rc::new(move |plan, cx| {
            asked.borrow_mut().push(plan.format);
            let answer = answers.borrow_mut().pop_front().expect("an answer to give");
            cx.spawn(async move |_| answer.await.ok().map(Ok))
        });
        self
    }

    /// The same commands, whose questions about moved files `player` answers, and changes them
    /// by, before the call returns, while there is one, for a test.
    #[cfg(test)]
    pub(crate) fn answering_moves(mut self, player: Rc<RefCell<Option<Player>>>) -> Self {
        fn ask<R: 'static>(
            player: &RefCell<Option<Player>>,
            answer: impl AsyncFnOnce(&Player) -> Result<R, PlayerError>,
        ) -> Task<Answer<R>> {
            let player = player.borrow();
            Task::ready(
                player
                    .as_ref()
                    .map(|player| crate::testing::block_on(answer(player))),
            )
        }
        let (finding, accepting) = (Rc::clone(&player), Rc::clone(&player));
        self.find = Rc::new(move |_| ask(&finding, Player::doubtful_matches));
        self.accept = Rc::new(move |moves, _| {
            ask(&accepting, async |player| {
                player.accept_matches(moves).await
            })
        });
        self.dismiss = Rc::new(move |paths, _| {
            ask(&player, async |player| player.dismiss_matches(paths).await)
        });
        self
    }

    /// The same commands, whose search for moved files fails, for a test.
    #[cfg(test)]
    pub(crate) fn failing_to_find_moves(mut self) -> Self {
        self.find = Rc::new(|_| failed());
        self
    }

    /// The same commands, which fail to accept or dismiss a match, for a test.
    #[cfg(test)]
    pub(crate) fn failing_to_change_moves(mut self) -> Self {
        self.accept = Rc::new(|_, _| failed());
        self.dismiss = Rc::new(|_, _| failed());
        self
    }

    /// The same commands, whose check of the files fails, for a test.
    #[cfg(test)]
    pub(crate) fn failing_to_check_files(mut self) -> Self {
        self.check_files = Rc::new(|_| failed());
        self
    }

    /// The tracks whose files may have moved, as [`Player::doubtful_matches`] finds them.
    pub(crate) fn doubtful_matches(&self, cx: &mut App) -> Task<Answer<Vec<DoubtfulMatch>>> {
        (self.find)(cx)
    }

    /// Moves tracks as [`Player::accept_matches`] does.
    pub(crate) fn accept_matches(&self, moves: Moves, cx: &mut App) -> Task<Answer<Moves>> {
        (self.accept)(moves, cx)
    }

    /// Dismisses tracks as [`Player::dismiss_matches`] does.
    pub(crate) fn dismiss_matches(&self, paths: Vec<PathBuf>, cx: &mut App) -> Task<Answer<()>> {
        (self.dismiss)(paths, cx)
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

    /// `changes` without the files at `left_out`, planned again as [`Player::leave_out`] does.
    /// `None` after [`release`](Self::release).
    pub(crate) fn leave_out(
        &self,
        changes: Arc<ChangeSet>,
        left_out: Vec<PathBuf>,
        cx: &mut App,
    ) -> Task<Answer<ChangeSet>> {
        (self.leave_out)(changes, left_out, cx)
    }

    /// Where the files go, as [`Player::plan_files`] has it. `None` after
    /// [`release`](Self::release).
    pub(crate) fn plan_files(&self, asked: PlanFiles, cx: &mut App) -> Planned {
        (self.plan)(asked, cx)
    }

    /// What moves the files to the Trash, as [`Player::plan_trash`] has it. `None` after
    /// [`release`](Self::release).
    pub(crate) fn plan_trash(
        &self,
        library: Arc<Snapshot>,
        paths: Vec<PathBuf>,
        cx: &mut App,
    ) -> Task<Answer<ChangeSet>> {
        (self.plan_trash)(library, paths, cx)
    }

    /// Measures `plan` as [`Player::measure_replay_gain`] does. `None` after
    /// [`release`](Self::release). Releasing the player ends the scan.
    pub(crate) fn measure(
        &self,
        plan: ReplayGainPlan,
        cx: &mut App,
    ) -> Task<Answer<ReplayGainReport>> {
        (self.measure)(plan, cx)
    }

    /// Checks the files of the library as [`Player::check_files`] does. `None` after
    /// [`release`](Self::release). Dropping the task, or releasing the player, ends the check.
    pub(crate) fn check_files(&self, cx: &mut App) -> Task<Answer<HealthReport>> {
        (self.check_files)(cx)
    }

    /// Makes a playlist from `file` as [`Player::import_m3u`] does, on a background thread.
    /// `None` after [`release`](Self::release).
    pub(crate) fn import_playlist(&self, file: PathBuf, cx: &App) -> Task<Answer<Imported>> {
        self.lender
            .in_background(cx, |player| async move { player.import_m3u(&file).await })
    }

    /// Writes `playlist` to `to` as [`Player::export_m3u`] does, on a background thread. `None`
    /// after [`release`](Self::release).
    pub(crate) fn export_playlist(
        &self,
        playlist: PlaylistId,
        to: PathBuf,
        overwrite: bool,
        cx: &App,
    ) -> Task<Answer<Exported>> {
        self.lender.in_background(cx, move |player| async move {
            player.export_m3u(playlist, &to, overwrite)
        })
    }

    /// Scans `root` as [`Player::scan`] does. `None` after [`release`](Self::release).
    /// Dropping the task, or releasing the player, ends the scan.
    pub(crate) fn scan(&self, root: PathBuf, cx: &App) -> Task<Answer<ScanReport>> {
        self.lender
            .lend(cx, |player| async move { Some(player.scan(root).await) })
    }

    /// Takes `folder` out of the library as [`Player::remove_folder`] does. `None` after
    /// [`release`](Self::release).
    pub(crate) fn remove_folder(&self, folder: PathBuf, cx: &App) -> Task<Answer<()>> {
        self.lender.lend(cx, |player| async move {
            Some(player.remove_folder(folder).await)
        })
    }

    /// The settings as the player has them, or `None` once the player is released.
    pub(crate) fn settings(&self) -> Option<watch::Receiver<SettingsState>> {
        self.lender.player.borrow().as_ref().map(Player::settings)
    }

    /// Saves `change` to the settings file. It is on its way before this returns, so that
    /// changes are made in the order asked and a quit right after loses none: the player does
    /// not stop before it has made them.
    pub(crate) fn change_setting(&self, change: SettingsChange, cx: &App) -> Task<Answer<()>> {
        let Some(player) = self.lender.player.borrow().clone() else {
            return Task::ready(None);
        };
        let mut work = Box::pin(async move { player.change_setting(change).await });
        // The first poll is what sends the request, and the task that awaits the answer may
        // not run before the player is released.
        match work.as_mut().poll(&mut Polling::from_waker(Waker::noop())) {
            Poll::Ready(answer) => Task::ready(Some(answer)),
            Poll::Pending => self.lender.lend(cx, |_| async move { Some(work.await) }),
        }
    }

    /// Reads the settings file again, after it may have been changed outside aeri.
    pub(crate) fn reload_settings(&self, cx: &App) -> Task<Answer<()>> {
        self.lender.lend(
            cx,
            |player| async move { Some(player.reload_settings().await) },
        )
    }

    /// The cover of `track`, read on a thread of its own, or `None` when it has none.
    pub(crate) fn cover(&self, track: Arc<Track>, cx: &mut App) -> Task<Option<Cover>> {
        (self.fetch)(track, cx)
    }

    /// Sends `command`, which does nothing after [`release`](Self::release).
    pub(crate) fn send(&self, command: Command, cx: &mut App) {
        (self.send)(command, cx);
    }

    /// Lets other `aeri` commands control the player until it is released, and returns where
    /// they ask for the window to come forward. Where that cannot be done, the window does
    /// without it.
    pub(crate) fn listen(&self) -> Option<UnboundedReceiver<BringForward>> {
        let player = self.lender.player.borrow().clone()?;
        let (window, asked) = unbounded_channel();
        match Listener::start_with_window(player, window) {
            Ok(listener) => {
                drop(self.lender.listener.replace(Some(listener)));
                Some(asked)
            }
            Err(error) => {
                tracing::warn!(
                    "other aeri commands cannot control this one: {}",
                    chain(&error)
                );
                None
            }
        }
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
    /// stopped. A write ends after the file it is on, and an import or export after its
    /// playlist, which this waits for.
    pub(crate) fn release(&self) {
        self.lender.recall();
    }
}

/// [`Commands::plan_files`] on the player that `lender` lends.
fn plans(lender: Rc<Lender>) -> Plan {
    Rc::new(move |asked, cx| {
        lender.lend(cx, |player| async move {
            let PlanFiles {
                library,
                paths,
                action,
                format,
            } = asked;
            Some(player.plan_files(library, paths, action, format).await)
        })
    })
}

/// An answer that is an error with a cause, which [`FAILURE`](crate::testing::FAILURE) spells out.
#[cfg(test)]
fn failed<R: 'static>() -> Task<Answer<R>> {
    let cause = std::io::Error::other("the disk is gone");
    Task::ready(Some(Err(PlayerError::Io(cause))))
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

/// Why a command did not do all it was asked.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failed {
    /// The player refused it, or failed.
    #[error(transparent)]
    Player(#[from] PlayerError),
    /// What opening or dropping files left out or could not do, each with why. The rest was
    /// done.
    #[error("{}", .0.join("; "))]
    LeftOut(Vec<String>),
}

/// Carries `command` out, and returns the playlist it made for the user to name, if any.
pub(crate) fn carry_out(
    player: &Player,
    command: Command,
) -> impl Future<Output = Result<Made, Failed>> + use<> {
    // Taken in the call, not once the future runs, so that opens are done in the order sent.
    let turn = player.open_turn();
    let player = player.clone();
    async move { carry(&player, turn, command).await }
}

async fn carry(player: &Player, turn: OpenTurn, command: Command) -> Result<Made, Failed> {
    let done = match command {
        Command::CreatePlaylist { name } => {
            return Ok(Some(player.create_playlist(name).await?));
        }
        Command::CreateAutoplaylist { name, query } => {
            return Ok(Some(player.create_autoplaylist(name, query).await?));
        }
        Command::PlayEntry { playlist, entry } => player.play_entry(playlist, entry).await,
        Command::Remove { playlist, entries } => player.remove(playlist, entries).await,
        Command::PlayQueued { place } => player.play_queued(place).await,
        Command::RemoveQueued { places } => player.remove_queued(places).await,
        Command::MoveQueued { places, before } => player.move_queued(places, before).await,
        Command::Enqueue {
            playlist,
            entries,
            before,
        } => player.enqueue(playlist, entries, before).await,
        Command::EnqueueTracks { tracks, before } => {
            player.enqueue_files(files(&tracks), before).await
        }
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
            let entries = player.append(playlist, files(&tracks)).await?;
            match play.and_then(|at| entries.get(at)) {
                Some(entry) => player.play_entry(playlist, *entry).await,
                None => Ok(()),
            }
        }
        Command::Open(Opened {
            paths,
            left_out: mut problems,
        }) => {
            // With none, `play_paths` would only add that there is nothing to play.
            if !paths.is_empty() {
                let Opening {
                    left_out, outcome, ..
                } = player.play_paths(turn, paths).await;
                problems.extend(left_out.iter().map(|left_out| chain(left_out)));
                if let Err(error) = outcome {
                    problems.push(chain(&error));
                }
            }
            if !problems.is_empty() {
                return Err(Failed::LeftOut(problems));
            }
            Ok(())
        }
        Command::AddFiles { paths, onto } => {
            let problems = file_drop::add(player, paths, onto).await;
            if !problems.is_empty() {
                return Err(Failed::LeftOut(problems));
            }
            Ok(())
        }
        Command::Append { playlist, tracks } => {
            player.append(playlist, files(&tracks)).await.map(drop)
        }
        Command::RenamePlaylist { playlist, name } => player.rename_playlist(playlist, name).await,
        Command::DeletePlaylist { playlist } => player.delete_playlist(playlist).await,
        Command::MovePlaylistBefore { playlist, before } => {
            player.move_playlist_before(playlist, before).await
        }
        Command::SetQuery { playlist, query } => player.set_query(playlist, query).await,
    };
    done?;
    Ok(None)
}

fn files(tracks: &[Arc<Track>]) -> Vec<PathBuf> {
    tracks
        .iter()
        .filter_map(|track| track.source.file().map(std::path::Path::to_path_buf))
        .collect()
}

#[cfg(test)]
mod tests;
