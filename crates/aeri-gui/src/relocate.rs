//! Move or rename: a dialog over the chosen tracks, which takes the action, the format, the
//! folder and for a conversion the profile, and shows the path the first track would get.
//!
//! The player plans all the chosen files each time an input changes, so that the example is what
//! the preview will show. One plan runs at a time, and the inputs as they are then are planned
//! next. Preview hands the plan to the [`preview`], which is what moves or makes the files.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{Change, ChangeSet};
use aeri_player::{ConvertSettings, FileAction, FilePlan, Job, PlayerError, Snapshot};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Pixels, Render, SharedString, Stateful,
    Styled as _, Subscription, Task, Window, div, px,
};

use crate::commands::{Answer, Commands, PlanFiles};
use crate::preview::{self, Action, one_line};
use crate::startup::chain;
use crate::tokens;

const WIDTH: Pixels = px(640.0);
const NAME_WIDTH: Pixels = px(80.0);
const NO_FOLDER: &str = "Without a folder, each file stays in its library folder";

/// What the dialog takes from the widget that opens it.
pub(crate) struct Host<'a> {
    pub(crate) library: &'a Entity<Arc<Snapshot>>,
    pub(crate) commands: &'a Commands,
    pub(crate) jobs: &'a Entity<Arc<[Job]>>,
    pub(crate) fallbacks: &'a Fallbacks,
    /// The format the dialog starts with.
    pub(crate) format: &'a SharedString,
    /// The profiles a conversion is offered, the default one chosen.
    pub(crate) convert: &'a ConvertSettings,
}

/// Opens the dialog on the files at `paths`, the first of which is the example.
pub(crate) fn open(paths: Vec<PathBuf>, host: &Host<'_>, window: &mut Window, cx: &mut App) {
    let dialog = cx.new(|cx| Relocate::new(paths, host, window, cx));
    let (commands, jobs) = (host.commands.clone(), host.jobs.clone());
    // The builder runs again on every rebuild, and would take the focus back each time.
    let focused = Cell::new(false);
    window.open_dialog(cx, move |built, window, cx| {
        if !focused.replace(true) {
            let format = dialog.read(cx).format.focus_handle(cx);
            format.focus(window, cx);
        }
        let state = dialog.read(cx);
        let count = state.paths.len();
        let nothing = state.plan().is_some_and(is_nothing_to_do).then(|| {
            Label::new("Every file is already there")
                .flex_1()
                .min_w_0()
                .text_color(cx.theme().muted_foreground)
        });
        built
            .w(WIDTH)
            .title(Label::new(title(count)))
            .child(dialog.clone())
            .footer(
                DialogFooter::new()
                    .children(nothing)
                    .child(
                        Button::new("close-relocate")
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(preview_button(&dialog, &commands, &jobs, cx)),
            )
            .overlay_closable(false)
            .on_ok(|_, _, _| false)
    });
}

/// Opens the preview of the plan for what the inputs ask now, once there is one with anything to
/// show.
fn preview_button(
    dialog: &Entity<Relocate>,
    commands: &Commands,
    jobs: &Entity<Arc<[Job]>>,
    cx: &App,
) -> Button {
    let ready = dialog
        .read(cx)
        .plan()
        .is_some_and(|plan| !is_nothing_to_do(plan));
    let (dialog, commands, jobs) = (dialog.clone(), commands.clone(), jobs.clone());
    Button::new("preview-relocate")
        .label("Preview")
        .disabled(!ready)
        .on_click(move |_, window, cx| {
            let state = dialog.read(cx);
            let asked = state.request.as_ref().ok().zip(state.plan());
            let asked = asked.map(|(request, plan)| (Action::from(&request.action), plan.clone()));
            if let Some(asked) = asked {
                preview::open_plan(asked, &commands, &jobs, window, cx);
            }
        })
}

fn is_nothing_to_do(plan: &FilePlan) -> bool {
    let changes = &plan.changes;
    changes.is_empty()
        && changes.folders().is_empty()
        && changes.staying().is_empty()
        && plan.unplaced.is_empty()
}

/// What to do, as the radio buttons have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Rename,
    Move,
    Copy,
    Convert,
}

