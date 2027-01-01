//! The preview of a change set: each file and each changed field, before and after, or where a
//! copy of it goes and how it is made, which the user accepts or cancels. Nothing in the GUI writes
//! to a file by another way. Files the check says cannot be written block it until the user leaves
//! them out, which checks the rest again. While the change set is checked and written, the preview
//! says how far along that is, and a write can be stopped. A file that a move's plan found no
//! destination for is shown with why, and blocks it in the same way. The preview calls what
//! accepting it does by its [`Action`].

use std::collections::{BTreeSet, HashSet};
use std::iter;
use std::path::Path;
use std::sync::Arc;

use aeri_core::{
    Change, ChangeSet, FileChange, FolderNote, StayingFile, StreamSpec, TagChange, Tally,
};
use aeri_player::{
    ApplyError, ApplyReport, CheckReport, Checked, FileAction, FilePlan, Job, JobKind, PlayerError,
    StreamChange, Unplaced,
};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::label::Label;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Div, Empty, Entity, EventEmitter, FocusHandle, Global,
    InteractiveElement as _, IntoElement, ListAlignment, ListSizingBehavior, ListState,
    ParentElement as _, Pixels, Render, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Task, TestSupportExt as _, WeakEntity, Window, div, list,
    prelude::FluentBuilder as _, px,
};

use crate::actions::{SelectNext, SelectPrevious};
use crate::commands::{Answer, Commands};
use crate::presentation::job_text;
use crate::startup::chain;
use crate::tokens;
use crate::widgets::list::{self as rows_list, ListView, RowFacts};
use crate::widgets::whole_row::{self, WholeRow};

const WIDTH: Pixels = px(760.0);
const TOOLTIP_WIDTH: Pixels = px(480.0);
/// Narrower than the dialog's rows. The list takes its height from rows measured with no width
/// bounding them, so without this a note counts as one line and the rows below it are cut off.
const NAME_WIDTH: Pixels = px(160.0);
/// Drawn for a field a file does not have.
const NONE: &str = "none";
/// How much of the window's height the list may take.
const LIST_HEIGHT: f32 = 0.5;
/// The share of the window's height that the current row's whole text takes at most.
const WHOLE_HEIGHT: f32 = 0.2;
/// How far past what is in view the list measures. It is also all the list knows of its height on
/// its first frame, so it must be more than the list can take.
const OVERDRAW: Pixels = px(2000.0);

/// What accepting a preview does to its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Write,
    Rename,
    Move,
    Copy,
    Convert,
    Trash,
}

impl Action {
    /// As a button asks for it, and as a report says it was done.
    fn verbs(self) -> (&'static str, &'static str) {
        match self {
            Self::Write => ("Write", "written"),
            Self::Rename => ("Rename", "renamed"),
            // Where they move to is said after what moves.
            Self::Move | Self::Trash => ("Move", "moved"),
            Self::Copy => ("Copy", "copied"),
            Self::Convert => ("Convert", "converted"),
        }
    }
}

impl From<&FileAction> for Action {
    fn from(action: &FileAction) -> Self {
        match action {
            FileAction::Rename => Self::Rename,
            FileAction::Move { .. } => Self::Move,
            FileAction::Copy { .. } => Self::Copy,
            FileAction::Convert { .. } => Self::Convert,
        }
    }
}

/// Every preview opened, to ask whether one is writing.
#[derive(Default)]
struct Previews(Vec<WeakEntity<Preview>>);

impl Global for Previews {}

/// Whether a preview is writing to files, and so has a report to show.
pub(crate) fn writing(cx: &App) -> bool {
    cx.try_global::<Previews>().is_some_and(|opened| {
        let mut previews = opened.0.iter().filter_map(WeakEntity::upgrade);
        previews.any(|preview| preview.read(cx).writing())
    })
}

