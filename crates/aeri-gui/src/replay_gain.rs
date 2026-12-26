//! The one loudness scan: asked for in [`dialog`], mentioned by `status`, and its result
//! written through the [`preview`].
//!
//! The result is held until it is written or dismissed, and no other scan starts meanwhile.

pub(crate) mod dialog;

use std::sync::Arc;

use aeri_core::{ChangeSet, Job};
use aeri_player::{ReplayGainPlan, ReplayGainReport};
use gpui_kit::{App, Context, Entity, Window};

use crate::commands::{Commands, LastError};
use crate::presentation::Scanned;
use crate::preview::{self, Written};

/// Where the scan is.
enum State {
    Idle,
    Running,
    /// Ended, and not yet written or dismissed.
    Ended(Ended),
}

/// What is left of a scan once it has ended.
struct Ended {
    said: Scanned,
    /// `None` when there is nothing to write, and so nothing that another scan would lose.
    changes: Option<ChangeSet>,
}

pub(crate) struct Scan {
    commands: Commands,
    jobs: Entity<Arc<[Job]>>,
    error: Entity<LastError>,
    state: State,
}

impl Scan {
    pub(crate) const fn new(
        commands: Commands,
        jobs: Entity<Arc<[Job]>>,
        error: Entity<LastError>,
    ) -> Self {
        Self {
            commands,
            jobs,
            error,
            state: State::Idle,
        }
    }

    /// Why another scan cannot start now, if it cannot.
    pub(crate) const fn blocked(&self) -> Option<&'static str> {
        match &self.state {
            State::Running => Some("A ReplayGain scan is already running."),
            State::Ended(Ended {
                changes: Some(_), ..
            }) => Some("Review or dismiss the last ReplayGain scan first."),
            State::Idle | State::Ended(Ended { changes: None, .. }) => None,
        }
    }

    /// What to say of the scan that has ended, and whether it has values to review.
    pub(crate) const fn ended(&self) -> Option<(&Scanned, bool)> {
        match &self.state {
            State::Ended(ended) => Some((&ended.said, ended.changes.is_some())),
            State::Idle | State::Running => None,
        }
    }

    /// Measures `plan`, unless another scan is [`blocked`](Self::blocked) it.
    pub(crate) fn start(&mut self, plan: ReplayGainPlan, cx: &mut Context<Self>) {
        if self.blocked().is_some() {
            return;
        }
        if plan.is_empty() {
            self.state = State::Ended(Ended {
                said: Scanned::nothing_to_measure(),
                changes: None,
            });
            cx.notify();
            return;
        }
        self.state = State::Running;
        cx.notify();
        let answer = self.commands.measure(plan, cx);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // Fails only when the model is gone, and then nothing reads the answer.
            this.update(cx, |this, cx| this.finished(answer, cx))
        })
        .detach();
    }

    fn finished(
        &mut self,
        answer: Option<Result<ReplayGainReport, aeri_player::PlayerError>>,
        cx: &mut Context<Self>,
    ) {
        self.state = match answer {
            Some(Ok(report)) => {
                let changes = report.changes();
                State::Ended(Ended {
                    said: Scanned::of(&report, changes.is_empty()),
                    changes: (!changes.is_empty()).then_some(changes),
                })
            }
            Some(Err(error)) => {
                let message = crate::startup::chain(&error).into();
                self.error.update(cx, |error, cx| {
                    *error = Some(message);
                    cx.notify();
                });
                State::Idle
            }
            // The player is released: aeri is quitting.
            None => State::Idle,
        };
        cx.notify();
    }

    /// Forgets the scan that has ended, and its values.
    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Ended(_)) {
            self.state = State::Idle;
            cx.notify();
        }
    }
}

/// Opens the preview of the values `scan` holds. Cancel keeps them; a write forgets them.
pub(crate) fn review(scan: &Entity<Scan>, window: &mut Window, cx: &mut App) {
    let (changes, commands, jobs) = {
        let scan = scan.read(cx);
        let State::Ended(Ended {
            changes: Some(changes),
            ..
        }) = &scan.state
        else {
            return;
        };
        (changes.clone(), scan.commands.clone(), scan.jobs.clone())
    };
    let preview = preview::open(changes, &commands, &jobs, window, cx);
    scan.update(cx, |_, cx| {
        cx.subscribe(&preview, |scan, _, _: &Written, cx| scan.dismiss(cx))
            .detach();
    });
}

#[cfg(test)]
mod tests;
