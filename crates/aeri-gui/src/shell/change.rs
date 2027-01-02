//! The one path a change to the layout takes: the file is written first, off the drawing thread
//! and one change at a time, and then the window shows what the file says. Quitting waits for
//! every change asked for, also one whose window is gone. While edit mode is on, the earlier
//! text is kept of each change, and undoing puts it back by the same path.

use aeri_layout::Edit;
use aeri_player::{ConfigEditError, ConfigFile};
use aeri_script::Fallbacks;
use gpui_kit::{App, AppContext as _, Context, Task, Window};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::Shell;
use crate::load::load;
use crate::startup::chain;
use crate::widgets::REGISTRY;

/// A change to the table of the layout file, which says what it did to the widgets' places.
pub(crate) type Change = Box<dyn FnOnce(&mut toml::Table) -> Edit + Send>;

/// A change, and what it was made to.
pub(super) struct Asked {
    /// [`Shell::reread`] when the change was asked for.
    pub(super) on: u64,
    pub(super) change: Step,
}

/// What is asked of the file.
pub(super) enum Step {
    Change(Change),
    /// Puts back the text from before the last change that was recorded.
    Undo,
}

/// What the task that writes is sent.
pub(super) enum Request {
    Step(Asked),
    /// Keep the earlier text of each change from now on, or forget what was kept and stop.
    Record(bool),
    /// aeri is quitting: the task ends, once it has written what was asked for before this.
    End,
}

/// What became of a change.
enum Outcome {
    Saved {
        /// What the file now holds.
        text: String,
        edit: Edit,
        /// How many changes can be undone now.
        steps: usize,
    },
    /// Something else had written the file, so the change was refused and the file read again.
    Refused(String),
    /// Not saved, and why.
    Failed(String),
}

/// The layout file, and what to put back in it.
struct Writer {
    file: ConfigFile,
    fallbacks: Fallbacks,
    /// The texts before each change, and what each did, while they are kept.
    history: Option<Vec<(String, Edit)>>,
}

impl Writer {
    fn take(&mut self, step: Step) -> Option<Outcome> {
        let checked = &self.fallbacks;
        let check = |text: &str| load(text, REGISTRY, checked).map(drop);
        let (result, edit) = match step {
            Step::Change(change) => {
                let before = self.file.text().to_owned();
                let mut edit = Edit::default();
                let result = self.file.edit(|table| edit = change(table), check);
                let unwritten = self.file.text() == before;
                if unwritten {
                    // Nothing was written. A move still counts: two widgets that are the same can
                    // trade places without the file saying so, and their views trade with them.
                    let traded = edit.moved.filter(|(was, is)| result.is_ok() && was != is);
                    edit = Edit {
                        moved: traded,
                        ..Edit::default()
                    };
                }
                if (!unwritten || edit.moved.is_some())
                    && let Some(history) = &mut self.history
                {
                    history.push((before, edit.clone()));
                }
                (result, edit)
            }
            Step::Undo => {
                let (text, edit) = self.history.as_ref()?.last()?;
                let result = self.file.replace(text, check);
                let edit = edit.clone().undone();
                // A step that was not saved is still to be undone.
                if result.is_ok() {
                    self.history.as_mut()?.pop();
                }
                (result, edit)
            }
        };
        let failed = |error: String| Outcome::Failed(format!("the layout was not saved: {error}"));
        Some(match result {
            Ok(()) => Outcome::Saved {
                text: self.file.text().to_owned(),
                edit,
                steps: self.history.as_ref().map_or(0, Vec::len),
            },
            Err(ConfigEditError::Changed { .. }) => match self.file.reload() {
                Ok(()) => {
                    // The earlier texts are of a file that is no longer there.
                    self.history = None;
                    Outcome::Refused(self.file.text().to_owned())
                }
                Err(error) => failed(chain(&error)),
            },
            Err(error) => failed(chain(&error)),
        })
    }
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
        file,
        fallbacks: fallbacks.clone(),
        history: None,
    };
    // Not tied to the window, which can close with changes still to write.
    let writing = cx.background_spawn(async move {
        // Counts as `Shell::reread` does, which hears of each refusal only later.
        let mut reread = 0;
        while let Some(request) = asked.recv().await {
            let Asked { on, change } = match request {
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
            let Some(outcome) = writer.take(change) else {
                continue;
            };
            // Logged here, as nothing else is left to hear of it while aeri quits.
            match &outcome {
                Outcome::Saved { .. } => {}
                Outcome::Refused(_) => {
                    reread += 1;
                    tracing::warn!("layout.toml changed outside aeri: your change was not saved");
                }
                Outcome::Failed(problem) => tracing::warn!("{problem}"),
            }
            // Nothing is shown once the window is gone.
            let _ = outcomes.send(outcome);
        }
    });
    wait_on_quit(requests.clone(), writing, cx);
    cx.spawn_in(window, async move |shell, cx| {
        while let Some(outcome) = written.recv().await {
            let shown = shell.update_in(cx, |shell, window, cx| {
                let (text, edit, refused) = match outcome {
                    Outcome::Saved { text, edit, steps } => {
                        if let Some(undoable) = &mut shell.editing {
                            *undoable = steps;
                        }
                        (text, edit, false)
                    }
                    Outcome::Refused(text) => {
                        shell.reread += 1;
                        shell.editing = None;
                        cx.notify();
                        (text, Edit::default(), true)
                    }
                    Outcome::Failed(problem) => return shell.say(problem, cx),
                };
                match load(&text, REGISTRY, &fallbacks) {
                    Ok(loaded) => {
                        shell.show(loaded, edit, window, cx);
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
