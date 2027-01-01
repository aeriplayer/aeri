//! The panels a layout can place.

use aeri_script::Fallbacks;
use gpui_kit::{AnyView, App, AppContext as _, Context, Render, Window};
use serde::de::DeserializeOwned;

use crate::models::Models;

/// Why a widget's settings cannot be used.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SettingsError {
    /// The table does not have the shape the widget reads.
    #[error("{}", .0.message())]
    Shape(#[from] toml::de::Error),

    /// A format or query in the settings does not parse.
    #[error("`{key}` does not parse: {source}")]
    Script {
        /// The settings key it was under.
        key: &'static str,
        /// What the script language said.
        #[source]
        source: aeri_script::ParseError,
    },
}

/// Reads a widget's settings table into `S`, which should reject unknown keys.
pub(crate) fn read<S: DeserializeOwned>(table: &toml::Table) -> Result<S, SettingsError> {
    Ok(toml::Value::Table(table.clone()).try_into()?)
}

/// A panel the layout can place, named by a stable id.
pub(crate) trait Widget: Render + Sized + 'static {
    /// The id the layout file names this widget by.
    const ID: &'static str;

    /// What the menus of edit mode call it.
    const NAME: &'static str;

    /// The `settings` table a new one starts with, as TOML: empty when it needs none.
    const DEFAULTS: &'static str;

    /// This widget's own settings, once read.
    type Settings: 'static;

    /// Reads the widget's `settings` table, parsing every format and query in it with the
    /// player's fallback table, so what [`new`](Self::new) receives is already trusted.
    fn settings(
        table: &toml::Table,
        fallbacks: &Fallbacks,
    ) -> Result<Self::Settings, SettingsError>;

    /// Builds the view.
    fn new(
        settings: Self::Settings,
        models: &Models,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self;
}

/// A widget whose settings have been read, waiting for a window to build its view in.
pub(crate) type Built = Box<dyn FnOnce(&Models, &mut Window, &mut App) -> AnyView>;

/// A widget the registry holds: its id, and how to read its settings.
pub(crate) struct WidgetEntry {
    /// The id the layout names it by.
    pub(crate) id: &'static str,
    /// What the menus of edit mode call it.
    pub(crate) name: &'static str,
    defaults: &'static str,
    load: fn(&toml::Table, &Fallbacks) -> Result<Built, SettingsError>,
}

impl WidgetEntry {
    /// The entry for the widget type `T`.
    pub(crate) const fn of<T: Widget>() -> Self {
        Self {
            id: T::ID,
            name: T::NAME,
            defaults: T::DEFAULTS,
            load: load::<T>,
        }
    }

    /// The settings a new one starts with.
    pub(crate) fn defaults(&self) -> Result<toml::Table, toml::de::Error> {
        self.defaults.parse()
    }

    /// Reads `table` as this widget's settings.
    pub(crate) fn load(
        &self,
        table: &toml::Table,
        fallbacks: &Fallbacks,
    ) -> Result<Built, SettingsError> {
        (self.load)(table, fallbacks)
    }
}

fn load<T: Widget>(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Built, SettingsError> {
    let settings = T::settings(table, fallbacks)?;
    Ok(Box::new(move |models, window, cx| {
        cx.new(|cx| T::new(settings, models, window, cx)).into()
    }))
}
