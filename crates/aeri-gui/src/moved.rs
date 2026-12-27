//! The tracks whose files may have moved, which `status` mentions and [`dialog`] puts back.
//!
//! They are asked for again when the library or the playlists change, but not while a scan runs:
//! it has yet to reconnect what it can by itself.

pub(crate) mod dialog;

use std::path::PathBuf;
use std::sync::Arc;

use aeri_player::{DoubtfulMatch, Job, JobKind, PlayerState, Snapshot};
use gpui_kit::{Context, Entity, SharedString};

use crate::commands::{Commands, LastError};
use crate::presentation::left_behind;
use crate::startup::chain;

pub(crate) struct Moved {
    jobs: Entity<Arc<[Job]>>,
    commands: Commands,
    error: Entity<LastError>,
    matches: Arc<[DoubtfulMatch]>,
    /// How many entries the playlists held when last looked at: only a held track is listed.
    entries: usize,
    /// Something has changed since the matches were asked for.
    stale: bool,
    asking: bool,
}

/// The models and handles [`Moved`] works with.
pub(crate) struct Sources {
    pub(crate) library: Entity<Arc<Snapshot>>,
    pub(crate) session: Entity<PlayerState>,
    pub(crate) jobs: Entity<Arc<[Job]>>,
    pub(crate) commands: Commands,
    pub(crate) error: Entity<LastError>,
}

fn entries(state: &PlayerState) -> usize {
    state
        .playlists
        .iter()
        .map(|list| list.entries().len())
        .sum()
}

impl Moved {
    pub(crate) fn new(sources: Sources, cx: &mut Context<Self>) -> Self {
        let Sources {
            library,
            session,
            jobs,
            commands,
            error,
        } = sources;
        cx.observe(&library, |this, _, cx| this.ask_again(cx))
            .detach();
        cx.observe(&jobs, |this, _, cx| this.ask(cx)).detach();
        cx.observe(&session, |this, session, cx| {
            let now = entries(session.read(cx));
            if now != this.entries {
                this.entries = now;
                this.ask_again(cx);
            }
        })
        .detach();
        let mut moved = Self {
            entries: entries(session.read(cx)),
            jobs,
            commands,
            error,
            matches: Arc::default(),
            stale: false,
            asking: false,
        };
        moved.ask_again(cx);
        moved
    }

    /// Every doubtful match, the dismissed ones left out.
    pub(crate) fn mentioned(&self) -> impl Iterator<Item = &DoubtfulMatch> {
        self.matches.iter().filter(|found| !found.dismissed)
    }

    fn ask_again(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        self.ask(cx);
    }

    /// Asks for the matches if they are stale, one question at a time.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let scanning = self
            .jobs
            .read(cx)
            .iter()
            .any(|job| matches!(job.kind, JobKind::Scan { .. }));
        if !self.stale || self.asking || scanning {
            return;
        }
        self.stale = false;
        self.asking = true;
        let answer = self.commands.doubtful_matches(cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // Fails only when the model is gone, and then nothing reads the answer.
            this.update(cx, |this, cx| {
                this.asking = false;
                match answer {
                    Some(Ok(matches)) => {
                        this.matches = matches.into();
                        cx.notify();
                    }
                    Some(Err(error)) => this.fail(chain(&error), cx),
                    None => {}
                }
                this.ask(cx);
            })
        })
        .detach();
    }

    /// Moves each track to the file chosen for it, and says so if some could not be.
    fn accept(&self, chosen: Vec<(PathBuf, PathBuf)>, cx: &mut Context<Self>) {
        let asked = chosen.len();
        let answer = self.commands.accept_matches(chosen, cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| {
                match answer {
                    Some(Ok(moved)) if moved.len() < asked => {
                        this.fail(left_behind(asked - moved.len(), asked), cx);
                    }
                    Some(Err(error)) => this.fail(chain(&error), cx),
                    Some(Ok(_)) | None => {}
                }
                this.ask_again(cx);
            })
        })
        .detach();
    }

    /// Stops mentioning the tracks at `paths`.
    fn dismiss(&self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let answer = self.commands.dismiss_matches(paths, cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| {
                if let Some(Err(error)) = answer {
                    this.fail(chain(&error), cx);
                }
                this.ask_again(cx);
            })
        })
        .detach();
    }

    fn fail(&self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let message = message.into();
        self.error.update(cx, |error, cx| {
            *error = Some(message);
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests;
