//! How the application is started. `tests/icons.rs` compiles this file too.

use gpui_kit::assets::Assets;
use gpui_kit::{App, Application};

/// Runs `application` as aeri sets it up, with the files the component library draws its icons
/// from, and calls `start` once it is up.
pub(crate) fn launch(application: Application, start: impl FnOnce(&mut App) + 'static) {
    application.with_assets(Assets).run(start);
}