/// Opens the preview of `changes` to tags. Nothing is written until the user accepts.
pub(crate) fn open(
    changes: ChangeSet,
    commands: &Commands,
    jobs: &Entity<Arc<[Job]>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Preview> {
    let preview = cx.new(|cx| Preview::new(Arc::new(changes), commands, jobs.clone(), cx));
    let shown = preview.clone();
    let opened = cx.default_global::<Previews>();
    opened.0.retain(|preview| preview.upgrade().is_some());
    opened.0.push(preview.downgrade());
    // The window stays while a write runs, as the dialog does, or the report would be lost.
    let writing = preview.downgrade();
    window.on_window_should_close(cx, move |_, cx| {
        writing
            .upgrade()
            .is_none_or(|preview| !preview.read(cx).writing())
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = shown.read(cx);
        let title = title(state.action, state.changes.tally(), state.unplaced.len());
        // Behind a closed dialog the write would go on, and its report would be lost.
        let writing = state.writing();
        dialog
            .w(WIDTH)
            // Plain text, which is what names the dialog to a screen reader.
            .title(title)
            .child(shown.clone())
            .footer(footer(&shown, cx))
            .overlay_closable(!writing)
            .close_button(!writing)
            .on_ok({
                let preview = shown.clone();
                move |_, window, cx| {
                    preview.update(cx, |preview, cx| {
                        if preview.focus.is_focused(window) {
                            preview.accept(window, cx);
                        }
                    });
                    false
                }
            })
            .on_cancel({
                let preview = shown.clone();
                move |_, window, cx| dismiss(&preview, window, cx)
            })
    });
    // The dialog would focus its first button, and Enter would press that instead of accepting.
    let focus = preview.read(cx).focus.clone();
    focus.focus(window, cx);
    preview
}

/// Opens the preview of a rename, move or copy, as [`open`] does, with the files that have no
/// destination.
pub(crate) fn open_plan(
    (action, plan): (Action, FilePlan),
    commands: &Commands,
    jobs: &Entity<Arc<[Job]>>,
    window: &mut Window,
    cx: &mut App,
) {
    let preview = open(plan.changes, commands, jobs, window, cx);
    preview.update(cx, |preview, cx| {
        preview.planned(action, plan.unplaced, cx);
    });
}

/// Opens the preview of `changes` that move files and folders to the Trash, as [`open`] does.
pub(crate) fn open_trash(
    changes: ChangeSet,
    commands: &Commands,
    jobs: &Entity<Arc<[Job]>>,
    window: &mut Window,
    cx: &mut App,
) {
    let preview = open(changes, commands, jobs, window, cx);
    preview.update(cx, |preview, cx| {
        preview.planned(Action::Trash, Box::default(), cx);
    });
}

/// The write has changed at least one file, so what was planned from the files' tags is stale.
pub(crate) struct Written;

/// Whether the dialog may close by itself. After a write it takes every dialog with it instead,
/// since what lies under it was planned from tags the files no longer have.
fn dismiss(preview: &Entity<Preview>, window: &mut Window, cx: &mut App) -> bool {
    match &preview.read(cx).stage {
        Stage::Writing => false,
        Stage::Done(report) if !report.applied.is_empty() => {
            window.close_all_dialogs(cx);
            false
        }
        Stage::Checking | Stage::Checked(_) | Stage::Done(_) | Stage::Failed => true,
    }
}

fn footer(preview: &Entity<Preview>, cx: &App) -> DialogFooter {
    let state = preview.read(cx);
    let all = state.changes.tally();
    // `None` once there is nothing left to accept.
    let (failed, unplaced, ready) = match &state.stage {
        Stage::Checking | Stage::Writing => (Tally::default(), 0, Some(false)),
        Stage::Checked(report) => {
            let failed = report.files.iter().filter(|file| file.result.is_err());
            let failed = state.changes.tally_of(failed.map(|file| &*file.path));
            (failed, state.unplaced.len(), Some(state.may_write()))
        }
        Stage::Done(_) | Stage::Failed => (Tally::default(), 0, None),
    };
    let mut blocked = failed;
    blocked.files += unplaced;
    let is_blocked = blocked != Tally::default();
    let leave_out = is_blocked.then(|| {
        let preview = preview.clone();
        Button::new("leave-out")
            .label(leave_out_label(blocked))
            // There would be nothing left to write.
            .disabled(failed == all)
            .on_click(move |_, window, cx| {
                preview.update(cx, |preview, cx| preview.leave_out(window, cx));
            })
    });
    let blocked = is_blocked.then(|| {
        Label::new(cannot_be_written(state.action, blocked))
            .flex_1()
            .min_w_0()
            .text_color(cx.theme().danger)
    });
    let progress = state.progress(cx).map(|progress| {
        Label::new(progress)
            .flex_1()
            .min_w_0()
            .text_color(cx.theme().muted_foreground)
    });
    // One button throughout, so that the focus stays on it from Stop to Close.
    let cancel = Button::new("cancel-preview");
    let cancel = if state.writing() {
        // The player lists the write, with the way to stop it, shortly after it is asked for.
        let stopper = state.job(cx).and_then(|job| job.stopper.clone());
        cancel
            .label("Stop")
            .disabled(stopper.is_none())
            .when_some(stopper, |cancel, stopper| {
                cancel.on_click(move |_, _, _| stopper.stop())
            })
    } else {
        let preview = preview.clone();
        cancel
            .label(if ready.is_some() { "Cancel" } else { "Close" })
            .on_click(move |_, window, cx| {
                if dismiss(&preview, window, cx) {
                    window.close_dialog(cx);
                }
            })
    };
    // Once every file has been left out there is nothing to write.
    let action = state.action;
    let accept = ready.filter(|_| all != Tally::default()).map(|ready| {
        let preview = preview.clone();
        Button::new("accept-preview")
            .label(write_label(action, all))
            .disabled(!ready)
            .on_click(move |_, window, cx| {
                preview.update(cx, |preview, cx| preview.accept(window, cx));
            })
    });
    DialogFooter::new()
        .children(progress)
        .children(blocked)
        .children(leave_out)
        .child(cancel)
        .children(accept)
}

/// Where the change set is.
enum Stage {
    Checking,
    Checked(CheckReport),
    Writing,
    Done(ApplyReport),
    /// There is no report, and the first row says why.
    Failed,
}

pub(crate) struct Preview {
    action: Action,
    changes: Arc<ChangeSet>,
    /// The files of a move that have no destination, until the user leaves them out.
    unplaced: Box<[Unplaced]>,
    commands: Commands,
    jobs: Entity<Arc<[Job]>>,
    stage: Stage,
    rows: Vec<Row>,
    /// Holds the height of each row, so it is told whenever `rows` changes.
    list: ListState,
    /// The keyboard focus of the rows, which is not `focus`: Enter on a row writes nothing.
    rows_focus: rows_list::ListState,
    whole: WholeRow,
    /// The row the keys move from.
    current: usize,
    /// Has the focus while no button does: when the dialog opens, and when the button that had it
    /// goes. Enter accepts only from here.
    focus: FocusHandle,
    /// Dropped with the dialog, which ends the check.
    check: Task<()>,
}

/// One row of the list: a line, but for a note, which wraps.
#[derive(PartialEq, Eq)]
enum Row {
    File(SharedString),
    /// Where the file above moves to.
    To(SharedString),
    Field {
        name: SharedString,
        /// `None` when the file does not have the field.
        before: Option<SharedString>,
        after: Option<SharedString>,
    },
    /// What the check says of the file above.
    Note(Tone, SharedString),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Warning,
    Error,
}

impl Row {
    /// What a screen reader calls the row. It says in words what the row shows by an arrow or a
    /// color.
    fn name(&self) -> SharedString {
        match self {
            Self::File(path) => path.clone(),
            Self::To(to) => format!("To {to}").into(),
            Self::Field {
                name,
                before,
                after,
            } => {
                let (before, after) = (or_none(before.as_ref()), or_none(after.as_ref()));
                format!("{name}: before {before}, after {after}").into()
            }
            Self::Note(Tone::Plain, note) => note.clone(),
            Self::Note(Tone::Warning, note) => format!("Warning: {note}").into(),
            Self::Note(Tone::Error, note) => format!("Error: {note}").into(),
        }
    }

    /// All the row shows, none of it cut off.
    fn whole(&self) -> SharedString {
        match self {
            Self::File(path) => path.clone(),
            Self::To(to) => format!("→ {to}").into(),
            Self::Field {
                name,
                before,
                after,
            } => format!("{name}: {}", change_text(before.as_ref(), after.as_ref())).into(),
            Self::Note(_, note) => note.clone(),
        }
    }
}

fn or_none(value: Option<&SharedString>) -> &str {
    value.map_or(NONE, SharedString::as_str)
}

fn change_text(before: Option<&SharedString>, after: Option<&SharedString>) -> String {
    format!("{} → {}", or_none(before), or_none(after))
}

/// Where the row at `at` of `was` is in `now`, which is `was` with rows put between.
fn moved_to(was: &[Row], now: &[Row], at: usize) -> usize {
    let mut rest = now.iter().enumerate();
    was.iter()
        .take(at + 1)
        .map_while(|row| rest.find(|(_, other)| *other == row))
        .last()
        .map_or(0, |(found, _)| found)
}

impl ListView for Preview {
    fn list(&self) -> &rows_list::ListState {
        &self.rows_focus
    }

    fn list_mut(&mut self) -> &mut rows_list::ListState {
        &mut self.rows_focus
    }

    fn sync(&mut self, _: &App) {}

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn current(&self) -> Option<usize> {
        (!self.rows.is_empty()).then_some(self.current)
    }

    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        self.current = position;
        self.reveal(position);
        cx.notify();
    }

    fn reveal(&self, position: usize) {
        self.list.scroll_to_reveal_item(position);
    }

    /// A page is the rows wholly in view, which differ in height.
    fn page_from(&self, from: usize, forward: bool) -> usize {
        let bottom = self.list.viewport_bounds().bottom();
        let top = self.list.logical_scroll_top().item_ix;
        let page = (top..self.rows.len())
            .take_while(|&row| {
                let bounds = self.list.bounds_for_item(row);
                bounds.is_some_and(|bounds| bounds.bottom() <= bottom)
            })
            .count()
            .max(1);
        if forward {
            from + page
        } else {
            from.saturating_sub(page)
        }
    }
}

