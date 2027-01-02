//! `health`: what is wrong in the library, by kind. What is wrong in the tags is worked out
//! again when the library changes; what is wrong on disk is as the last check of the files
//! found it. Choosing a finding chooses its tracks. The findings are a keyboard list, and the
//! headings are not among its rows.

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
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _,
    UniformListScrollHandle, Window, div, uniform_list,
};

use self::listing::{Listed, Row, listing};
use crate::actions::{Activate, SelectNext, SelectPrevious};
use crate::browse::{Browse, Part};
use crate::commands::{Commands, LastError};
use crate::models::Models;
use crate::presentation::{files_checked, job_text};
use crate::preview::with_tooltip;
use crate::startup::chain;
use crate::tokens;
use crate::widget::{Field, NoSettings, SettingsError, Widget};
use crate::widgets::control;
use crate::widgets::list::{self, Drawing, ListState, ListView, RowFacts};
use crate::widgets::whole_row::{self, WholeRow};

mod listing;

/// The rows of findings that stay in view however long the current one's whole text is.
const LEAST_ROWS: f32 = 3.0;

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
    /// Where each finding is in `rows`, in order, which leaves out the headings.
    findings: Vec<usize>,
    /// The current finding, by its place in `findings`.
    current: usize,
    list: ListState,
    whole: WholeRow,
    /// Shared by `Check files` and `Stop`, which take each other's place.
    check_focus: FocusHandle,
    listing: Option<Task<()>>,
    checked: Option<Checked>,
    checking: Option<Task<()>>,
    ageing: Option<Task<()>>,
    chosen: Option<Finding>,
}

impl Widget for Health {
    const ID: &'static str = "health";
    const NAME: &'static str = "Health";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.library, |this, _, cx| this.relist(cx))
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
            findings: Vec::new(),
            current: 0,
            list: ListState::new(cx),
            whole: WholeRow::default(),
            check_focus: cx.focus_handle(),
            listing: None,
            checked: None,
            checking: None,
            ageing: None,
            chosen: None,
        };
        this.relist(cx);
        this
    }
}

impl Health {
    /// Looks at the tags again, and lists them and what the last check of the files found, on
    /// the background executor.
    fn relist(&mut self, cx: &Context<Self>) {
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
                this.show(rows);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Takes `rows` as the ones listed. The current finding stays the current one when it is
    /// among them, and otherwise its place does, as far as there is one.
    fn show(&mut self, rows: Vec<Row>) {
        let was = self
            .listed(self.current)
            .map(|listed| listed.finding.clone());
        self.findings = rows
            .iter()
            .enumerate()
            .filter_map(|(at, row)| matches!(row, Row::Finding(_)).then_some(at))
            .collect();
        self.rows = Some(rows);
        let found = was.and_then(|was| {
            (0..self.findings.len())
                .find(|&at| self.listed(at).is_some_and(|listed| listed.finding == was))
        });
        self.current =
            found.unwrap_or_else(|| self.current.min(self.findings.len().saturating_sub(1)));
    }

    /// The finding at `position` among the findings.
    fn listed(&self, position: usize) -> Option<&Listed> {
        match self.rows.as_ref()?.get(*self.findings.get(position)?)? {
            Row::Finding(listed) => Some(listed),
            Row::Heading(_) => None,
        }
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = self.findings.len().checked_sub(1) {
            self.go_to((self.current + 1).min(last), cx);
        }
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        if !self.findings.is_empty() {
            self.go_to(self.current.saturating_sub(1), cx);
        }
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
                        this.relist(cx);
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
                .track_focus(&self.check_focus)
                .disabled(stopper.is_none())
                .on_click(move |_, _, _| {
                    if let Some(stopper) = &stopper {
                        stopper.stop();
                    }
                })
        } else {
            Button::new("health-check")
                .label("Check files")
                .track_focus(&self.check_focus)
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
                .on_click(cx.listener(|this, click: &ClickEvent, window, cx| {
                    this.choose(None, cx);
                    // The button goes, and would take the keyboard focus with it.
                    if matches!(click, ClickEvent::Keyboard(_)) {
                        window.focus(this.list.focus_handle(), cx);
                    }
                }))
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

    fn row(&self, index: usize, (window, cx): Drawing<'_, '_, Self>) -> Option<AnyElement> {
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
                .role(Role::Heading)
                .aria_label(title.clone())
                .test_support()
                .into_any_element(),
            Row::Finding(listed) => {
                let is_chosen = is_chosen(self.chosen.as_ref(), &listed.finding);
                let chosen = listed.clone();
                let position = self.findings.binary_search(&index).ok()?;
                let facts = RowFacts {
                    name: listed.name.clone(),
                    position,
                    selected: is_chosen,
                };
                let row = with_tooltip(row, listed.whole.clone())
                    .when(is_chosen, |row| row.bg(selected))
                    .hover(move |style| style.bg(hover))
                    .pl(tokens::SPACE_3)
                    .child(
                        div()
                            .min_w_0()
                            .child(Label::new(listed.label.clone()).truncate()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.current = position;
                        this.reveal(position);
                        this.choose(Some(chosen.clone()), cx);
                        cx.notify();
                    }));
                list::row(row, self, facts, window, cx)
                    .test_support()
                    .into_any_element()
            }
        })
    }
}

