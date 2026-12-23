//! The keymap: `keys.toml` turned into GPUI key bindings, and what the keys that belong to no
//! widget do.

use std::rc::Rc;

use aeri_layout::Keymap;
use aeri_player::{VOLUME_STEP_DB, step_volume};
use gpui_kit::component::button::Button;
use gpui_kit::{
    App, Div, Entity, InteractiveElement as _, KeyBinding, KeyBindingContextPredicate, NoAction,
    ParentElement as _, div,
};

use crate::actions::{
    FocusSearch, NewPlaylist, Next, Previous, TogglePause, VolumeDown, VolumeUp, named,
};
use crate::commands::Command;
use crate::models::{Models, Request, Requests};
use crate::widgets::playlist::CONTEXT as PLAYLIST_CONTEXT;
use crate::widgets::transport::play_command;

/// The context of the window itself, so that `!Input` has something to be true of when nothing
/// has focus: GPUI evaluates a predicate against no context as false.
pub(crate) const ROOT_CONTEXT: &str = "Aeri";

/// The context around a button of a dialog, where Enter is the button's own.
const BUTTON_CONTEXT: &str = "DialogButton";

/// The key contexts `keys.toml` may name.
pub(crate) const CONTEXTS: [&str; 3] = ["global", "playlist", "text"];

/// The GPUI context predicate of a context id: `global` is anywhere but a text box or a dialog,
/// so that a space is typed in the search box, does nothing to playback under a dialog, and
/// pauses everywhere else.
fn predicate(context: &str) -> String {
    match context {
        "playlist" => PLAYLIST_CONTEXT.to_owned(),
        "text" => "Input".to_owned(),
        _ => "!Input && !Dialog".to_owned(),
    }
}

/// `key` as GPUI spells it: `secondary` is cmd on macOS and ctrl elsewhere.
pub(crate) fn spelt(key: &str) -> String {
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

/// The GPUI bindings of `keymap`, or what is wrong with the first key that is not spelt in a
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
            let key = spelt(&binding.key);
            let action = named(&binding.action)
                .ok_or_else(|| wrong(format!("unknown action `{}`", binding.action)))?;
            let context = KeyBindingContextPredicate::parse(&predicate(&binding.context))
                .map_err(|error| wrong(format!("the context cannot be used: {error}")))?;
            KeyBinding::load(&key, action, Some(Rc::new(context)), false, None, cx)
                .map_err(|error| wrong(format!("`{}` is not a key: {error}", binding.key)))
        })
        .collect()
}

/// Binds `keymap`'s keys, and leaves Enter to a dialog's buttons.
pub(crate) fn bind(keymap: &Keymap, cx: &mut App) -> Result<(), BindingError> {
    let bindings = bindings(keymap, cx)?;
    cx.bind_keys(bindings);
    cx.bind_keys([KeyBinding::new("enter", NoAction, Some(BUTTON_CONTEXT))]);
    Ok(())
}

/// `button`, which Enter clicks when the key is released. The dialog would otherwise take the
/// press, and a key held down would repeat into whatever the click leads to.
pub(crate) fn enter_clicks(button: Button) -> Div {
    div().key_context(BUTTON_CONTEXT).child(button)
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
