//! The fallback table: which fields stand in for a missing one (ADR 0042, `docs/SCRIPTING.md`).

use std::collections::BTreeMap;

use aeri_core::FieldName;

use crate::query::DEFAULT_FIELDS;
use crate::tree::{Expr, Field};

/// Field name → the fields to try, in order, when it is missing.
///
/// With `artist = ["albumartist", "composer"]`, `{artist}` shows the artist, or else the album
/// artist, or else the composer. A chain lists tags and properties and is never expanded further,
/// so no table can loop. `raw(artist)` is the tag alone.
///
/// The empty table, [`Default::default`], gives every name its own tag and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fallbacks(BTreeMap<FieldName, Box<[Field]>>);

impl Fallbacks {
    /// foobar2000's remappings, the table a new settings file is written with.
    #[must_use]
    pub fn defaults() -> Self {
        let mut table = Self::default();
        table.insert("artist", &["albumartist", "composer", "performer"]);
        table.insert("albumartist", &["artist", "composer", "performer"]);
        table.insert("album", &["venue"]);
        table.insert("title", &["filename"]);
        table
    }

    /// Sets the chain for `name`, replacing any it had. An empty chain removes it, so the name
    /// stands for its own tag. Names ignore case, and a name in a chain that is a property's
    /// (`filename`) means the property.
    pub fn insert(&mut self, name: &str, chain: &[impl AsRef<str>]) {
        let name = FieldName::from(name);
        let fields: Box<[Field]> = chain
            .iter()
            .map(|entry| Field::resolve(entry.as_ref()))
            .filter(|field| *field != Field::Tag(name.clone()))
            .collect();
        if fields.is_empty() {
            self.0.remove(&name);
        } else {
            self.0.insert(name, fields);
        }
    }

    /// Each entry as its name and chain, lower case and sorted by name, for writing the table out.
    pub fn entries(&self) -> impl Iterator<Item = (String, Vec<String>)> + '_ {
        self.0.iter().map(|(name, chain)| {
            let chain = chain
                .iter()
                .map(|field| match field {
                    Field::Tag(tag) => tag.as_str().to_lowercase(),
                    Field::Property(property) => property.name().to_owned(),
                })
                .collect();
            (name.as_str().to_lowercase(), chain)
        })
    }

    /// What the name `name` stands for: a property, or a tag with its chain, or a tag alone.
    pub(crate) fn resolve(&self, name: &str) -> Expr {
        match Field::resolve(name) {
            Field::Tag(tag) => match self.0.get(&tag) {
                Some(chain) => {
                    let mut terms = vec![Expr::Field(Field::Tag(tag))];
                    terms.extend(chain.iter().cloned().map(Expr::Field));
                    Expr::Or(terms.into_boxed_slice())
                }
                None => Expr::Field(Field::Tag(tag)),
            },
            property @ Field::Property(_) => Expr::Field(property),
        }
    }

    /// The tags a bare word is looked for in: the default fields and the tags their chains add.
    pub(crate) fn search_fields(&self) -> Box<[FieldName]> {
        let mut fields: Vec<FieldName> = Vec::new();
        for name in DEFAULT_FIELDS {
            let name = FieldName::from(name);
            let chain = self.0.get(&name).into_iter().flatten();
            let tags = chain.filter_map(|field| match field {
                Field::Tag(tag) => Some(tag.clone()),
                Field::Property(_) => None,
            });
            for tag in std::iter::once(name).chain(tags) {
                if !fields.contains(&tag) {
                    fields.push(tag);
                }
            }
        }
        fields.into_boxed_slice()
    }
}

#[cfg(test)]
mod tests;
