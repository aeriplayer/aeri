//! `health`: what is wrong in the library, by kind. What is wrong in the tags is worked out
//! again when the library changes; what is wrong on disk is as the last check of the files
//! found it. Choosing a finding chooses its tracks.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aeri_player::{Finding, Job, JobKind, Snapshot, tag_findings};
use aeri_script::Fallbacks;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window, div, uniform_list,
};

use self::listing::{Listed, Row, listing};
use crate::browse::{Browse, Part};
use crate::commands::{Commands, LastError};
use crate::models::Models;
use crate::presentation::{files_checked, job_text};
use crate::preview::with_tooltip;
use crate::startup::chain;
use crate::tokens;
use crate::widget::{SettingsError, Widget};
use crate::widgets::control;

mod listing;

/// How often the line that says when the files were checked is drawn again.
const AGE_EVERY: Duration = Duration::from_secs(60);

/// What the last check of the files found.
struct Checked {
    findings: Arc<[Finding]>,
    stopped: bool,
    at: SystemTime,
}

pub(crate) struct Health {
    browse: Entity<Browse>,
    library: Entity<Arc<Snapshot>>,
    jobs: Entity<Arc<[Job]>>,
    commands: Commands,
    error: Entity<LastError>,
    scroll: UniformListScrollHandle,
    /// `None` until the tags have been looked at for the first time.
    rows: Option<Vec<Row>>,
    listing: Option<Task<()>>,
    checked: Option<Checked>,
    checking: Option<Task<()>>,
    ageing: Option<Task<()>>,
    chosen: Option<Finding>,
}

impl Widget for Health {
    const ID: &'static str = "health";
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.library, |this, _, cx| this.list(cx))
            .detach();
        cx.observe(&models.jobs, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            browse: models.browse.clone(),
            library: models.library.clone(),
            jobs: models.jobs.clone(),
            commands: models.commands.clone(),
            error: models.error.clone(),
            scroll: UniformListScrollHandle::new(),
            rows: None,
            listing: None,
            checked: None,
            checking: None,
            ageing: None,
            chosen: None,
        };
        this.list(cx);
        this
    }
}

impl Health {
    /// Looks at the tags again, and lists them and what the last check of the files found, on
    /// the background executor.
    fn list(&mut self, cx: &Context<Self>) {
        let library = Arc::clone(self.library.read(cx));
        let files = self
            .checked
            .as_ref()
            .map(|checked| Arc::clone(&checked.findings));
        self.listing = Some(cx.spawn(async move |this, cx| {
            let rows = cx
                .background_spawn(async move {
                    let tags = tag_findings(&library);
                    let files = files.iter().flat_map(|files| files.iter());
                    listing(tags.iter().chain(files), &library)
                })
                .await;
            this.update(cx, |this, cx| {
                this.rows = Some(rows);
                cx.notify();
            })
            .ok();
        }));
    }

