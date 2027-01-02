//! The keymap: `keys.toml` turned into GPUI key bindings, and what the keys that belong to no
//! widget do.

use std::rc::Rc;

use aeri_layout::Keymap;
use aeri_player::{VOLUME_STEP_DB, step_volume};
use gpui_kit::component::dialog::Confirm;
use gpui_kit::{App, Entity, KeyBinding, KeyBindingContextPredicate};

use crate::actions::{
    EditLayout, FocusSearch, NewPlaylist, Next, Previous, ResetLayout, SaveLayoutAs, SwitchLayout,
    TogglePause, VolumeDown, VolumeUp, named,
};
use crate::commands::Command;
use crate::models::{Models, Request, Requests};
use crate::tag_editor;
use crate::widgets::track_rows::{self, CONTEXT as PLAYLIST_CONTEXT};
use crate::widgets::transport::play_command;
use crate::widgets::{library_tree, list, playlist, reading, tabs, whole_row};

mod dialog;

/// The context of the window itself, so that `!Input` has something to be true of when nothing
/// has focus: GPUI evaluates a predicate against no context as false.
pub(crate) const ROOT_CONTEXT: &str = "Aeri";

/// The context around a control that Space and Enter press: see [`crate::widgets::control`].
pub(crate) const CONTROL_CONTEXT: &str = "Control";

/// The context an open menu of the component library has.
pub(crate) const MENU_CONTEXT: &str = "PopupMenu";

/// The key contexts `keys.toml` may name.
pub(crate) const CONTEXTS: [&str; 3] = ["global", "playlist", "text"];

/// The GPUI context predicate of a context id: `global` is anywhere but a text box or a dialog,
/// so that a space is typed in the search box, does nothing to playback under a dialog, and
/// pauses everywhere else. A `key` that presses a control leaves a focused control and an open
/// menu to it as well.
fn predicate(context: &str, key: &str) -> String {
    match context {
        "playlist" => PLAYLIST_CONTEXT.to_owned(),
        "text" => "Input".to_owned(),
        _ if presses_a_control(key) => {
            format!("!Input && !Dialog && !{CONTROL_CONTEXT} && !{MENU_CONTEXT}")
        }
        _ => "!Input && !Dialog".to_owned(),
    }
}

/// Whether the first stroke of `key` is Space or Enter without modifiers, which are what press a
/// focused control. GPUI reads a key's name in either case.
fn presses_a_control(key: &str) -> bool {
    key.split_whitespace().next().is_some_and(|stroke| {
        ["space", "enter"]
            .iter()
            .any(|name| stroke.eq_ignore_ascii_case(name))
    })
}

