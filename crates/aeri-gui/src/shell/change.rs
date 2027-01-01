//! The one path a change to the layout takes: the file is written first, off the drawing thread
//! and one change at a time, and then the window shows what the file says.

use aeri_player::{ConfigEditError, ConfigFile};
use gpui_kit::{AppContext as _, Context, Window};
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

/// What became of a change, each with what the file now holds.
enum Written {
    Saved,
    /// Something else had written the file, so the change was refused and the file read again.
    Refused,
}

/// Starts the task that writes to `file` each change that the returned sender is given, and has
/// the shell show the result, until the window is gone.
pub(super) fn writer(
    mut file: ConfigFile,
    window: &Window,
    cx: &Context<Shell>,
) -> UnboundedSender<Asked> {
    let (changes, mut asked) = unbounded_channel();
    cx.spawn_in(window, async move |shell, cx| {
        while let Some(Asked { on, change }) = asked.recv().await {
            let Ok((reread, fallbacks)) = shell.read_with(cx, |shell, _| {
                (shell.reread, shell.models.fallbacks.clone())
            }) else {
                return;
            };
            // Made to a layout that is gone from the screen.
            if on != reread {
                continue;
            }
            let checked = fallbacks.clone();
            let (returned, written) = cx
                .background_spawn(async move {
                    let written =
                        match file.edit(change, |text| load(text, REGISTRY, &checked).map(drop)) {
                            Ok(()) => Ok(Written::Saved),
                            Err(ConfigEditError::Changed { .. }) => file
                                .reload()
                                .map(|()| Written::Refused)
                                .map_err(|error| chain(&error)),
                            Err(error) => Err(chain(&error)),
                        };
                    (file, written)
                })
                .await;
            file = returned;
            let shown = shell.update_in(cx, |shell, window, cx| {
                let refused = matches!(written, Ok(Written::Refused));
                if refused {
                    shell.reread += 1;
                }
                let problem = match written {
                    Err(problem) => Some(format!("the layout was not saved: {problem}")),
                    Ok(_) => match load(file.text(), REGISTRY, &fallbacks) {
                        Ok(loaded) => {
                            shell.show(loaded, window, cx);
                            refused.then(|| {
                                "layout.toml changed outside aeri: your change was not saved, and \
                                 the window shows what the file now holds"
                                    .to_owned()
                            })
                        }
                        Err(error) => Some(format!(
                            "the layout was not saved, and layout.toml cannot be used: line {}, \
                             column {}: {}",
                            error.line, error.column, error.message
                        )),
                    },
                };
                match problem {
                    Some(problem) => shell.report(problem, cx),
                    None => shell.retract(cx),
                }
            });
            if shown.is_err() {
                return;
            }
        }
    })
    .detach();
    changes
}
