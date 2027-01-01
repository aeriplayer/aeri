//! The graphical interface: a window drawn from a layout file.

mod actions;
mod browse;
mod commands;
mod failure;
mod file_drop;
mod keys;
mod launch;
mod load;
mod logging;
mod menu;
mod models;
mod moved;
mod opened;
mod playlist_files;
mod presentation;
mod preview;
mod relocate;
mod replay_gain;
mod settings_window;
mod shell;
mod signals;
mod startup;
mod tag_editor;
mod tokens;
mod widget;
mod widgets;

use std::io::Write as _;
use std::num::NonZeroU32;
use std::path::PathBuf;

use aeri_player::{BringForward, Player, default_log};
use clap::Parser;
use gpui_kit::{
    App, AppContext as _, Bounds, Entity, Pixels, Size, WindowBounds, WindowOptions, application,
    init, open_window, px, size,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::commands::{Command, LastError};
use crate::failure::{Failure, FailureView};
use crate::launch::launch;
use crate::load::Loaded;
use crate::models::Models;
use crate::opened::Opened;
use crate::presentation::{error_title, window_title};
use crate::shell::{Extent, Shell};
use crate::startup::{Locations, Ready, chain, prepare, start};
use crate::widgets::REGISTRY;

/// What one file of the log holds, in bytes.
const LOG_LIMIT: usize = 1 << 20;

/// Starts the log, and says on standard error when there will be none.
fn start_log() {
    let started = default_log()
        .map_err(|error| chain(&error))
        .and_then(|path| logging::install(&path, LOG_LIMIT).map_err(|error| chain(&error)));
    if let Err(reason) = started {
        // Nothing is left to tell when standard error is gone too.
        let _ = writeln!(std::io::stderr(), "aeri keeps no log: {reason}");
    }
}

/// aeri's id on every system: every window's app id and X11 class, the bundle identifier, and the
/// name of the desktop entry and of its icon. It must not change: macOS would ask for its
/// permissions again, and pinned icons would break.
const APP_ID: &str = "io.github.aeriplayer.aeri";

const FAILURE_EXTENT: Extent = Extent {
    width: 640,
    height: 240,
};

/// Music player.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Args {
    /// Audio files, folders and M3U playlists to open and play. When aeri is already open, they
    /// are opened in it.
    paths: Vec<PathBuf>,
}

fn main() {
    let Args { paths } = Args::parse();
    // Before GPUI, so that a panic while it starts is in the log, and before the hand-over, which
    // can warn.
    start_log();
    let mut asked = Opened {
        paths,
        ..Opened::default()
    };
    // macOS gives the files "Open with" chose only to an application that has started, so there
    // the start waits for GPUI. Elsewhere they are arguments, and GPUI, which needs a display,
    // is not started by an aeri that hands over.
    let early = if cfg!(target_os = "macos") {
        None
    } else {
        match begin(&asked) {
            Ok(None) => return,
            begun => Some(begun),
        }
    };
    let application = application();
    // Before it runs: what "Open with" chose to start aeri arrives before `launch` calls back.
    let mut urls = opened::receive(&application);
    launch(application, move |cx| {
        let begun = early.unwrap_or_else(|| {
            asked.add_waiting(&mut urls);
            begin(&asked)
        });
        let opening = match begun {
            Ok(None) => return cx.quit(),
            Ok(Some(here)) => Ok(here),
            Err(failure) => Err(failure),
        };
        init(cx);
        tokens::install(cx);
        cx.on_window_closed(settings_window::window_closed).detach();
        match opening.and_then(|(locations, player)| prepare(&locations, player, REGISTRY)) {
            Ok(ready) => open_shell(ready, asked, urls, cx),
            Err(failure) => open_failure(failure, cx),
        }
    });
}

/// The player and where aeri's files are, or `None` when the aeri that is already open has done
/// all `asked` for. Before any window, so that an aeri that hands over opens none.
fn begin(asked: &Opened) -> Result<Option<(Locations, Player)>, Failure> {
    let locations = Locations::resolve()?;
    Ok(start(&locations, asked)?.map(|player| (locations, player)))
}

fn options(extent: Extent, cx: &App) -> WindowOptions {
    let (width, height) = (f32::from(extent.width), f32::from(extent.height));
    window_options(size(px(width), px(height)), cx)
}

/// What every window of aeri opens with: `size` in the middle of the screen, and the app id.
fn window_options(size: Size<Pixels>, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        app_id: Some(APP_ID.to_owned()),
        ..WindowOptions::default()
    }
}

