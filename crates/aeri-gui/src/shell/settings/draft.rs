//! What the settings form holds, read from a widget's `settings` table and written back to one.
//!
//! Only what was changed is written: a setting left as it was keeps the spelling the file has,
//! and one the file leaves out stays left out.

use crate::widget::{Field, Kind, Place};
use crate::widgets::track_rows::{Align, ColumnFile};

/// What the form holds of one setting.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Value {
    /// A format or a key.
    Text(String),
    /// A list of keys.
    List(Vec<String>),
    /// Columns.
    Columns(Vec<Column>),
}

/// What the form holds of one column.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Column {
    /// Its table in the file, empty for a column the form added.
    pub(super) from: toml::Table,
    pub(super) title: String,
    pub(super) format: String,
    /// Empty for a column that shares what is left.
    pub(super) width: String,
    pub(super) align: Align,
    /// Empty for a column that does not say.
    pub(super) sort: String,
}

/// Something in the form that cannot be used, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mistake {
    pub(super) at: Place,
    pub(super) message: String,
}

impl From<&ColumnFile> for Column {
    fn from(file: &ColumnFile) -> Self {
        Self {
            from: toml::Table::new(),
            title: file.title.clone(),
            format: file.format.clone(),
            width: file
                .width
                .map_or_else(String::new, |width| width.to_string()),
            align: file.align,
            sort: file.sort.clone().unwrap_or_default(),
        }
    }
}

fn text(value: Option<&toml::Value>) -> String {
    value
        .and_then(toml::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// The alignment a column's table says, or the one a column that says none has.
fn align_of(column: &toml::Table) -> Align {
    let written = column.get("align").and_then(toml::Value::as_str);
    Align::ALL
        .into_iter()
        .find(|align| written == Some(align.written()))
        .unwrap_or_default()
}

fn column_of(table: &toml::Table) -> Column {
    Column {
        from: table.clone(),
        title: text(table.get("title")),
        format: text(table.get("format")),
        width: table
            .get("width")
            .and_then(toml::Value::as_integer)
            .map_or_else(String::new, |width| width.to_string()),
        align: align_of(table),
        sort: text(table.get("sort")),
    }
}

/// What the form starts with for `field` of the settings `table`.
pub(super) fn value_of(table: &toml::Table, field: &Field) -> Value {
    let held = table.get(field.key);
    let array = held.and_then(toml::Value::as_array);
    match field.kind {
        Kind::Format | Kind::OptionalFormat | Kind::Key => Value::Text(text(held)),
        Kind::Keys { .. } => Value::List(
            array
                .into_iter()
                .flatten()
                .map(|key| text(Some(key)))
                .collect(),
        ),
        Kind::Columns { absent, .. } => Value::Columns(array.map_or_else(
            || absent().iter().map(Column::from).collect(),
            |columns| {
                columns
                    .iter()
                    .filter_map(toml::Value::as_table)
                    .map(column_of)
                    .collect()
            },
        )),
    }
}

/// The table of the column at `index`: what it was, with what the form changed of it.
fn column_table(column: &Column, index: usize) -> Result<toml::Table, Mistake> {
    let mut table = column.from.clone();
    table.insert("title".to_owned(), column.title.clone().into());
    table.insert("format".to_owned(), column.format.clone().into());
    let width = column.width.trim();
    if width.is_empty() {
        table.remove("width");
    } else {
        let width: u16 = width.parse().map_err(|_| Mistake {
            at: Place {
                key: Some("columns"),
                entry: Some((index, Some("width"))),
            },
            message: format!("`width` is a whole number of pixels, up to {}", u16::MAX),
        })?;
        table.insert("width".to_owned(), i64::from(width).into());
    }
    if column.align != align_of(&column.from) {
        table.insert("align".to_owned(), column.align.written().into());
    }
    if column.sort.is_empty() {
        table.remove("sort");
    } else {
        table.insert("sort".to_owned(), column.sort.clone().into());
    }
    Ok(table)
}

fn columns_value(columns: &[Column]) -> Result<toml::Value, Mistake> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| column_table(column, index).map(toml::Value::from))
        .collect::<Result<Vec<_>, _>>()
        .map(toml::Value::from)
}