/// In the order of the radio buttons.
const KINDS: [(Kind, &str); 4] = [
    (Kind::Rename, "Rename"),
    (Kind::Move, "Move"),
    (Kind::Copy, "Copy"),
    (Kind::Convert, "Convert"),
];

/// What the inputs ask the player to plan.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    action: FileAction,
    format: Format,
}

struct Relocate {
    /// Where the paths, their tags and their stamps all come from.
    library: Arc<Snapshot>,
    paths: Vec<PathBuf>,
    commands: Commands,
    fallbacks: Fallbacks,
    kind: Kind,
    format: Entity<InputState>,
    folder: Entity<InputState>,
    convert: ConvertSettings,
    /// The name of the profile a conversion uses.
    profile: SharedString,
    /// What the inputs ask for, or why they ask for nothing.
    request: Result<Request, SharedString>,
    /// The last answer, and what it answers.
    planned: Option<(Request, Result<FilePlan, SharedString>)>,
    /// The plan being made, if one is.
    planning: Option<Task<()>>,
    /// Why the system's folder dialog gave no folder.
    no_folder: Option<SharedString>,
    _events: [Subscription; 2],
}

impl Relocate {
    fn new(
        paths: Vec<PathBuf>,
        host: &Host<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let format = cx.new(|cx| InputState::new(window, cx).default_value(host.format.clone()));
        let folder = cx.new(|cx| InputState::new(window, cx));
        let events = [&format, &folder].map(|input| {
            cx.subscribe_in(input, window, |dialog, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    dialog.no_folder = None;
                    dialog.changed(cx);
                }
            })
        });
        let mut dialog = Self {
            library: Arc::clone(host.library.read(cx)),
            paths,
            commands: host.commands.clone(),
            fallbacks: host.fallbacks.clone(),
            kind: Kind::Rename,
            format,
            folder,
            convert: host.convert.clone(),
            profile: host.convert.default_profile().to_owned().into(),
            request: Err(SharedString::default()),
            planned: None,
            planning: None,
            no_folder: None,
            _events: events,
        };
        dialog.changed(cx);
        dialog
    }

    /// The request the inputs make now.
    fn read_request(&self, cx: &App) -> Result<Request, SharedString> {
        let source = self.format.read(cx).value();
        let format = Format::parse(&source, &self.fallbacks)
            .map_err(|error| SharedString::from(format!("Format: {error}")))?;
        let folder = self.folder.read(cx).value();
        let folder = (self.kind != Kind::Rename && !folder.is_empty())
            .then(|| PathBuf::from(folder.as_str()));
        if folder.as_deref().is_some_and(Path::is_relative) {
            return Err("Give the folder's full path".into());
        }
        let action = match self.kind {
            Kind::Rename => FileAction::Rename,
            Kind::Move => FileAction::Move { to: folder },
            Kind::Copy => FileAction::Copy {
                to: folder.ok_or("Give the folder to copy to")?,
            },
            Kind::Convert => FileAction::Convert {
                to: folder.ok_or("Give the folder to convert to")?,
                converter: self
                    .convert
                    .converter(Some(&self.profile))
                    .ok_or("Choose a profile")?,
            },
        };
        Ok(Request { action, format })
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.request = self.read_request(cx);
        self.plan_next(cx);
        cx.notify();
    }

    /// Asks for the plan the inputs ask for, unless it is known or another is being made.
    fn plan_next(&mut self, cx: &mut Context<Self>) {
        let Ok(request) = &self.request else {
            return;
        };
        let known = self.planned.as_ref().is_some_and(|(of, _)| of == request);
        if known || self.planning.is_some() {
            return;
        }
        let request = request.clone();
        let asked = PlanFiles {
            library: Arc::clone(&self.library),
            paths: self.paths.clone(),
            action: request.action.clone(),
            format: request.format.clone(),
        };
        let answer = self.commands.plan_files(asked, cx);
        self.planning = Some(cx.spawn(async move |dialog, cx| {
            let answer = answer.await;
            // There is no one to tell once the dialog has gone.
            let _gone = dialog.update(cx, |dialog, cx| dialog.answered(request, answer, cx));
        }));
    }

    fn answered(&mut self, request: Request, answer: Answer<FilePlan>, cx: &mut Context<Self>) {
        let answer = answer
            .unwrap_or(Err(PlayerError::Stopped))
            .map_err(|error| SharedString::from(chain(&error)));
        self.planned = Some((request, answer));
        self.planning = None;
        self.plan_next(cx);
        cx.notify();
    }

    /// The answer to what the inputs ask now, once it has come.
    fn answer(&self) -> Option<&Result<FilePlan, SharedString>> {
        let request = self.request.as_ref().ok()?;
        let (of, answer) = self.planned.as_ref()?;
        (of == request).then_some(answer)
    }

    fn plan(&self) -> Option<&FilePlan> {
        self.answer()?.as_ref().ok()
    }

    /// The path the first track would get, or why it would get none, or why nothing can be
    /// planned. `Ok(None)` while the player has not answered.
    fn example(&self) -> Result<Option<String>, SharedString> {
        if let Some(problem) = &self.no_folder {
            return Err(problem.clone());
        }
        if let Err(problem) = &self.request {
            return Err(problem.clone());
        }
        let Some(first) = self.paths.first() else {
            return Ok(None);
        };
        let plan = match self.answer() {
            Some(Ok(plan)) => plan,
            Some(Err(problem)) => return Err(problem.clone()),
            None => return Ok(None),
        };
        if let Some(unplaced) = plan.unplaced.iter().find(|file| file.path == *first) {
            return Err(format!("First track: {}", unplaced.reason).into());
        }
        let to = destination(&plan.changes, first);
        Ok(Some(format!("First track: {}", to.display())))
    }

    fn choose_kind(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(&(kind, _)) = KINDS.get(index) {
            self.kind = kind;
            self.no_folder = None;
            self.changed(cx);
        }
    }

    fn choose_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        let name = self.convert.profiles().nth(index).map(str::to_owned);
        if let Some(name) = name {
            self.profile = name.into();
            self.changed(cx);
        }
    }

    /// The row of radio buttons that names each profile.
    fn profiles(&self, cx: &Context<Self>) -> Stateful<Div> {
        let chosen = self
            .convert
            .profiles()
            .position(|name| *name == *self.profile);
        let names = self
            .convert
            .profiles()
            .map(|name| SharedString::from(one_line(name)));
        let group = RadioGroup::horizontal("relocate-profile")
            .children(names)
            .selected_index(chosen)
            .on_click(cx.listener(|dialog, &index: &usize, _, cx| {
                dialog.choose_profile(index, cx);
            }));
        field("profile", "Profile").child(group)
    }

    /// Asks for a folder with the system's dialog, and puts it in the folder's box.
    fn choose_folder(window: &Window, cx: &Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |dialog, cx| {
            let picked = match picked.await {
                Ok(Ok(Some(picked))) => Ok(picked),
                Ok(Err(failed)) => Err(format!("cannot open the file dialog: {failed:#}")),
                // Canceled, or closed with the app.
                Ok(Ok(None)) | Err(_) => return,
            };
            // There is no one to tell once the dialog has gone.
            let _gone = dialog.update_in(cx, |dialog, window, cx| {
                dialog.picked(picked, window, cx);
            });
        })
        .detach();
    }

    fn picked(
        &mut self,
        picked: Result<Vec<PathBuf>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = picked.and_then(|folders| {
            let folder = folders.into_iter().next().unwrap_or_default();
            // The box holds text, which would otherwise name another folder.
            folder
                .into_os_string()
                .into_string()
                .map_err(|_| "cannot use a folder whose name is not UTF-8".to_owned())
        });
        match folder {
            Ok(folder) => {
                self.no_folder = None;
                self.folder
                    .update(cx, |input, cx| input.set_value(folder, window, cx));
            }
            Err(problem) => self.no_folder = Some(problem.into()),
        }
        self.changed(cx);
    }
}