/// A window size in whole pixels, as large as 65535 can say.
fn pixels(value: NonZeroU32) -> u16 {
    u16::try_from(value.get()).unwrap_or(u16::MAX)
}

fn open_shell(ready: Ready, asked: Opened, urls: UnboundedReceiver<Vec<String>>, cx: &mut App) {
    let Ready {
        player,
        loaded,
        keymap,
        keys_path,
    } = ready;
    if let Err(error) = keys::bind(&keymap, cx) {
        // The player stores where playback was before another aeri may open.
        drop(player);
        open_failure(
            startup::keys_failure(&keys_path, error.line, error.column, &error.message),
            cx,
        );
        return;
    }
    let models = Models::new(player, cx);
    keys::handle(&models, cx);
    // Before the player is released on quit: the window saves what is still being typed.
    settings_window::install(&models, cx);
    menu::install(App::quit, cx);
    models.commands.release_on_quit(cx);
    // Quits as Quit does not: a signal waits for no write.
    if let Err(error) = signals::follow(App::quit, cx) {
        tracing::warn!("a signal ends aeri without a proper quit: {error}");
    }
    // Before listening, so that what another aeri opens comes after it.
    if asked != Opened::default() {
        models.commands.send(Command::Open(asked), cx);
    }
    if let Some(asked) = models.commands.listen() {
        come_forward(asked, models.error.clone(), cx);
    }
    show_layout(loaded, &models, cx);
    // What is opened while aeri runs.
    opened::follow(urls, models.commands.clone(), bring_forward, cx);
}

/// Brings the window forward each time `asked` says so, and puts in `error` what it says could
/// not be opened.
fn come_forward(mut asked: UnboundedReceiver<BringForward>, error: Entity<LastError>, cx: &App) {
    cx.spawn(async move |cx| {
        while let Some(BringForward { problems }) = asked.recv().await {
            cx.update(|cx| {
                if !problems.is_empty() {
                    error.update(cx, |error, cx| {
                        *error = Some(problems.join("; ").into());
                        cx.notify();
                    });
                }
                bring_forward(cx);
            });
        }
    })
    .detach();
}

/// Puts aeri in front of the other applications.
fn bring_forward(cx: &mut App) {
    cx.activate(true);
    for window in cx.windows() {
        if settings_window::is_open_in(window, cx) {
            continue;
        }
        if let Err(error) = window.update(cx, |_, window, _| window.activate_window()) {
            tracing::debug!(%error, "the window closed before it came forward");
        }
    }
}

/// Opens the window that draws `loaded` over `models`.
fn show_layout(loaded: Loaded, models: &Models, cx: &mut App) {
    let extent = Extent {
        width: pixels(loaded.window.width),
        height: pixels(loaded.window.height),
    };
    let models = models.clone();
    let commands = models.commands.clone();
    let opening = open_window(options(extent, cx), cx, move |window, cx| {
        tokens::follow_the_system(window).detach();
        let root = loaded.root.build(&models, window, cx);
        cx.new(|cx| {
            let title = loaded.title;
            let (playback, error) = (models.playback.clone(), models.error.clone());
            let retitle = move |window: &mut gpui_kit::Window, cx: &mut App| {
                window.set_window_title(&window_title(
                    &title,
                    playback.read(cx),
                    error.read(cx).as_deref(),
                ));
            };
            // The models notify only when they change, and nothing has yet.
            retitle(window, cx);
            let again = retitle.clone();
            cx.observe_in(&models.playback, window, move |_, _, window, cx| {
                again(window, cx);
            })
            .detach();
            cx.observe_in(&models.error, window, move |_, _, window, cx| {
                retitle(window, cx);
            })
            .detach();
            Shell::new(root, extent, window, cx).with_menu_row(menu::row(cx))
        })
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            let failure = Failure::new("aeri cannot open its window", format!("{error:#}"));
            cx.update(|cx| {
                // With no window to control it, the player and its socket are let go.
                commands.release();
                open_failure(failure, cx);
            });
        }
    })
    .detach();
}

fn open_failure(failure: Failure, cx: &mut App) {
    // Here, not with the other keys: aeri may fail to start before it has read any.
    cx.bind_keys(widgets::reading::bindings());
    open_window(options(FAILURE_EXTENT, cx), cx, |window, cx| {
        tokens::follow_the_system(window).detach();
        window.set_window_title(&error_title(&failure.headline));
        cx.new(|cx| FailureView::new(failure, window, cx))
    })
    .detach();
}

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;