    fn check_files(&mut self, cx: &mut Context<Self>) {
        let check = self.commands.check_files(cx);
        self.checking = Some(cx.spawn(async move |this, cx| {
            let answer = check.await;
            this.update(cx, |this, cx| {
                this.checking = None;
                match answer {
                    Some(Ok(report)) => {
                        this.checked = Some(Checked {
                            findings: report.findings.into(),
                            stopped: report.stopped,
                            at: SystemTime::now(),
                        });
                        this.age(cx);
                        this.list(cx);
                    }
                    Some(Err(error)) => this.error.update(cx, |last, cx| {
                        *last = Some(chain(&error).into());
                        cx.notify();
                    }),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn age(&mut self, cx: &Context<Self>) {
        self.ageing = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AGE_EVERY).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    /// Chooses the tracks of `listed`, or nothing when it is `None`, is already chosen, or is
    /// about no track.
    fn choose(&mut self, listed: Option<Listed>, cx: &mut Context<Self>) {
        let listed = listed.filter(|listed| self.chosen.as_ref() != Some(&listed.finding));
        let (chosen, files) = match listed {
            Some(Listed {
                finding,
                files: Some(files),
                ..
            }) => (Some(finding), Some(files)),
            _ => (None, None),
        };
        // Choosing nothing over nothing would still bring the selection back on screen.
        if self.chosen.is_none() && chosen.is_none() {
            return;
        }
        self.chosen = chosen;
        let part = Part::Health(cx.entity_id());
        self.browse
            .update(cx, |browse, cx| browse.choose_files(part, files, cx));
        cx.notify();
    }

    /// The buttons, and what the check of the files is doing or found.
    fn bar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let job = self
            .jobs
            .read(cx)
            .iter()
            .find(|job| job.kind == JobKind::FileCheck)
            .filter(|_| self.checking.is_some());
        let check = if self.checking.is_some() {
            let stopper = job.and_then(|job| job.stopper.clone());
            Button::new("health-stop")
                .label("Stop")
                .disabled(stopper.is_none())
                .on_click(move |_, _, _| {
                    if let Some(stopper) = &stopper {
                        stopper.stop();
                    }
                })
        } else {
            Button::new("health-check")
                .label("Check files")
                .on_click(cx.listener(|this, _, _, cx| this.check_files(cx)))
        };
        let said = job.map(|job| job_text(job).to_string()).or_else(|| {
            self.checked.as_ref().map(|checked| {
                let ago = SystemTime::now()
                    .duration_since(checked.at)
                    .unwrap_or_default();
                files_checked(ago, checked.stopped)
            })
        });
        let clear = self.chosen.is_some().then(|| {
            Button::new("health-clear")
                .label("Clear")
                .xsmall()
                .on_click(cx.listener(|this, _, _, cx| this.choose(None, cx)))
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(tokens::SPACE_2)
            .px(tokens::SPACE_2)
            .text_size(tokens::TEXT_SMALL)
            .child(control(check.xsmall()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(said.map(|said| Label::new(SharedString::from(said)).truncate())),
            )
            .children(clear.map(control))
    }

    fn row(&self, index: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (selected, hover, muted) =
            (theme.list_active, theme.list_hover, theme.muted_foreground);
        let row = div()
            .id(("finding", index))
            .w_full()
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .px(tokens::SPACE_2);
        Some(match self.rows.as_ref()?.get(index)? {
            Row::Heading(title) => row
                .text_color(muted)
                .text_size(tokens::TEXT_SMALL)
                .child(Label::new(title.clone()).truncate())
                .into_any_element(),
            Row::Finding(listed) => {
                let is_chosen = is_chosen(self.chosen.as_ref(), &listed.finding);
                let chosen = listed.clone();
                with_tooltip(row, listed.whole.clone())
                    .when(is_chosen, |row| row.bg(selected))
                    .hover(move |style| style.bg(hover))
                    .pl(tokens::SPACE_3)
                    .child(
                        div()
                            .min_w_0()
                            .child(Label::new(listed.label.clone()).truncate()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose(Some(chosen.clone()), cx);
                    }))
                    .into_any_element()
            }
        })
    }
}

/// Whether the row of `finding` is the chosen one.
fn is_chosen(chosen: Option<&Finding>, finding: &Finding) -> bool {
    chosen == Some(finding)
}

impl Render for Health {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.rows.as_ref().map_or(0, Vec::len);
        let nothing = self.rows.as_ref().is_some_and(Vec::is_empty);
        // The files are not known to be fine until they have been checked.
        let none = if self.checked.is_some() {
            "No problems found"
        } else {
            "No problems found in the tags"
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.bar(cx))
            .when(nothing, |tab| {
                tab.child(div().px(tokens::SPACE_2).child(Label::new(none)))
            })
            .child(
                uniform_list(
                    "health-rows",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|index| this.row(index, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1(),
            )
    }
}

#[cfg(test)]
mod tests;