impl ListView for Health {
    fn list(&self) -> &ListState {
        &self.list
    }

    fn list_mut(&mut self) -> &mut ListState {
        &mut self.list
    }

    /// The rows are the last listing, which [`Health::show`] replaces whole.
    fn sync(&mut self, _: &App) {}

    fn len(&self) -> usize {
        self.findings.len()
    }

    fn current(&self) -> Option<usize> {
        (!self.findings.is_empty()).then_some(self.current)
    }

    /// Chooses the finding gone to and, unlike a click, never takes the choice back: not at the
    /// chosen finding, and not at one about no track.
    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(listed) = self.listed(position).cloned() else {
            return;
        };
        self.current = position;
        self.reveal(position);
        if listed.files.is_some() && self.chosen.as_ref() != Some(&listed.finding) {
            self.choose(Some(listed), cx);
        }
        cx.notify();
    }

    fn reveal(&self, position: usize) {
        // The first finding brings its heading back with it.
        let row = match position {
            0 => Some(&0),
            position => self.findings.get(position),
        };
        if let Some(&row) = row {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn page_from(&self, from: usize, forward: bool) -> usize {
        let page = list::rows_per_page(&self.scroll);
        page_over(&self.findings, from, page, forward)
    }
}

/// The finding a page of `page` rows after `from`, or before it when `forward` is not set.
/// `findings` says which row each finding is in, so that a page counts the headings between
/// them. It moves by one finding at least.
fn page_over(findings: &[usize], from: usize, page: usize, forward: bool) -> usize {
    let Some(&row) = findings.get(from) else {
        return from;
    };
    if forward {
        let within = findings.partition_point(|&at| at <= row + page);
        within.saturating_sub(1).max(from + 1)
    } else {
        let before = row.saturating_sub(page);
        let first = findings.partition_point(|&at| at < before);
        first.min(from.saturating_sub(1))
    }
}

/// Whether the row of `finding` is the chosen one.
fn is_chosen(chosen: Option<&Finding>, finding: &Finding) -> bool {
    chosen == Some(finding)
}

impl Render for Health {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.rows.as_ref().map_or(0, Vec::len);
        let nothing = self.rows.as_ref().is_some_and(Vec::is_empty);
        // The files are not known to be fine until they have been checked.
        let none = if self.checked.is_some() {
            "No problems found"
        } else {
            "No problems found in the tags"
        };
        let rows = uniform_list(
            "health-rows",
            count,
            cx.processor(|this, range: Range<usize>, window, cx| {
                range
                    .filter_map(|index| this.row(index, (window, cx)))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let findings = div()
            .id("findings")
            .flex_1()
            .min_h(tokens::ROW_HEIGHT * LEAST_ROWS)
            .child(rows);
        let findings = list::keyed(findings, self, "Health", "Findings".into(), (window, cx))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            // Enter does nothing here, and is kept from a `global` binding.
            .on_action(|_: &Activate, _, _| {});
        let findings = whole_row::keyed(findings, |health: &Self| &health.whole, cx);
        let current = self
            .list
            .focus_handle()
            .is_focused(window)
            .then(|| Some((self.current, self.listed(self.current)?.whole.clone())))
            .flatten();
        // Takes what the findings leave, and scrolls rather than push them out of the tab.
        let whole = current
            .map(|(position, whole)| self.whole.show(position, whole, cx).px(tokens::SPACE_2));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.bar(cx))
            .when(nothing, |tab| {
                tab.child(div().px(tokens::SPACE_2).child(Label::new(none)))
            })
            .child(findings)
            .children(whole)
    }
}

#[cfg(test)]
mod keyboard_tests;
#[cfg(test)]
mod tests;