impl EventEmitter<Written> for Preview {}

impl Preview {
    fn new(
        changes: Arc<ChangeSet>,
        commands: &Commands,
        jobs: Entity<Arc<[Job]>>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        let check = Self::check(&changes, commands, cx);
        let rows = change_rows(&changes, &[]);
        Self {
            list: ListState::new(rows.len(), ListAlignment::Top, OVERDRAW),
            rows_focus: rows_list::ListState::new(cx),
            whole: WholeRow::default(),
            current: 0,
            rows,
            action: Action::Write,
            changes,
            unplaced: Box::default(),
            commands: commands.clone(),
            jobs,
            stage: Stage::Checking,
            focus: cx.focus_handle(),
            check,
        }
    }

    /// Takes what a plan says besides its changes, before the check answers.
    fn planned(&mut self, action: Action, unplaced: Box<[Unplaced]>, cx: &mut Context<Self>) {
        self.action = action;
        self.show(rows(&unplaced, &self.changes, &[]));
        self.unplaced = unplaced;
        cx.notify();
    }

    /// Asks for a check of `changes`, and takes its answer. Dropping the task ends the check.
    fn check(changes: &Arc<ChangeSet>, commands: &Commands, cx: &mut Context<Self>) -> Task<()> {
        let check = commands.check(Arc::clone(changes), cx);
        cx.spawn(async move |preview, cx| {
            let answer = check.await;
            // There is no one to tell once the dialog has gone.
            let _gone = preview.update(cx, |preview, cx| preview.checked(answer, cx));
        })
    }

