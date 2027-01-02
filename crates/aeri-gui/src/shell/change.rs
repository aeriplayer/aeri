//! The one path a change to the layout takes: the file is written first, off the drawing thread
//! and one change at a time, and then the window shows what the file says. Quitting waits for
//! every change asked for, also one whose window is gone. While edit mode is on, the earlier
//! text is kept of each change, and undoing puts it back by the same path. Switching layouts is
//! such a change too: the one in use goes to the shelf before the file takes the other.

use std::path::Path;

use aeri_layout::{BuiltIn, Edit, LayoutName, built_in, listed};
use aeri_player::{ConfigEditError, ConfigFile};
use aeri_script::Fallbacks;
use gpui_kit::{App, AppContext as _, Context, Task, Window};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::named::Layouts;
use super::shelf::Shelf;
use super::{Pages, Shell};
use crate::load::{LoadError, load};
use crate::startup::chain;
use crate::widgets::REGISTRY;

/// A change to the table of the layout file, which says what it did to the widgets' places.
pub(crate) type Change = Box<dyn FnOnce(&mut toml::Table) -> Edit + Send>;

/// A change, and what it was made to.
pub(super) struct Asked {
    /// [`Shell::reread`] when the change was asked for.
    pub(super) on: u64,
    /// The pages shown when it was asked for, which undoing it shows again.
    pub(super) shown: Pages,
    pub(super) change: Step,
}

/// What is asked of the file.
pub(super) enum Step {
    Change(Change),
    /// Puts back the text from before the last change that was recorded.
    Undo,
    /// Keeps the layout in use on the shelf and puts the one of this name in the file.
    Switch(LayoutName),
    /// Keeps the layout in use on the shelf and calls it this from now on.
    SaveAs(LayoutName),
    /// Puts back the built-in layout of this name, if it is the one in use.
    Reset(LayoutName),
}

impl Step {
    /// What is said when this cannot be done.
    fn failure(&self) -> &'static str {
        match self {
            Self::Change(_) | Self::Undo => "the layout was not saved",
            Self::Switch(_) => "the layout was not switched",
            Self::SaveAs(_) => "the layout was not saved as a new one",
            Self::Reset(_) => "the layout was not reset",
        }
    }
}

/// What the task that writes is sent.
pub(super) enum Request {
    Step(Asked),
    /// Keep the earlier text of each change from now on, or forget what was kept and stop.
    Record(bool),
    /// aeri is quitting: the task ends, once it has written what was asked for before this.
    End,
}

/// What a saved step made of the layout on screen.
#[derive(Default)]
pub(super) struct Made {
    pub(super) edit: Edit,
    /// For an undo, the pages shown before the change it took back.
    pub(super) earlier: Option<Pages>,
}

/// What became of a change.
enum Outcome {
    Saved {
        /// What the file now holds.
        text: String,
        made: Made,
        /// How many changes can be undone now.
        steps: usize,
    },
    /// Something else had written the file, so the change was refused and the file read again.
    Refused(String),
    /// Not saved, and why.
    Failed(String),
    /// The layouts there are now.
    Listed(Layouts),
}

/// Why a step stopped.
enum Stop {
    /// Something else has written the layout file.
    Changed,
    Failed(String),
}

impl<E: std::error::Error + 'static> From<ConfigEditError<E>> for Stop {
    fn from(error: ConfigEditError<E>) -> Self {
        match error {
            ConfigEditError::Changed { .. } => Self::Changed,
            other => Self::Failed(chain(&other)),
        }
    }
}

impl From<String> for Stop {
    fn from(problem: String) -> Self {
        Self::Failed(problem)
    }
}

/// A recorded change, as undoing needs it.
struct Past {
    /// The layout file's text before it.
    text: String,
    edit: Edit,
    /// The layout it made, which undoing it unmakes.
    made: Option<LayoutName>,
    /// The pages shown before it.
    shown: Pages,
}

/// The layout file, the layouts beside it, and what to put back in it.
struct Writer {
    file: ConfigFile,
    shelf: Shelf,
    fallbacks: Fallbacks,
    history: Option<Vec<Past>>,
}

