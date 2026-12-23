//! `status`: what the engine is doing, a format for the track loaded, each job that has run for
//! a second with its progress and, when a caller started it, a Stop button, and the last command's
//! error until the next one succeeds.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::{Job, JobId, Stopper};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window,
    div,
};
use serde::Deserialize;

use crate::commands::LastError;
use crate::models::Models;
use crate::presentation::{job_text, status_text};
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

/// How long a job runs before it is shown: aeri's own writes can set off a rescan, and each
/// edit would flash a message.
const SHOW_JOB_AFTER: Duration = Duration::from_secs(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
}

pub(crate) struct Status {
    format: Format,
    playback: Entity<PlaybackState>,
    error: Entity<LastError>,
    jobs: Entity<Arc<[Job]>>,
    /// The listed jobs, and whether each has run long enough to be shown.
    seen: HashMap<JobId, bool>,
    /// What was last drawn, so that the position alone does not redraw the bar.
    drawn: String,
    drawn_jobs: Vec<DrawnJob>,
}

#[derive(PartialEq)]
struct DrawnJob {
    text: SharedString,
    stopper: Option<Stopper>,
}

impl Widget for Status {
    const ID: &'static str = "status";
    type Settings = Format;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Format, SettingsError> {
        let File { format } = widget::read(table)?;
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
        let drawn = status_text(&format, models.playback.read(cx));
        let mut status = Self {
            format,
            playback: models.playback.clone(),
            error: models.error.clone(),
            jobs: models.jobs.clone(),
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
                text: job_text(job).into(),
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
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(tokens::SPACE_3)
            .px(tokens::SPACE_2)
            .border_t_1()
            .border_color(theme.border)
            .text_size(tokens::TEXT_SMALL)
            .child(SharedString::from(self.drawn.clone()))
            .children(
                self.drawn_jobs
                    .iter()
                    .enumerate()
                    .map(|(index, job)| draw_job(index, job)),
            )
            .when_some(self.error.read(cx).clone(), |bar, message| {
                bar.child(div().text_color(danger).child(message))
            })
    }
}

fn draw_job(index: usize, job: &DrawnJob) -> impl IntoElement {
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(tokens::SPACE_2)
        .child(div().min_w_0().truncate().child(job.text.clone()))
        .when_some(job.stopper.clone(), |shown, stopper| {
            let button = Button::new(("stop-job", index))
                .label("Stop")
                .xsmall()
                .on_click(move |_, _, _| stopper.stop());
            let slot = div().flex_none();
            #[cfg(test)]
            let slot =
                gpui_kit::InteractiveElement::debug_selector(slot, || format!("stop-job-{index}"));
            shown.child(slot.child(button))
        })
}

#[cfg(test)]
mod tests;
