//! The one path a change to the layout takes: the file is written first, off the drawing thread
//! and one change at a time, and then the window shows what the file says. Quitting waits for
//! every change asked for, also one whose window is gone.

use aeri_player::{ConfigEditError, ConfigFile};
use aeri_script::Fallbacks;
use gpui_kit::{App, AppContext as _, Context, Task, Window};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::Shell;
use crate::load::load;
use crate::startup::chain;
use crate::widgets::REGISTRY;

/// A change to the table of the layout file.
pub(crate) type Change = Box<dyn FnOnce(&mut toml::Table) + Send>;

/// A change, and what it was made to.
pub(super) struct Asked {
    /// [`Shell::reread`] when the change was asked for.
    pub(super) on: u64,
    pub(super) change: Change,
}

/// What the task that writes is sent.
pub(super) enum Request {
    Change(Asked),
    /// aeri is quitting: the task ends, once it has written what was asked for before this.
    End,
}

/// What became of a change.
enum Outcome {
    /// Saved, and the file now holds this.
    Saved(String),
    /// Something else had written the file, so the change was refused and the file read again.
    Refused(String),
    /// Not saved, and why.
    Failed(String),
}

/// Starts the task that writes to `file` each change that the returned sender is given, and has
/// the shell show the result while there is a window.
pub(super) fn writer(
    mut file: ConfigFile,
    fallbacks: Fallbacks,
    window: &Window,
    cx: &Context<Shell>,
) -> UnboundedSender<Request> {
    let (requests, mut asked) = unbounded_channel();
    let (outcomes, mut written) = unbounded_channel();
    let checked = fallbacks.clone();
    // Not tied to the window, which can close with changes still to write.
    let writing = cx.background_spawn(async move {
        // Counts as `Shell::reread` does, which hears of each refusal only later.
        let mut reread = 0;
        while let Some(Request::Change(Asked { on, change })) = asked.recv().await {
            if on != reread {
                tracing::warn!(
                    "a change to the layout was not saved: it was made before layout.toml was \
                     found changed outside aeri"
                );
                continue;
            }
            let outcome = write(&mut file, change, &checked);
            // Logged here, as nothing else is left to hear of it while aeri quits.
            match &outcome {
                Outcome::Saved(_) => {}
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
                let (text, refused) = match outcome {
                    Outcome::Saved(text) => (text, false),
                    Outcome::Refused(text) => {
                        shell.reread += 1;
                        (text, true)
                    }
                    Outcome::Failed(problem) => return shell.say(problem, cx),
                };
                match load(&text, REGISTRY, &fallbacks) {
                    Ok(loaded) => {
                        shell.show(loaded, window, cx);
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

/// Writes `change` to `file`, which is read again if something else has written it.
fn write(file: &mut ConfigFile, change: Change, fallbacks: &Fallbacks) -> Outcome {
    let failed = |error: String| Outcome::Failed(format!("the layout was not saved: {error}"));
    match file.edit(change, |text| load(text, REGISTRY, fallbacks).map(drop)) {
        Ok(()) => Outcome::Saved(file.text().to_owned()),
        Err(ConfigEditError::Changed { .. }) => match file.reload() {
            Ok(()) => Outcome::Refused(file.text().to_owned()),
            Err(error) => failed(chain(&error)),
        },
        Err(error) => failed(chain(&error)),
    }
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
