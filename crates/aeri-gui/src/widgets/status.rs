//! `status`: what the engine is doing, a format for the track loaded, and the last command's
//! error until the next one succeeds (the Phase 7 brief's Step 10).

use aeri_core::PlaybackState;
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window,
    div,
};
use serde::Deserialize;

use crate::commands::LastError;
use crate::models::Models;
use crate::presentation::status_text;
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
}

pub(crate) struct Status {
    format: Format,
    playback: Entity<PlaybackState>,
    error: Entity<LastError>,
    /// What was last drawn, so that the position alone does not redraw the bar.
    drawn: String,
}

impl Widget for Status {
    const ID: &'static str = "status";
    type Settings = Format;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Format, SettingsError> {
        let File { format } = widget::read(table)?;
        Format::parse(&format, fallbacks).map_err(|source| SettingsError::Script {
            key: "format",
            source,
        })
    }

    fn new(format: Format, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.playback, |this, _, cx| this.follow(cx))
            .detach();
        cx.observe(&models.error, |_, _, cx| cx.notify()).detach();
        let drawn = status_text(&format, models.playback.read(cx));
        Self {
            format,
            playback: models.playback.clone(),
            error: models.error.clone(),
            drawn,
        }
    }
}

impl Status {
    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = status_text(&self.format, self.playback.read(cx));
        if now != self.drawn {
            self.drawn = now;
            cx.notify();
        }
    }
}

impl Render for Status {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let danger = theme.danger;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(tokens::SPACE_3)
            .px(tokens::SPACE_2)
            .border_t_1()
            .border_color(theme.border)
            .text_size(tokens::TEXT_SMALL)
            .child(SharedString::from(self.drawn.clone()))
            .when_some(self.error.read(cx).clone(), |bar, message| {
                bar.child(div().text_color(danger).child(message))
            })
    }
}

#[cfg(test)]
mod tests;
