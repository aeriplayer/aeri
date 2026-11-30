//! A panel that shows which widget it stands in for, until that widget is built.

use aeri_script::Fallbacks;
use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Styled as _, Window, div};

use crate::models::Models;
use crate::tokens;
use crate::widget::{SettingsError, Widget};

/// The ids of the widgets that are not built yet, in the order of the default layout. `Stub<N>`
/// stands in for `IDS[N]`, and a number past the end does not compile.
const IDS: [&str; 10] = [
    "library-tree",
    "filter",
    "search",
    "playlist-tabs",
    "playlist",
    "cover",
    "transport",
    "seekbar",
    "volume",
    "status",
];

pub(crate) struct Stub<const N: usize> {
    settings: usize,
}

impl<const N: usize> Widget for Stub<N> {
    const ID: &'static str = IDS[N];
    type Settings = usize;

    /// Any settings table is accepted, since the widget this stands in for does not exist to read
    /// it; only how many keys it has is kept, to show.
    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<usize, SettingsError> {
        Ok(table.len())
    }

    fn new(settings: usize, _: &Models, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { settings }
    }
}

impl<const N: usize> Render for Stub<N> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_1()
            .p(tokens::SPACE_2)
            .child(div().h(tokens::ROW_HEIGHT).child(Self::ID))
            .child(div().text_size(tokens::TEXT_SMALL).child(format!(
                "{} setting{}",
                self.settings,
                if self.settings == 1 { "" } else { "s" }
            )))
    }
}