/// Writes into `table` what the form holds for `field`.
pub(super) fn apply(table: &mut toml::Table, field: &Field, value: &Value) -> Result<(), Mistake> {
    let new = match value {
        Value::Text(text) => {
            if text.is_empty() && matches!(field.kind, Kind::OptionalFormat) {
                table.remove(field.key);
                return Ok(());
            }
            toml::Value::from(text.clone())
        }
        Value::List(keys) => toml::Value::from(keys.clone()),
        Value::Columns(columns) => {
            let new = columns_value(columns)?;
            if let Kind::Columns { absent, .. } = field.kind
                && !table.contains_key(field.key)
            {
                let absent: Vec<_> = absent().iter().map(Column::from).collect();
                if new == columns_value(&absent)? {
                    return Ok(());
                }
            }
            new
        }
    };
    table.insert(field.key.to_owned(), new);
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Value, apply, value_of};
    use crate::widget::tests::keys_of;
    use crate::widgets::REGISTRY;
    use crate::widgets::track_rows::{Align, ColumnFile};

    fn applied(source: &str) -> impl Iterator<Item = (&'static str, toml::Table, toml::Table)> {
        let table: toml::Table = source.parse().expect("TOML");
        REGISTRY.iter().filter_map(move |entry| {
            let mut written = table.clone();
            for field in entry.fields {
                apply(&mut written, field, &value_of(&table, field)).expect("it applies");
            }
            (!entry.fields.is_empty()).then(|| (entry.id, table.clone(), written))
        })
    }

    #[test]
    fn a_form_left_as_it_was_writes_the_settings_it_was_read_from() {
        for entry in REGISTRY {
            let table = entry.defaults().expect("TOML");
            let mut written = table.clone();

            for field in entry.fields {
                apply(&mut written, field, &value_of(&table, field)).expect("it applies");
            }

            assert_eq!(written, table, "{}", entry.id);
        }
    }

    #[test]
    fn a_setting_the_file_leaves_out_stays_left_out() {
        for (id, _, written) in applied("") {
            // A format or a key that must be there starts empty.
            assert!(!written.contains_key("columns"), "{id}: {written:?}");
            assert!(!written.contains_key("group"), "{id}: {written:?}");
        }
    }

    #[test]
    fn a_column_keeps_what_it_says_and_what_it_leaves_out() {
        let source = "columns = [{ title = 'A', format = '{a}', align = 'left' }, \
                      { title = 'B', format = '{b}', width = 40 }]";

        for (id, table, written) in applied(source) {
            if id == "playlist" || id == "queue" {
                assert_eq!(written["columns"], table["columns"], "{id}");
            }
        }
    }

    #[test]
    fn a_column_is_written_with_the_alignment_picked_whatever_it_said() {
        let columns = REGISTRY
            .iter()
            .filter(|entry| entry.id == "playlist")
            .flat_map(|entry| entry.fields)
            .find(|field| field.key == "columns")
            .expect("the playlist's columns");
        for said in [
            "",
            ", align = 'left'",
            ", align = 'center'",
            ", align = 'right'",
        ] {
            for picked in Align::ALL {
                let source = format!("columns = [{{ title = 'A', format = '{{a}}'{said} }}]");
                let mut table: toml::Table = source.parse().expect("TOML");
                let Value::Columns(mut held) = value_of(&table, columns) else {
                    panic!("columns");
                };
                held[0].align = picked;

                apply(&mut table, columns, &Value::Columns(held)).expect("it applies");

                let Value::Columns(read) = value_of(&table, columns) else {
                    panic!("columns");
                };
                assert_eq!(read[0].align, picked, "{said}");
            }
        }
    }

    #[test]
    fn the_form_has_a_box_for_every_key_of_a_column() {
        assert_eq!(
            keys_of::<ColumnFile>(),
            Some(["title", "format", "width", "align", "sort"].as_slice())
        );
    }

    #[test]
    fn every_widget_lists_the_settings_it_reads() {
        for entry in REGISTRY {
            let mut listed: Vec<_> = entry.fields.iter().map(|field| field.key).collect();
            let mut read = entry
                .reads()
                .unwrap_or_else(|| panic!("{}: its settings are not a plain struct", entry.id))
                .to_vec();
            listed.sort_unstable();
            read.sort_unstable();

            assert_eq!(listed, read, "{}", entry.id);
        }
    }

    proptest! {
        #[test]
        fn a_text_written_is_the_text_read_back(text in ".*") {
            for entry in REGISTRY {
                for field in entry.fields {
                    let mut table = entry.defaults().expect("TOML");
                    if !matches!(value_of(&table, field), Value::Text(_)) {
                        continue;
                    }

                    apply(&mut table, field, &Value::Text(text.clone())).expect("it applies");

                    prop_assert_eq!(value_of(&table, field), Value::Text(text.clone()));
                }
            }
        }
    }
}