/// Where `changes` puts the file at `path`: its own move or copy, or the new name of a folder it
/// is in, or else where it is.
fn destination(changes: &ChangeSet, path: &Path) -> PathBuf {
    let own = changes
        .files()
        .iter()
        .filter(|file| file.path() == path)
        .find_map(|file| match file.change() {
            Change::Move { to }
            | Change::Copy { to }
            | Change::CopyUnchanged { to }
            | Change::Convert { to, .. } => Some(to.clone()),
            Change::Tags(_)
            | Change::FolderName { .. }
            | Change::Trash
            | Change::TrashFolder { .. } => None,
        });
    let renamed = || {
        changes
            .files()
            .iter()
            .filter_map(|file| match file.change() {
                Change::FolderName { to, .. } => {
                    let rest = path.strip_prefix(file.path()).ok()?;
                    Some((file.path().components().count(), to.join(rest)))
                }
                Change::Tags(_)
                | Change::Move { .. }
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => None,
            })
            // The new name of the deepest folder has those above it too.
            .max_by_key(|&(depth, _)| depth)
            .map(|(_, to)| to)
    };
    own.or_else(renamed).unwrap_or_else(|| path.to_owned())
}

impl Render for Relocate {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chosen = KINDS.iter().position(|&(kind, _)| kind == self.kind);
        let action = RadioGroup::horizontal("relocate-action")
            .children(KINDS.map(|(_, label)| label))
            .selected_index(chosen)
            .on_click(cx.listener(|dialog, &index: &usize, _, cx| dialog.choose_kind(index, cx)));
        let folder = (self.kind != Kind::Rename).then(|| {
            field("folder", "Folder")
                .child(div().flex_1().child(Input::new(&self.folder)))
                .child(
                    Button::new("choose-folder")
                        .label("Choose…")
                        .on_click(cx.listener(|_, _, window, cx| {
                            Self::choose_folder(window, cx);
                        })),
                )
        });
        let profiles = (self.kind == Kind::Convert).then(|| self.profiles(cx));
        // A move with no folder takes each track's library folder.
        let note = (self.kind == Kind::Move)
            .then(|| Label::new(NO_FOLDER).text_color(cx.theme().muted_foreground));
        let (example, color) = match self.example() {
            Ok(example) => (example.unwrap_or_default(), cx.theme().foreground),
            Err(problem) => (problem.to_string(), cx.theme().danger),
        };
        let example = SharedString::from(one_line(&example));
        let example = preview::with_tooltip(div().id("example").w_full(), example.clone()).child(
            Label::new(example)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_ellipsis_start()
                .text_color(color),
        );
        div()
            .flex()
            .flex_col()
            .gap(tokens::SPACE_2)
            .child(action)
            .children(profiles)
            .child(field("format", "Format").child(div().flex_1().child(Input::new(&self.format))))
            .children(folder)
            .children(note)
            .child(example)
    }
}

/// A row that starts with `name`.
fn field(id: &'static str, name: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(tokens::SPACE_2)
        .child(div().w(NAME_WIDTH).flex_none().child(Label::new(name)))
}

fn title(count: usize) -> String {
    match count {
        1 => "Move or rename 1 track".to_owned(),
        count => format!("Move or rename {count} tracks"),
    }
}

#[cfg(test)]
mod tests;