    /// Drops the files the check says cannot be written, and checks the rest again. A move is
    /// planned again first, since what goes along with a folder's files depends on all of them.
    fn leave_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Checked(report) = &self.stage else {
            return;
        };
        let moves = self.changes.files().iter().any(|file| {
            matches!(
                file.change(),
                Change::Move { .. } | Change::FolderName { .. }
            )
        });
        // The button that was pressed goes with the files.
        self.focus.focus(window, cx);
        // They are in no change set, so there is nothing to take them out of.
        self.unplaced = Box::default();
        if !moves {
            let rest = report.writable_part(&self.changes);
            self.recheck(rest, cx);
            return;
        }
        let left_out = report
            .files
            .iter()
            .filter(|file| file.result.is_err())
            .map(|file| file.path.clone())
            .collect();
        let planned = self
            .commands
            .leave_out(Arc::clone(&self.changes), left_out, cx);
        self.stage = Stage::Checking;
        self.check = cx.spawn(async move |preview, cx| {
            let answer = planned.await;
            // There is no one to tell once the dialog has gone.
            let _gone = preview.update(cx, |preview, cx| {
                match answer.unwrap_or(Err(PlayerError::Stopped)) {
                    Ok(rest) => preview.recheck(rest, cx),
                    Err(error) => {
                        preview.fail(&error);
                        cx.notify();
                    }
                }
            });
        });
        cx.notify();
    }

    /// Shows `rest` in place of the change set, and checks it.
    fn recheck(&mut self, rest: ChangeSet, cx: &mut Context<Self>) {
        let rest = Arc::new(rest);
        self.show(rows(&self.unplaced, &rest, &[]));
        let check = Self::check(&rest, &self.commands, cx);
        drop(std::mem::replace(&mut self.check, check));
        self.changes = rest;
        self.stage = Stage::Checking;
        cx.notify();
    }

    /// Puts `rows` in the list, at its top.
    fn show(&mut self, rows: Vec<Row>) {
        self.list.reset(rows.len());
        self.rows = rows;
        self.current = 0;
    }

    fn writing(&self) -> bool {
        matches!(self.stage, Stage::Writing)
    }

    /// The check or write now awaited, once the player lists it. Found by the change set itself:
    /// an earlier check of the same edits may still be on its last file.
    fn job<'a>(&self, cx: &'a App) -> Option<&'a Job> {
        let ours = |changes| Arc::ptr_eq(changes, &self.changes);
        self.jobs.read(cx).iter().find(|job| match &job.kind {
            JobKind::Check { changes } => matches!(self.stage, Stage::Checking) && ours(changes),
            JobKind::Write { changes } => self.writing() && ours(changes),
            _ => false,
        })
    }

    /// How far the check or write now awaited has got.
    fn progress(&self, cx: &App) -> Option<SharedString> {
        Some(job_text(self.job(cx)?).to_string().into())
    }

    fn checked(&mut self, answer: Answer<CheckReport>, cx: &mut Context<Self>) {
        match answer.unwrap_or(Err(PlayerError::Stopped)) {
            Ok(report) => {
                // The same files with notes between them: the user may be reading down the list.
                let top = self.list.logical_scroll_top();
                let checked = rows(&self.unplaced, &self.changes, &report.files);
                let current = moved_to(&self.rows, &checked, self.current);
                self.show(checked);
                self.current = current;
                self.list.scroll_to(top);
                self.stage = Stage::Checked(report);
            }
            Err(error) => self.fail(&error),
        }
        cx.notify();
    }

    fn fail(&mut self, error: &PlayerError) {
        let error = Row::Note(Tone::Error, one_line(&chain(error)).into());
        self.rows.insert(0, error);
        self.list.splice(0..0, 1);
        self.current = 0;
        self.stage = Stage::Failed;
    }

    /// Whether the check has passed and every chosen file has its place in the change set.
    fn may_write(&self) -> bool {
        self.unplaced.is_empty() && matches!(&self.stage, Stage::Checked(report) if report.passed())
    }

    /// Starts the write, if the check passed and no write has started.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.is_empty() || !self.may_write() {
            return;
        }
        self.focus.focus(window, cx);
        self.stage = Stage::Writing;
        let apply = self.commands.apply(Arc::clone(&self.changes), cx);
        // Not kept with the dialog: a write is never abandoned because a view went away.
        cx.spawn(async move |preview, cx| {
            let answer = apply.await;
            let _gone = preview.update(cx, |preview, cx| preview.applied(answer, cx));
        })
        .detach();
        cx.notify();
    }

    fn applied(&mut self, answer: Answer<ApplyReport>, cx: &mut Context<Self>) {
        match answer.unwrap_or(Err(PlayerError::Stopped)) {
            Ok(report) => {
                if !report.applied.is_empty() {
                    cx.emit(Written);
                }
                self.show(report_rows(self.action, &self.changes, &report));
                self.stage = Stage::Done(report);
            }
            Err(error) => self.fail(&error),
        }
        cx.notify();
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(current) = self.current() {
            self.go_to(current.saturating_sub(1), cx);
        }
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(current) = self.current() {
            self.go_to((current + 1).min(self.rows.len() - 1), cx);
        }
    }

    /// The row at `index` of the list, which a click makes current.
    fn row(&self, index: usize, window: &Window, cx: &Context<Self>) -> gpui_kit::AnyElement {
        let Some(row) = self.rows.get(index) else {
            return Empty.into_any_element();
        };
        let line = row_view(index, row, cx)
            .on_click(cx.listener(move |preview, _, _, cx| preview.go_to(index, cx)));
        let facts = RowFacts {
            name: row.name(),
            position: index,
            selected: false,
        };
        rows_list::row(line, self, facts, window, cx)
            .test_support()
            .into_any_element()
    }
}

