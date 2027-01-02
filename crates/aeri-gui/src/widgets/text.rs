//! `text`: a format rendered for the current track, which shows the registry working end to end.

use aeri_player::PlayerState;
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::label::Label;
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window, div,
};
use serde::Deserialize;

use crate::models::Models;
use crate::tokens;
use crate::widget::{self, Field, Kind, SettingsError, Widget};

pub(crate) struct Text {
    format: Format,
    session: Entity<PlayerState>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    format: String,
}

impl Widget for Text {
    const ID: &'static str = "text";
    const NAME: &'static str = "Text";
    const DEFAULTS: &'static str = "format = '{title}'";
    const FIELDS: &'static [Field] = &[Field {
        key: "format",
        name: "Format",
        kind: Kind::Format,
    }];
    type File = File;
    type Settings = Format;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Format, SettingsError> {
        let File { format } = widget::read::<Self>(table)?;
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
            .child(Label::new(shown).id("text"))
    }
}

/// `format` rendered for the track that is current, or nothing when there is none.
pub(crate) fn current_track_text(format: &Format, state: &PlayerState) -> String {
    let mut out = String::new();
    if let Some(track) = state.current.as_ref().and_then(|item| state.track(item)) {
        format.render_into(track, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aeri_core::{Source, Track};
    use aeri_player::Item;

    use super::*;

    #[test]
    fn a_track_that_is_in_no_playlist_is_shown_while_it_plays() {
        let mut state = crate::testing::seed().state;
        let track = Track::new(Source::File("loose.flac".into()));
        state.current = Some(Item::Track(Arc::new(track)));
        let format = Format::parse("{filename}", &Fallbacks::default()).expect("parses");

        assert_eq!(current_track_text(&format, &state), "loose");
    }

    #[gpui_kit::test]
    fn what_it_shows_is_a_label(app: &mut gpui_kit::TestAppContext) {
        let seed = crate::testing::seed();
        let mut state = seed.state;
        state.current = Some(Item::Track(crate::testing::track("c", "A", "1")));
        let rig = crate::testing::rig(app, state, aeri_core::PlaybackState::Stopped);
        let format = Format::parse("{title}", &Fallbacks::default()).expect("parses");
        let (_, cx) = app.add_window_view(|window, cx| Text::new(format, &rig.models, window, cx));
        crate::testing::redraw(cx);

        let tree = crate::testing::tree(cx);

        assert_eq!(crate::testing::names(&tree, "Label"), ["c"]);
    }
}
