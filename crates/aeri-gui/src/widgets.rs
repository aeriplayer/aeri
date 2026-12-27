//! Every widget compiled into aeri, by id.

use crate::widget::{SettingsError, WidgetEntry};

mod add_to;
mod cover;
mod filter;
mod health;
mod library_tree;
pub(crate) mod playlist;
pub(crate) mod search;
mod seekbar;
pub(crate) mod status;
pub(crate) mod tabs;
pub(crate) mod text;
pub(crate) mod transport;
mod volume;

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