fn row_view(index: usize, row: &Row, cx: &App) -> Stateful<Div> {
    let muted = cx.theme().muted_foreground;
    let line = div()
        .id(("preview-row", index))
        .w_full()
        .flex()
        .gap(tokens::SPACE_2);
    match row {
        Row::File(path) => line.child(text("path", path.clone()).text_ellipsis_start()),
        // Cut at the start like a path, so that the file name stays. The arrow is no part of it.
        Row::To(to) => with_tooltip(line, row.whole())
            .pl(tokens::SPACE_2)
            .child(div().flex_none().child(Label::new("→").text_color(muted)))
            .child(text("to", to.clone()).text_ellipsis_start()),
        Row::Field {
            name,
            before,
            after,
        } => {
            let value = |id, value: &Option<SharedString>| {
                let cell = div().flex_1().min_w_0();
                match value {
                    Some(value) => cell.child(text(id, value.clone())),
                    None => cell.child(text(id, NONE).text_color(muted)),
                }
            };
            with_tooltip(line, change_text(before.as_ref(), after.as_ref()).into())
                .pl(tokens::SPACE_2)
                .child(
                    div()
                        .w(NAME_WIDTH)
                        .flex_none()
                        .child(text("name", name.clone())),
                )
                .child(value("before", before))
                .child(div().flex_none().text_color(muted).child("→"))
                .child(value("after", after))
        }
        Row::Note(tone, note) => {
            let color = match tone {
                Tone::Plain => muted,
                Tone::Warning => cx.theme().warning,
                Tone::Error => cx.theme().danger,
            };
            // Wraps: a reason names paths, and what to do about them is at its end.
            line.pl(tokens::SPACE_2).child(
                div()
                    .max_w(whole_row::WIDTH)
                    .min_w_0()
                    .child(Label::new(note.clone()).text_color(color)),
            )
        }
    }
}

