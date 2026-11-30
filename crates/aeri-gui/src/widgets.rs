//! Every widget compiled into aeri, by id (ADR 0053).

use crate::widget::WidgetEntry;
use stub::Stub;

pub(crate) mod playlist;
mod stub;
mod tabs;
pub(crate) mod text;

/// The widgets a layout may name. A `Stub` stands in for a widget that a later step builds, and is
/// replaced by that widget's own entry then.
pub(crate) static REGISTRY: &[WidgetEntry] = &[
    WidgetEntry::of::<text::Text>(),
    WidgetEntry::of::<playlist::PlaylistView>(),
    WidgetEntry::of::<tabs::PlaylistTabs>(),
    WidgetEntry::of::<Stub<0>>(),
    WidgetEntry::of::<Stub<1>>(),
    WidgetEntry::of::<Stub<2>>(),
    WidgetEntry::of::<Stub<3>>(),
    WidgetEntry::of::<Stub<4>>(),
    WidgetEntry::of::<Stub<5>>(),
    WidgetEntry::of::<Stub<6>>(),
    WidgetEntry::of::<Stub<7>>(),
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