impl Writer {
    fn take(&mut self, step: Step, shown: Pages) -> Option<Outcome> {
        let failure = step.failure();
        let failed = |error: String| Outcome::Failed(format!("{failure}: {error}"));
        let depth = self.depth();
        let earlier = matches!(step, Step::Undo)
            .then(|| self.history.as_ref()?.last())
            .flatten()
            .map(|past| past.shown.clone());
        let done = match step {
            Step::Change(change) => self.change(change),
            Step::Undo => self.undo(),
            Step::Switch(name) => self.switch(&name),
            Step::SaveAs(name) => self.save_as(name),
            Step::Reset(name) => self.reset(&name),
        };
        // A step that was recorded, and not one undone, takes along what was on screen.
        if self.depth() > depth
            && let Some(past) = self.history.as_mut().and_then(|history| history.last_mut())
        {
            past.shown = shown;
        }
        Some(match done {
            Ok(edit) => Outcome::Saved {
                text: self.file.text().to_owned(),
                made: Made {
                    edit: edit?,
                    earlier,
                },
                steps: self.depth(),
            },
            Err(Stop::Changed) => match self.file.reload() {
                Ok(()) => {
                    // The earlier texts are of a file that is no longer there.
                    self.history = None;
                    Outcome::Refused(self.file.text().to_owned())
                }
                Err(error) => failed(chain(&error)),
            },
            Err(Stop::Failed(error)) => failed(error),
        })
    }

    /// How many changes can be undone.
    fn depth(&self) -> usize {
        self.history.as_ref().map_or(0, Vec::len)
    }

    fn record(&mut self, text: String, edit: &Edit, made: Option<LayoutName>) {
        if let Some(history) = &mut self.history {
            history.push(Past {
                text,
                edit: edit.clone(),
                made,
                shown: Pages::new(),
            });
        }
    }

    /// Stops unless the layout file holds what was last read or saved, before another file is
    /// written on the strength of it: putting its own text in its place writes nothing.
    fn unchanged(&mut self) -> Result<String, Stop> {
        let text = self.file.text().to_owned();
        self.file.replace(&text, check(&self.fallbacks))?;
        Ok(text)
    }

    /// What the layout in `text`, the layout file's, is called.
    fn name(&self, text: &str) -> Result<LayoutName, Stop> {
        load(text, REGISTRY, &self.fallbacks)
            .map(|loaded| loaded.name)
            .map_err(|error| Stop::Failed(unusable(self.file.path(), &error)))
    }

    fn change(&mut self, change: Change) -> Result<Option<Edit>, Stop> {
        let before = self.file.text().to_owned();
        let mut edit = Edit::default();
        self.file
            .edit(|table| edit = change(table), check(&self.fallbacks))?;
        let unwritten = self.file.text() == before;
        if unwritten {
            // Nothing was written. A move still counts: two widgets that are the same can trade
            // places without the file saying so, and their views trade with them.
            let traded = edit.moved.filter(|(was, is)| was != is);
            edit = Edit {
                moved: traded,
                ..Edit::default()
            };
        }
        if !unwritten || edit.moved.is_some() {
            self.record(before, &edit, None);
        }
        Ok(Some(edit))
    }

    fn undo(&mut self) -> Result<Option<Edit>, Stop> {
        let Some(past) = self.history.as_ref().and_then(|history| history.last()) else {
            return Ok(None);
        };
        let (text, edit, made) = (past.text.clone(), past.edit.clone(), past.made.clone());
        let now = self.unchanged()?;
        let (leaving, back) = (self.name(&now)?, self.name(&text)?);
        let switched = !back.matches(leaving.as_str());
        // What is left behind keeps its changes, as with any switch; a layout that the undone
        // change made is unmade instead.
        if switched && !made.is_some_and(|made| made.matches(leaving.as_str())) {
            self.shelf.keep(&leaving, &now, check(&self.fallbacks))?;
        }
        self.file.replace(&text, check(&self.fallbacks))?;
        if switched {
            self.shelf.take(&back, &text);
        }
        if let Some(history) = &mut self.history {
            history.pop();
        }
        Ok(Some(edit.undone()))
    }