/// `line`, showing `whole` while the pointer rests on it: what is cut off must still be readable.
pub(crate) fn with_tooltip(line: Stateful<Div>, whole: SharedString) -> Stateful<Div> {
    line.tooltip(move |window, cx| {
        let whole = whole.clone();
        // A tooltip is one line unless something bounds its width.
        Tooltip::element(move |_, _| div().max_w(TOOLTIP_WIDTH).child(Label::new(whole.clone())))
            .build(window, cx)
    })
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = cx.entity();
        let rows = list(self.list.clone(), move |index, window, cx| {
            preview.update(cx, |preview, cx| preview.row(index, window, cx))
        })
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .max_h(window.viewport_size().height * LIST_HEIGHT);
        let rows = div()
            .id("preview-rows")
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_next))
            .child(rows);
        let rows = rows_list::keyed(rows, self, "Preview", "Changes".into(), (window, cx));
        let rows = whole_row::keyed(rows, |preview: &Self| &preview.whole, cx);
        let whole = self
            .current()
            .filter(|_| self.rows_focus.focus_handle().is_focused(window))
            .and_then(|current| Some((current, self.rows.get(current)?.whole())))
            .map(|(current, whole)| {
                self.whole
                    .show(current, whole, cx)
                    .max_h(window.viewport_size().height * WHOLE_HEIGHT)
            });
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(tokens::SPACE_2)
            .child(rows)
            .children(whole)
    }
}

/// `count` of `noun`.
fn counted(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        count => format!("{count} {noun}s"),
    }
}

/// The files and folders of `tally`, naming only what there is.
fn files_and_folders(tally: Tally) -> String {
    match tally {
        Tally { files, folders: 0 } => counted(files, "file"),
        Tally { files: 0, folders } => counted(folders, "folder"),
        Tally { files, folders } => {
            format!(
                "{} and {}",
                counted(files, "file"),
                counted(folders, "folder")
            )
        }
    }
}

fn title(action: Action, tally: Tally, unplaced: usize) -> String {
    // Not "0 files", and true whether or not other chosen files are where they belong already.
    if tally == Tally::default() && unplaced > 0 {
        return format!("No destination for {}", counted(unplaced, "file"));
    }
    let what = files_and_folders(tally);
    match action {
        Action::Write => format!("Preview changes to {what}"),
        Action::Rename => format!("Preview rename of {what}"),
        Action::Move => format!("Preview move of {what}"),
        Action::Copy => format!("Preview copy of {what}"),
        Action::Convert => format!("Preview conversion of {what}"),
        Action::Trash => format!("Preview move of {what} to the Trash"),
    }
}

fn write_label(action: Action, tally: Tally) -> String {
    let (verb, _) = action.verbs();
    if action == Action::Trash {
        return format!("{verb} {} to the Trash", files_and_folders(tally));
    }
    let folders = || counted(tally.folders, "folder");
    match tally {
        Tally { files, folders: 0 } => format!("{verb} {}", counted(files, "file")),
        Tally { files: 0, .. } => format!("Rename {}", folders()),
        Tally { files, .. } => {
            format!("{verb} {} and rename {}", counted(files, "file"), folders())
        }
    }
}

fn cannot_be_written(action: Action, tally: Tally) -> String {
    let (_, done) = action.verbs();
    if action == Action::Trash {
        return format!("{} cannot be {done} to the Trash", files_and_folders(tally));
    }
    let files = || format!("{} cannot be {done}", counted(tally.files, "file"));
    let folders = || format!("{} cannot be renamed", counted(tally.folders, "folder"));
    match tally {
        Tally { folders: 0, .. } => files(),
        Tally { files: 0, .. } => folders(),
        Tally { .. } => format!("{} and {}", files(), folders()),
    }
}

fn leave_out_label(tally: Tally) -> String {
    format!("Leave out {}", files_and_folders(tally))
}

/// What a conversion wrote, `copied` of the `files` being ones it took unchanged.
fn with_copies(files: usize, copied: usize) -> String {
    match files.saturating_sub(copied) {
        0 => format!("{} copied", counted(copied, "file")),
        converted => format!("{} converted, {copied} copied", counted(converted, "file")),
    }
}

