//! `text`: a format rendered for the current track, which shows the registry working end to end.

use aeri_player::PlayerState;
use aeri_script::{Fallbacks, Format};
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window,
    div,
};
use serde::Deserialize;

use crate::models::Models;
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

pub(crate) struct Text {
    format: Format,
    session: Entity<PlayerState>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
}

impl Widget for Text {
    const ID: &'static str = "text";
    type Settings = Format;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Format, SettingsError> {
        let File { format } = widget::read(table)?;
        Format::parse(&format, fallbacks).map_err(|source| SettingsError::Script {
            key: "format",
            source,
        })
    }

    fn new(format: Format, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.session, |_, _, cx| cx.notify()).detach();
        Self {
            format,
            session: models.session.clone(),
        }
    }
}

impl Render for Text {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = current_track_text(&self.format, self.session.read(cx));
        div()
            .size_full()
            .p(tokens::SPACE_2)
            .child(SharedString::from(shown))
    }
}

/// `format` rendered for the track that is current, or nothing when there is none.
pub(crate) fn current_track_text(format: &Format, state: &PlayerState) -> String {
    let mut out = String::new();
    if let Some(position) = state.current
        && let Some(entry) = state
            .playlists
            .iter()
            .find(|playlist| playlist.id() == position.playlist)
            .and_then(|playlist| playlist.get(position.entry))
    {
        format.render_into(&entry.track, &mut out);
    }
    out
}