    fn switch(&mut self, name: &LayoutName) -> Result<Option<Edit>, Stop> {
        let before = self.unchanged()?;
        let leaving = self.name(&before)?;
        if name.matches(leaving.as_str()) {
            return Ok(None);
        }
        let (name, path, text) = match self.shelf.stored(name)? {
            Some((stored, path)) => {
                let text = ConfigFile::read(&path)
                    .map_err(|error| chain(&error))?
                    .text()
                    .to_owned();
                // A built-in layout keeps its own spelling.
                let name = match built_in(&stored) {
                    Some(built_in) => spelled(built_in)?,
                    None => stored,
                };
                (name, Some(path), text)
            }
            None => match built_in(name) {
                Some(built_in) => (spelled(built_in)?, None, built_in.text.to_owned()),
                None => return Err(Stop::Failed(format!("there is no layout named {name}"))),
            },
        };
        // What aeri ships loads, and says its name.
        let named = match &path {
            Some(path) => {
                load(&text, REGISTRY, &self.fallbacks)
                    .map_err(|error| unusable(path, &error))?
                    .name
                    == name
            }
            None => true,
        };
        self.shelf.keep(&leaving, &before, check(&self.fallbacks))?;
        // The file's name is the layout's: a file renamed outside aeri is told its new one.
        let text = match &path {
            Some(path) if !named => {
                let mut stored = ConfigFile::read(path).map_err(|error| chain(&error))?;
                stored.edit(call(&name), check(&self.fallbacks))?;
                stored.text().to_owned()
            }
            _ => text,
        };
        self.file.replace(&text, check(&self.fallbacks))?;
        self.shelf.take(&name, &text);
        let edit = Edit::default();
        self.record(before, &edit, None);
        Ok(Some(edit))
    }

    fn save_as(&mut self, name: LayoutName) -> Result<Option<Edit>, Stop> {
        let before = self.unchanged()?;
        let leaving = self.name(&before)?;
        // Read again: a file may have come since the name was asked for.
        Layouts {
            names: listed(&self.shelf.names()?, &leaving),
            current: leaving.clone(),
            resettable: false,
        }
        .new_name(name.as_str())?;
        self.shelf.keep(&leaving, &before, check(&self.fallbacks))?;
        self.file.edit(call(&name), check(&self.fallbacks))?;
        let edit = Edit::default();
        self.record(before, &edit, Some(name));
        Ok(Some(edit))
    }

    fn reset(&mut self, asked: &LayoutName) -> Result<Option<Edit>, Stop> {
        let before = self.unchanged()?;
        let name = self.name(&before)?;
        // Another may have been switched to while aeri asked.
        let Some(built_in) = built_in(&name)
            .filter(|built_in| name.matches(asked.as_str()) && built_in.text != before)
        else {
            return Ok(None);
        };
        self.file.replace(built_in.text, check(&self.fallbacks))?;
        self.shelf.forget(&name);
        let edit = Edit::default();
        self.record(before, &edit, None);
        Ok(Some(edit))
    }

    /// The layouts there are, unless the layout file does not say which one it is.
    fn layouts(&self) -> Option<Layouts> {
        let text = self.file.text();
        let current = load(text, REGISTRY, &self.fallbacks).ok()?.name;
        let stored = self.shelf.names().unwrap_or_else(|problem| {
            tracing::warn!("the layouts are not listed: {problem}");
            Vec::new()
        });
        Some(Layouts {
            names: listed(&stored, &current),
            resettable: built_in(&current).is_some_and(|built_in| built_in.text != text),
            current,
        })
    }
}

/// The check of a layout's text before it is saved.
fn check(fallbacks: &Fallbacks) -> impl FnOnce(&str) -> Result<(), LoadError> {
    move |text| load(text, REGISTRY, fallbacks).map(drop)
}

/// The name of `built_in`, as aeri spells it.
fn spelled(built_in: &BuiltIn) -> Result<LayoutName, Stop> {
    LayoutName::new(built_in.name).map_err(|error| Stop::Failed(error.to_string()))
}

/// A change to a layout file that calls it `name`.
fn call(name: &LayoutName) -> impl FnOnce(&mut toml::Table) {
    move |table| {
        table.insert("name".to_owned(), name.as_str().into());
    }
}

/// Why the layout file at `path` cannot be used.
fn unusable(path: &Path, error: &LoadError) -> String {
    format!(
        "{} cannot be used: line {}, column {}: {}",
        path.display(),
        error.line,
        error.column,
        error.message
    )
}