fn written(action: Action, tally: Tally) -> String {
    let (_, done) = action.verbs();
    if action == Action::Trash {
        return format!("{} {done} to the Trash", files_and_folders(tally));
    }
    let folders = || format!("{} renamed", counted(tally.folders, "folder"));
    let files = || format!("{} {done}", counted(tally.files, "file"));
    match tally {
        Tally { folders: 0, .. } => files(),
        Tally { files: 0, .. } => folders(),
        Tally { .. } => format!("{} and {}", files(), folders()),
    }
}

/// What a conversion says of the files it could neither convert nor copy.
fn not_converted(conversions: usize, copies: usize) -> String {
    let parts: Vec<String> = [(conversions, "converted"), (copies, "copied")]
        .into_iter()
        .filter(|&(files, _)| files > 0)
        .map(|(files, done)| format!("{} could not be {done}", counted(files, "file")))
        .collect();
    parts.join(" and ")
}

/// A converted copy whose sample rate or channels are not the original's.
fn stream_change(StreamChange { from, to, .. }: StreamChange) -> String {
    let shape = |spec: StreamSpec| {
        let channels = counted(spec.channels.get().into(), "channel");
        format!("{} Hz, {channels}", spec.sample_rate.get())
    };
    format!(
        "the copy has {}; the original has {}",
        shape(to),
        shape(from)
    )
}

fn warning(other_links: u64) -> String {
    match other_links {
        1 => "1 other link keeps the old tags".to_owned(),
        links => format!("{links} other links keep the old tags"),
    }
}

