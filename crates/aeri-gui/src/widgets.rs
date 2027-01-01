//! Every widget compiled into aeri, by id.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Context, Div, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Window, div,
};

use crate::tokens;
use crate::widget::{SettingsError, WidgetEntry};

mod add_to;
mod cover;
mod filter;
mod health;
pub(crate) mod library_tree;
pub(crate) mod list;
pub(crate) mod playlist;
mod queue;
pub(crate) mod search;
mod seekbar;
pub(crate) mod status;
pub(crate) mod tabs;
pub(crate) mod text;
pub(crate) mod track_rows;
pub(crate) mod transport;
mod volume;
pub(crate) mod whole_row;

/// Has Space and Enter press `control` while it has the focus, whatever `keys.toml` binds them
/// to in `global`. Every button and tab bar outside a dialog goes in one; a dialog has no
/// `global` keys.
pub(crate) fn control(control: impl IntoElement) -> Div {
    div()
        .flex_none()
        .key_context(crate::keys::CONTROL_CONTEXT)
        .child(control)
}

/// What follows the pointer while something in a widget is dragged.
struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px(tokens::SPACE_2)
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(self.0.clone())
    }
}

/// A settings table that has the right shape but says something that cannot be used.
fn invalid(message: String) -> SettingsError {
    SettingsError::Shape(<toml::de::Error as serde::de::Error>::custom(message))
}

/// Reads the settings of a widget that has none: any key is an error naming the widget.
fn no_settings(id: &str, table: &toml::Table) -> Result<(), SettingsError> {
    table.keys().next().map_or(Ok(()), |key| {
        Err(invalid(format!(
            "unknown key `{key}`: {id} has no settings"
        )))
    })
}

/// The widgets a layout may name.
pub(crate) static REGISTRY: &[WidgetEntry] = &[
    WidgetEntry::of::<text::Text>(),
    WidgetEntry::of::<playlist::PlaylistView>(),
    WidgetEntry::of::<queue::QueueView>(),
    WidgetEntry::of::<tabs::PlaylistTabs>(),
    WidgetEntry::of::<search::Search>(),
    WidgetEntry::of::<filter::Filter>(),
    WidgetEntry::of::<health::Health>(),
    WidgetEntry::of::<library_tree::LibraryTree>(),
    WidgetEntry::of::<transport::Transport>(),
    WidgetEntry::of::<seekbar::Seekbar>(),
    WidgetEntry::of::<volume::VolumeSlider>(),
    WidgetEntry::of::<cover::CoverArt>(),
    WidgetEntry::of::<status::Status>(),
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::REGISTRY;

    #[test]
    fn every_id_in_the_registry_is_unique() {
        let ids: HashSet<&str> = REGISTRY.iter().map(|entry| entry.id).collect();

        assert_eq!(ids.len(), REGISTRY.len());
    }
}