/// `key` as GPUI spells it: `secondary` is cmd on macOS and ctrl elsewhere.
pub(crate) fn spelled(key: &str) -> String {
    let secondary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    key.split_whitespace()
        .map(|stroke| {
            stroke
                .split('-')
                .map(|part| if part == "secondary" { secondary } else { part })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Why a key binding cannot be made.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BindingError {
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) message: String,
}

/// The GPUI bindings of `keymap`, or what is wrong with the first key that is not spelled in a
/// way GPUI reads.
pub(crate) fn bindings(keymap: &Keymap, cx: &App) -> Result<Vec<KeyBinding>, BindingError> {
    keymap
        .bindings
        .iter()
        .map(|binding| {
            let wrong = |message: String| BindingError {
                line: binding.line,
                column: binding.column,
                message,
            };
            let key = spelled(&binding.key);
            let action = named(&binding.action)
                .ok_or_else(|| wrong(format!("unknown action `{}`", binding.action)))?;
            let context = KeyBindingContextPredicate::parse(&predicate(&binding.context, &key))
                .map_err(|error| wrong(format!("the context cannot be used: {error}")))?;
            KeyBinding::load(&key, action, Some(Rc::new(context)), false, None, cx)
                .map_err(|error| wrong(format!("`{}` is not a key: {error}", binding.key)))
        })
        .collect()
}

/// Binds `keymap`'s keys and the built-in keys of lists and column titles, has Space pick the
/// item of a menu as Enter does and Tab leave the tag editor's text areas, and gives a dialog
/// each press of Enter and Escape only once.
pub(crate) fn bind(keymap: &Keymap, cx: &mut App) -> Result<(), BindingError> {
    let (own, others): (Vec<_>, Vec<_>) = keymap
        .bindings
        .iter()
        .zip(bindings(keymap, cx)?)
        .partition(|(binding, _)| binding.context == "playlist");
    // Between the two, so that a list's built-in keys lose to its own and win over `global`'s:
    // of bindings that match equally deep, GPUI takes the one bound last.
    cx.bind_keys(others.into_iter().map(|(_, bound)| bound));
    cx.bind_keys(list::bindings());
    cx.bind_keys(tabs::bindings());
    cx.bind_keys(library_tree::bindings());
    cx.bind_keys(track_rows::bindings());
    cx.bind_keys(playlist::column_bindings());
    cx.bind_keys(whole_row::bindings());
    cx.bind_keys(reading::bindings());
    cx.bind_keys(own.into_iter().map(|(_, bound)| bound));
    // The component library binds Enter alone.
    cx.bind_keys([KeyBinding::new(
        "space",
        Confirm { secondary: false },
        Some(MENU_CONTEXT),
    )]);
    cx.bind_keys(tag_editor::bindings());
    cx.bind_keys(crate::shell::bindings());
    dialog::install(cx);
    Ok(())
}

/// Makes the actions that belong to no widget do their work: the transport, the volume, and
/// asking a widget to take focus or make a playlist.
pub(crate) fn handle(models: &Models, cx: &mut App) {
    let held = models.clone();
    cx.on_action(move |_: &TogglePause, cx| {
        let command = play_command(held.playback.read(cx));
        held.commands.send(command, cx);
    });
    let held = models.clone();
    cx.on_action(move |_: &Next, cx| held.commands.send(Command::Next, cx));
    let held = models.clone();
    cx.on_action(move |_: &Previous, cx| held.commands.send(Command::Previous, cx));
    let held = models.clone();
    cx.on_action(move |_: &VolumeUp, cx| change_volume(&held, VOLUME_STEP_DB, cx));
    let held = models.clone();
    cx.on_action(move |_: &VolumeDown, cx| change_volume(&held, -VOLUME_STEP_DB, cx));
    ask(&models.requests, cx, |_: &FocusSearch| Request::FocusSearch);
    ask(&models.requests, cx, |_: &NewPlaylist| Request::NewPlaylist);
    ask(&models.requests, cx, |_: &EditLayout| Request::EditLayout);
    ask(&models.requests, cx, |action: &SwitchLayout| {
        Request::SwitchLayout(action.0.clone())
    });
    ask(&models.requests, cx, |_: &SaveLayoutAs| {
        Request::SaveLayoutAs
    });
    ask(&models.requests, cx, |_: &ResetLayout| Request::ResetLayout);
}

/// Sets the volume `delta_db` decibels from where it is.
fn change_volume(models: &Models, delta_db: f32, cx: &mut App) {
    let volume = step_volume(models.session.read(cx).volume, delta_db);
    models.commands.send(Command::SetVolume(volume), cx);
}

/// Makes `action` ask the widgets for `request`.
fn ask<A: gpui_kit::Action>(
    requests: &Entity<Requests>,
    cx: &mut App,
    request: impl Fn(&A) -> Request + 'static,
) {
    let requests = requests.clone();
    cx.on_action(move |action: &A, cx| {
        let request = request(action);
        requests.update(cx, |requests, cx| {
            requests.0 = Some(request);
            cx.notify();
        });
    });
}

#[cfg(test)]
mod tests;
