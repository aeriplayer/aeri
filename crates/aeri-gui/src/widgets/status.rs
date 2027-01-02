//! `status`: what the engine is doing, a format for the track loaded, each job that has run for
//! a second with its progress and, when a caller started it, a Stop button, how many tracks may
//! have moved, with the button that opens the dialog over them, what the last `ReplayGain` scan
//! measured, with the buttons that review and dismiss it, and the last command's error until the
//! next one succeeds.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::{Job, JobId, Stopper};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Div, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, relative,
};
use serde::Deserialize;

use crate::commands::LastError;
use crate::models::Models;
use crate::moved::{Moved, dialog};
use crate::presentation::{JobText, Scanned, job_text, may_have_moved, status_text};
use crate::preview::with_tooltip;
use crate::replay_gain::{self, Scan};
use crate::tokens;
use crate::widget::{self, Field, Kind, SettingsError, Widget};
use crate::widgets::{control, reading};

/// How long a job runs before it is shown: aeri's own writes can set off a rescan, and each
/// edit would flash a message.
const SHOW_JOB_AFTER: Duration = Duration::from_secs(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    format: String,
}

pub(crate) struct Status {
    format: Format,
    playback: Entity<PlaybackState>,
    error: Entity<LastError>,
    jobs: Entity<Arc<[Job]>>,
    moved: Entity<Moved>,
    replay_gain: Entity<Scan>,
    /// The listed jobs, and whether each has run long enough to be shown.
    seen: HashMap<JobId, bool>,
    /// What was last drawn, so that the position alone does not redraw the bar.
    drawn: String,
    drawn_jobs: Vec<DrawnJob>,
}

#[derive(PartialEq)]
struct DrawnJob {
    id: JobId,
    text: JobText,
    stopper: Option<Stopper>,
}

impl Widget for Status {
    const ID: &'static str = "status";
    const NAME: &'static str = "Status";
    const DEFAULTS: &'static str = "format = '{codec} {samplerate} Hz | {length}'";
    const FIELDS: &'static [Field] = &[Field {
        key: "format",
        name: "Format",
        kind: Kind::Format,
    }];
    type File = File;
    type Settings = Format;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Format, SettingsError> {
        let File { format } = widget::read::<Self>(table)?;
        Format::parse(&format, fallbacks).map_err(|source| SettingsError::Script {
            key: "format",
            source,
        })
    }

    fn new(format: Format, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.playback, |this, _, cx| this.follow(cx))
            .detach();
        cx.observe(&models.error, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.jobs, |this, _, cx| this.follow_jobs(cx))
            .detach();
        cx.observe(&models.moved, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.replay_gain, |_, _, cx| cx.notify())
            .detach();
        let drawn = status_text(&format, models.playback.read(cx));
        let mut status = Self {
            format,
            playback: models.playback.clone(),
            error: models.error.clone(),
            jobs: models.jobs.clone(),
            moved: models.moved.clone(),
            replay_gain: models.replay_gain.clone(),
            seen: HashMap::new(),
            drawn,
            drawn_jobs: Vec::new(),
        };
        status.follow_jobs(cx);
        status
    }
}

impl Status {
    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = status_text(&self.format, self.playback.read(cx));
        if now != self.drawn {
            self.drawn = now;
            cx.notify();
        }
    }

    /// Starts timing each job not listed before, and forgets those no longer listed.
    fn follow_jobs(&mut self, cx: &mut Context<Self>) {
        let jobs = Arc::clone(self.jobs.read(cx));
        self.seen
            .retain(|id, _| jobs.iter().any(|job| job.id == *id));
        for job in jobs.iter() {
            if let Entry::Vacant(new) = self.seen.entry(job.id) {
                new.insert(false);
                Self::show_later(job.id, cx);
            }
        }
        self.draw_jobs(cx);
    }

    fn show_later(id: JobId, cx: &Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOW_JOB_AFTER).await;
            // Fails only when the bar is gone, and then there is nothing to show.
            this.update(cx, |this, cx| {
                if let Some(due) = this.seen.get_mut(&id) {
                    *due = true;
                    this.draw_jobs(cx);
                }
            })
        })
        .detach();
    }

    fn draw_jobs(&mut self, cx: &mut Context<Self>) {
        let now: Vec<DrawnJob> = self
            .jobs
            .read(cx)
            .iter()
            .filter(|job| self.seen.get(&job.id) == Some(&true))
            .map(|job| DrawnJob {
                id: job.id,
                text: job_text(job),
                stopper: job.stopper.clone(),
            })
            .collect();
        if now != self.drawn_jobs {
            self.drawn_jobs = now;
            cx.notify();
        }
    }
}