fn text(id: &'static str, text: impl Into<SharedString>) -> Label {
    Label::new(text)
        .id(id)
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// Why each of `unplaced` has no destination, then [`change_rows`].
fn rows(unplaced: &[Unplaced], changes: &ChangeSet, checked: &[Checked]) -> Vec<Row> {
    let unplaced = unplaced.iter().flat_map(|file| {
        [
            Row::File(one_line(&file.path.display().to_string()).into()),
            Row::Note(Tone::Error, one_line(&file.reason.to_string()).into()),
        ]
    });
    unplaced.chain(change_rows(changes, checked)).collect()
}

/// The rows of each file, with what `checked` says of it, one report to a file in order.
fn change_rows(changes: &ChangeSet, checked: &[Checked]) -> Vec<Row> {
    let mut checked = checked.iter();
    let mut rows = Vec::new();
    for file in changes.files() {
        rows.extend(file_rows(file));
        if let Some(checked) = checked.next() {
            rows.extend(notes(checked));
        }
    }
    rows.extend(changes.staying().iter().flat_map(staying_rows));
    rows.extend(changes.folders().iter().flat_map(folder_rows));
    rows
}

/// A file that cannot go along, then why.
fn staying_rows(file: &StayingFile) -> [Row; 2] {
    [
        Row::File(one_line(&file.path.display().to_string()).into()),
        Row::Note(Tone::Plain, one_line(&file.reason.to_string()).into()),
    ]
}

/// A folder, then what the moves mean for it.
fn folder_rows(note: &FolderNote) -> [Row; 2] {
    let (folder, what) = match note {
        FolderNote::Emptied(folder) => (folder, "removed, left empty".into()),
        FolderNote::OthersStay(folder) => (folder, "its other files stay".into()),
        FolderNote::KeepsName(folder, reason) => (folder, SharedString::from(reason.to_string())),
    };
    [
        Row::File(one_line(&folder.display().to_string()).into()),
        Row::Note(Tone::Plain, what),
    ]
}

/// A file's error, its warning, and what a write would change beside the tags.
fn notes(file: &Checked) -> impl Iterator<Item = Row> {
    let errors = file.result.as_ref().err().into_iter().flat_map(reasons);
    let links =
        (file.other_links > 0).then(|| Row::Note(Tone::Warning, warning(file.other_links).into()));
    let normalizations =
        file.result.iter().flatten().map(|normalization| {
            Row::Note(Tone::Plain, one_line(&normalization.to_string()).into())
        });
    errors.chain(links).chain(normalizations)
}

/// Why a file cannot be written: a row for each problem of its tags, or else one for the error
/// and its causes.
fn reasons(error: &ApplyError) -> impl Iterator<Item = Row> {
    let reasons = match error {
        ApplyError::Tags(tags) => tags.problems.iter().map(ToString::to_string).collect(),
        error => vec![chain(error)],
    };
    reasons
        .into_iter()
        .map(|reason| Row::Note(Tone::Error, one_line(&reason).into()))
}

/// A file's path, then where it moves to, or each field whose values differ.
fn file_rows(file: &FileChange) -> impl Iterator<Item = Row> {
    let path = Row::File(one_line(&file.path().display().to_string()).into());
    let rows: Vec<Row> = match file.change() {
        Change::Tags(change) => field_rows(change).collect(),
        Change::Move { to } | Change::Copy { to } | Change::FolderName { to, .. } => {
            vec![to_row(to)]
        }
        Change::CopyUnchanged { to } => {
            vec![
                to_row(to),
                Row::Note(Tone::Plain, "copied unchanged".into()),
            ]
        }
        Change::Convert { to, conversion } => {
            let how = format!("converted to {}", conversion.converter.codec().name());
            vec![to_row(to), Row::Note(Tone::Plain, how.into())]
        }
        Change::Trash => vec![Row::To("Trash".into())],
        Change::TrashFolder { files } => {
            let within = files.keys().map(|within| {
                let within = within.strip_prefix(file.path()).unwrap_or(within);
                Row::Note(Tone::Plain, one_line(&within.display().to_string()).into())
            });
            iter::once(Row::To("Trash, with everything in it".into()))
                .chain(within)
                .collect()
        }
    };
    iter::once(path).chain(rows)
}

fn to_row(to: &Path) -> Row {
    Row::To(one_line(&to.display().to_string()).into())
}

fn field_rows(change: &TagChange) -> impl Iterator<Item = Row> {
    let (before, after) = (change.before(), change.after());
    let names: BTreeSet<_> = before
        .iter()
        .chain(after.iter())
        .map(|(name, _)| name)
        .collect();
    names.into_iter().filter_map(move |name| {
        let old = before.get(name.as_str());
        let new = after.get(name.as_str());
        (old != new).then(|| Row::Field {
            name: one_line(name.as_str()).into(),
            before: joined(old),
            after: joined(new),
        })
    })
}

/// How far the write got: the count, the file it stopped at, and the files it never reached. A
/// write that was stopped names the files written too: no failed file marks where it got to. A
/// conversion goes on past a file that fails, and names each, then each copy that has another
/// sample rate or channels than its original.
fn report_rows(action: Action, changes: &ChangeSet, report: &ApplyReport) -> Vec<Row> {
    let path = |path: &Path| Row::File(one_line(&path.display().to_string()).into());
    // The files a conversion takes as they are, which are told from the converted.
    let unchanged: HashSet<&Path> = changes
        .files()
        .iter()
        .filter(|file| matches!(file.change(), Change::CopyUnchanged { .. }))
        .map(FileChange::path)
        .collect();
    let applied = report.applied.iter().map(|file| &*file.path);
    let copied = applied.clone().filter(|path| unchanged.contains(path));
    let tally = changes.tally_of(applied);
    let summary = match copied.count() {
        0 => written(action, tally),
        copied => with_copies(tally.files, copied),
    };
    let mut rows = vec![Row::Note(Tone::Plain, summary.into())];
    if let Some(error) = &report.trash_not_stored {
        rows.extend(reasons(error));
    }
    if report.failed.is_none() && !report.not_attempted.is_empty() {
        rows.extend(report.applied.iter().map(|file| path(&file.path)));
    }
    if let Some(failed) = &report.failed {
        rows.push(path(&failed.path));
        rows.extend(reasons(&failed.error));
    }
    if !report.unconverted.is_empty() {
        let failed = report.unconverted.iter();
        let uncopied = failed.filter(|failed| unchanged.contains(&*failed.path));
        let uncopied = uncopied.count();
        let why = not_converted(report.unconverted.len() - uncopied, uncopied);
        rows.push(Row::Note(Tone::Error, why.into()));
        for failed in &report.unconverted {
            rows.push(path(&failed.path));
            rows.extend(reasons(&failed.error));
        }
    }
    for applied in &report.applied {
        if let Some(change) = applied.stream_change {
            rows.push(path(&applied.path));
            rows.push(Row::Note(Tone::Warning, stream_change(change).into()));
        }
    }
    if !report.not_attempted.is_empty() {
        rows.push(Row::Note(Tone::Plain, "Not attempted:".into()));
        rows.extend(report.not_attempted.iter().map(|file| path(file)));
    }
    rows
}

fn joined(values: &[Arc<str>]) -> Option<SharedString> {
    (!values.is_empty()).then(|| one_line(&values.join("; ")).into())
}

/// `text` with each control character, and each line or paragraph separator, written as an escape.
pub(crate) fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') {
            line.extend(character.escape_debug());
        } else {
            line.push(character);
        }
    }
    line
}

#[cfg(test)]
mod tests;
