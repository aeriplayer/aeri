//! Every widget compiled into aeri, by id (ADR 0053).

use crate::widget::{SettingsError, WidgetEntry};
use stub::Stub;

pub(crate) mod playlist;
mod seekbar;
mod stub;
mod tabs;
pub(crate) mod text;
mod transport;
mod volume;

/// Reads the settings of a widget that has none: any key is an error naming the widget.
fn no_settings(id: &str, table: &toml::Table) -> Result<(), SettingsError> {
    table.keys().next().map_or(Ok(()), |key| {
        Err(SettingsError::Shape(
            <toml::de::Error as serde::de::Error>::custom(format!(
                "unknown key `{key}`: {id} has no settings"
            )),
        ))
    })
}

/// The widgets a layout may name. A `Stub` stands in for a widget that a later step builds, and is
/// replaced by that widget's own entry then.
pub(crate) static REGISTRY: &[WidgetEntry] = &[
    WidgetEntry::of::<text::Text>(),
    WidgetEntry::of::<playlist::PlaylistView>(),
    WidgetEntry::of::<tabs::PlaylistTabs>(),
    WidgetEntry::of::<transport::Transport>(),
    WidgetEntry::of::<seekbar::Seekbar>(),
    WidgetEntry::of::<volume::VolumeSlider>(),
    WidgetEntry::of::<Stub<0>>(),
    WidgetEntry::of::<Stub<1>>(),
    WidgetEntry::of::<Stub<2>>(),
    WidgetEntry::of::<Stub<3>>(),
    WidgetEntry::of::<Stub<4>>(),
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