impl Render for Status {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let danger = theme.danger;
        let moved = self.moved.read(cx).mentioned().count();
        let scanned = self
            .replay_gain
            .read(cx)
            .ended()
            .map(|(said, reviewable)| self.draw_scanned(said, reviewable));
        let error = self.error.read(cx).clone();
        let alone =
            self.drawn_jobs.is_empty() && moved == 0 && scanned.is_none() && error.is_none();
        div()
            .id("status")
            .role(Role::Status)
            .aria_label("Status")
            .size_full()
            .flex()
            .items_center()
            .px(tokens::SPACE_2)
            .border_t_1()
            .border_color(theme.border)
            .text_size(tokens::TEXT_SMALL)
            .child(
                // Shrinking with a long path or error would cut even the one word it is while
                // stopped. Held to half, a long one leaves the buttons after it in the bar.
                div()
                    .flex_none()
                    .when(!alone, |line| line.max_w(relative(0.5)))
                    .child(Label::new(self.drawn.clone()).truncate()),
            )
            .children(self.drawn_jobs.iter().flat_map(draw_job))
            .when(moved > 0, |bar| bar.child(self.draw_moved(moved)))
            .children(scanned)
            .when_some(error, |bar, message| {
                // What a command left out can be long: the tooltip shows the rest to the
                // pointer, and the button to anyone.
                let line = apart(div().id("last-error"))
                    .role(Role::Alert)
                    // Only the color says that it is one.
                    .aria_label("Error")
                    .min_w_0()
                    .text_color(danger);
                let line = with_tooltip(line, message.clone())
                    .child(Label::new(message.clone()).truncate());
                let read = Button::new("read-error")
                    .label("Full error")
                    .xsmall()
                    .on_click(move |_, window, cx| {
                        reading::open("Error", message.clone(), window, cx);
                    });
                bar.child(line).child(control(read).pl(tokens::SPACE_2))
            })
    }
}

impl Status {
    fn draw_moved(&self, tracks: usize) -> impl IntoElement {
        let moved = self.moved.clone();
        apart(div())
            .flex_none()
            .flex()
            .items_center()
            .gap(tokens::SPACE_2)
            .child(Label::new(may_have_moved(tracks)).id("may-have-moved"))
            .child(control(
                Button::new("review-moved")
                    .label("Review…")
                    .xsmall()
                    .on_click(move |_, window, cx| dialog::open(&moved, window, cx)),
            ))
    }
}

impl Status {
    fn draw_scanned(&self, said: &Scanned, reviewable: bool) -> impl IntoElement + use<> {
        let summary = SharedString::from(said.summary.clone());
        let line = div().id("replay-gain-summary").min_w_0();
        let read = said.detail.as_ref().map(|detail| {
            // The summary is cut off too where there is more to say.
            let whole = SharedString::from(format!("{summary}\n\n{detail}"));
            Button::new("read-replay-gain")
                .label("Details")
                .xsmall()
                .on_click(move |_, window, cx| {
                    reading::open("ReplayGain scan", whole.clone(), window, cx);
                })
        });
        let line = match &said.detail {
            Some(detail) => with_tooltip(line, detail.clone().into())
                .role(Role::Group)
                .aria_label(detail.clone()),
            None => line,
        };
        let review = reviewable.then(|| {
            let scan = self.replay_gain.clone();
            Button::new("review-replay-gain")
                .label("Review")
                .xsmall()
                .on_click(move |_, window, cx| replay_gain::review(&scan, window, cx))
        });
        let scan = self.replay_gain.clone();
        let dismiss = Button::new("dismiss-replay-gain")
            .label("Dismiss")
            .xsmall()
            .on_click(move |_, _, cx| scan.update(cx, Scan::dismiss));
        apart(div())
            .min_w_0()
            .flex()
            .items_center()
            .gap(tokens::SPACE_2)
            .child(line.child(Label::new(summary).truncate()))
            .children(read.map(control))
            .children(review.map(control))
            .child(control(dismiss))
    }
}

/// `group` kept clear of what is before it in the bar, sharing out the room to spare.
fn apart<E: Styled>(group: E) -> E {
    group.ml_auto().pl(tokens::SPACE_3)
}

/// The parts of `job`, each an item of the bar itself. In a box of their own they would shrink as
/// one with the bar's other texts, and a long error would push the count and the button out of it.
fn draw_job(job: &DrawnJob) -> impl Iterator<Item = Div> + use<> {
    let id = job.id.number();
    let JobText {
        what,
        folder,
        count,
    } = job.text.clone();
    let what = apart(div())
        .flex_none()
        .child(Label::new(what).id(("job-what", id)));
    // Cut at the start, so that the folder's own name stays, and drawn against the count.
    let folder = folder.map(|folder| {
        div().min_w_0().child(
            Label::new(folder)
                .id(("job-folder", id))
                .truncate()
                .text_ellipsis_start()
                .text_right(),
        )
    });
    let count = count.map(|count| {
        div()
            .flex_none()
            .child(Label::new(count).id(("job-count", id)))
    });
    let stop = job.stopper.clone().map(|stopper| {
        let button = Button::new(("stop-job", id))
            .label("Stop")
            .xsmall()
            .on_click(move |_, _, _| stopper.stop());
        let slot = div().flex_none().pl(tokens::SPACE_2);
        #[cfg(test)]
        let slot = gpui_kit::InteractiveElement::debug_selector(slot, || format!("stop-job-{id}"));
        slot.child(control(button))
    });
    [Some(what), folder, count, stop].into_iter().flatten()
}

#[cfg(test)]
mod tests;
