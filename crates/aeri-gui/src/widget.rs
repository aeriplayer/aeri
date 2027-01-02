//! The panels a layout can place.

use aeri_script::Fallbacks;
use gpui_kit::{AnyView, App, AppContext as _, Context, Render, Window};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::models::Models;
use crate::widgets::track_rows::ColumnFile;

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

    /// A setting of the right shape that cannot be used.
    #[error("{message}")]
    Value {
        /// The settings key it was under.
        key: &'static str,
        /// What is wrong, naming the key.
        message: String,
    },

    /// One entry of a list cannot be used.
    #[error("{source}")]
    Entry {
        /// The settings key of the list.
        key: &'static str,
        /// Where in the list, counting from 0.
        index: usize,
        /// Why.
        #[source]
        source: Box<Self>,
    },
}

/// Where in a widget's settings something is wrong, as far as is known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Place {
    /// The settings key.
    pub(crate) key: Option<&'static str>,
    /// The entry of that key's list, and the key within the entry.
    pub(crate) entry: Option<(usize, Option<&'static str>)>,
}

impl SettingsError {
    /// Where in the settings the error is.
    pub(crate) fn place(&self) -> Place {
        match self {
            Self::Shape(_) => Place::default(),
            Self::Script { key, .. } | Self::Value { key, .. } => Place {
                key: Some(key),
                entry: None,
            },
            Self::Entry { key, index, source } => Place {
                key: Some(key),
                entry: Some((*index, source.place().key)),
            },
        }
    }
}

/// Reads a widget's settings table as the keys the widget declares.
pub(crate) fn read<W: Widget>(table: &toml::Table) -> Result<W::File, SettingsError> {
    Ok(toml::Value::Table(table.clone()).try_into()?)
}

/// The settings of a widget that has none.
#[derive(Deserialize)]
pub(crate) struct NoSettings;

/// One setting of a widget, as the settings form draws it.
#[derive(Debug)]
pub(crate) struct Field {
    /// Its key in the `settings` table.
    pub(crate) key: &'static str,
    /// What the form calls it.
    pub(crate) name: &'static str,
    /// What it holds.
    pub(crate) kind: Kind,
}

/// What a setting holds.
#[derive(Debug)]
pub(crate) enum Kind {
    /// A format.
    Format,
    /// A format that can be left out.
    OptionalFormat,
    /// A key that tracks are grouped by.
    Key,
    /// A list of keys.
    Keys {
        /// What the form calls one of them.
        one: &'static str,
    },
    /// The columns of a list of tracks.
    Columns {
        /// Whether a column can say what its title sorts by.
        sorts: bool,
        /// The columns there are when the settings give none.
        absent: fn() -> Vec<ColumnFile>,
    },
}

/// A panel the layout can place, named by a stable id.
pub(crate) trait Widget: Render + Sized + 'static {
    /// The id the layout file names this widget by.
    const ID: &'static str;

    /// What the menus of edit mode call it.
    const NAME: &'static str;

    /// The `settings` table a new one starts with, as TOML: empty when it needs none.
    const DEFAULTS: &'static str;

    /// Every setting it has, in the order the settings form draws them.
    const FIELDS: &'static [Field];

    /// The `settings` table as the file writes it: its keys are those of [`FIELDS`](Self::FIELDS).
    type File: DeserializeOwned;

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
    /// Every setting it has.
    pub(crate) fields: &'static [Field],
    /// The keys [`Widget::File`] reads.
    #[cfg(test)]
    reads: fn() -> Option<&'static [&'static str]>,
    load: fn(&toml::Table, &Fallbacks) -> Result<Built, SettingsError>,
}

impl WidgetEntry {
    /// The entry for the widget type `T`.
    pub(crate) const fn of<T: Widget>() -> Self {
        Self {
            id: T::ID,
            name: T::NAME,
            defaults: T::DEFAULTS,
            fields: T::FIELDS,
            #[cfg(test)]
            reads: tests::keys_of::<T::File>,
            load: load::<T>,
        }
    }

    /// The settings a new one starts with.
    pub(crate) fn defaults(&self) -> Result<toml::Table, toml::de::Error> {
        self.defaults.parse()
    }

    /// The keys the widget reads from its settings.
    #[cfg(test)]
    pub(crate) fn reads(&self) -> Option<&'static [&'static str]> {
        (self.reads)()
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

#[cfg(test)]
pub(crate) mod tests {
    use serde::de::value::Error;
    use serde::de::{DeserializeOwned, Deserializer, Error as _, Visitor};
    use serde::forward_to_deserialize_any;

    /// Takes down the field names a struct asks for, and reads nothing.
    struct Probe<'a>(&'a mut Option<&'static [&'static str]>);

    impl<'de> Deserializer<'de> for Probe<'_> {
        type Error = Error;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
            Err(Error::custom("only the field names are asked for"))
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            fields: &'static [&'static str],
            _: V,
        ) -> Result<V::Value, Error> {
            *self.0 = Some(fields);
            Err(Error::custom("only the field names are asked for"))
        }

        // A unit struct is what a widget with no settings reads.
        fn deserialize_unit_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            _: V,
        ) -> Result<V::Value, Error> {
            *self.0 = Some(&[]);
            Err(Error::custom("only the field names are asked for"))
        }

        forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit newtype_struct seq tuple tuple_struct map enum identifier ignored_any
        }
    }

    /// The keys that reading an `S` takes, or `None` when `S` is no plain struct.
    pub(crate) fn keys_of<S: DeserializeOwned>() -> Option<&'static [&'static str]> {
        let mut keys = None;
        // It always fails, having no data to read.
        let _ = S::deserialize(Probe(&mut keys));
        keys
    }
}