/// Starts the task that writes to `file` each change that the returned sender is given, and has
/// the shell show the result while there is a window.
pub(super) fn writer(
    file: ConfigFile,
    fallbacks: Fallbacks,
    window: &Window,
    cx: &Context<Shell>,
) -> UnboundedSender<Request> {
    let (requests, mut asked) = unbounded_channel();
    let (outcomes, mut written) = unbounded_channel();
    let mut writer = Writer {
        shelf: Shelf::beside(file.path()),
        file,
        fallbacks: fallbacks.clone(),
        history: None,
    };
    // Not tied to the window, which can close with changes still to write.
    let writing = cx.background_spawn(async move {
        // Counts as `Shell::reread` does, which hears of each refusal only later.
        let mut reread = 0;
        if let Some(layouts) = writer.layouts() {
            // Nothing is shown once the window is gone.
            let _ = outcomes.send(Outcome::Listed(layouts));
        }
        while let Some(request) = asked.recv().await {
            let Asked { on, shown, change } = match request {
                Request::Step(asked) => asked,
                Request::Record(record) => {
                    writer.history = record.then(Vec::new);
                    continue;
                }
                Request::End => break,
            };
            if on != reread {
                tracing::warn!(
                    "a change to the layout was not saved: it was made before layout.toml was \
                     found changed outside aeri"
                );
                continue;
            }
            let outcome = writer.take(change, shown);
            // Listed after every step, also one that failed: files come and go outside aeri.
            let layouts = writer.layouts();
            if let Some(outcome) = outcome {
                // Logged here, as nothing else is left to hear of it while aeri quits.
                match &outcome {
                    Outcome::Saved { .. } | Outcome::Listed(_) => {}
                    Outcome::Refused(_) => {
                        reread += 1;
                        tracing::warn!(
                            "layout.toml changed outside aeri: your change was not saved"
                        );
                    }
                    Outcome::Failed(problem) => tracing::warn!("{problem}"),
                }
                // Nothing is shown once the window is gone.
                let _ = outcomes.send(outcome);
            }
            if let Some(layouts) = layouts {
                let _ = outcomes.send(Outcome::Listed(layouts));
            }
        }
    });
    wait_on_quit(requests.clone(), writing, cx);
    cx.spawn_in(window, async move |shell, cx| {
        while let Some(outcome) = written.recv().await {
            let shown = shell.update_in(cx, |shell, window, cx| {
                let (text, made, refused) = match outcome {
                    Outcome::Saved { text, made, steps } => {
                        if let Some(undoable) = &mut shell.editing {
                            *undoable = steps;
                        }
                        (text, made, false)
                    }
                    Outcome::Refused(text) => {
                        shell.reread += 1;
                        shell.editing = None;
                        cx.notify();
                        (text, Made::default(), true)
                    }
                    Outcome::Failed(problem) => return shell.say(problem, cx),
                    Outcome::Listed(layouts) => return shell.list(layouts, cx),
                };
                match load(&text, REGISTRY, &fallbacks) {
                    Ok(loaded) => {
                        shell.show(loaded, made, window, cx);
                        if refused {
                            shell.say(
                                "layout.toml changed outside aeri: your change was not saved, and \
                                 the window shows what the file now holds"
                                    .to_owned(),
                                cx,
                            );
                        } else {
                            shell.retract(cx);
                        }
                    }
                    Err(error) => shell.report(
                        format!(
                            "the layout was not saved, and layout.toml cannot be used: line {}, \
                             column {}: {}",
                            error.line, error.column, error.message
                        ),
                        cx,
                    ),
                }
            });
            if shown.is_err() {
                return;
            }
        }
    })
    .detach();
    requests
}

/// Makes a quit end the task `writing` and wait for it.
fn wait_on_quit(requests: UnboundedSender<Request>, writing: Task<()>, cx: &App) {
    let executor = cx.foreground_executor().clone();
    let mut writing = Some(writing);
    cx.on_app_quit(move |_| {
        // The task is gone already if it panicked.
        let _ = requests.send(Request::End);
        // Waited for here: GPUI gives up on the future returned after a fraction of a second.
        if let Some(writing) = writing.take() {
            executor.block_on(writing);
        }
        std::future::ready(())
    })
    .detach();
}
