//! A track's tags: an open map from field name to one or more values (ADR 0009, ADR 0031).

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use crate::fold::fold;

/// A field name, normalised to ASCII upper case (ADR 0031). Compared and ordered in that form.
///
/// Non-ASCII letters are left as they are.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldName(Arc<str>);

impl FieldName {
    /// The name in its normalised form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for FieldName {
    fn from(name: &str) -> Self {
        Self(name.to_ascii_uppercase().into())
    }
}

impl From<Arc<str>> for FieldName {
    /// Reuses `name` when it is already upper case, so interned names stay shared.
    fn from(name: Arc<str>) -> Self {
        if name.bytes().any(|byte| byte.is_ascii_lowercase()) {
            Self::from(&*name)
        } else {
            Self(name)
        }
    }
}

impl fmt::Display for FieldName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A tag value and its folded key (see [`fold`]), which no one can pair with another value's key.
///
/// The key is the same allocation as the value when folding changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    value: Arc<str>,
    key: Arc<str>,
}

impl Keyed {
    /// `value` with its key.
    #[must_use]
    pub fn new(value: Arc<str>) -> Self {
        let key = match fold(&value) {
            Cow::Borrowed(_) => Arc::clone(&value),
            Cow::Owned(folded) => Arc::from(folded),
        };
        Self { value, key }
    }

    /// The text as the file holds it.
    #[must_use]
    pub fn value(&self) -> &Arc<str> {
        &self.value
    }

    /// The text folded for matching and sorting.
    #[must_use]
    pub fn key(&self) -> &Arc<str> {
        &self.key
    }
}

/// A track's tags: each field holds one or more values, in the order the file gave them, and
/// the folded key of each.
///
/// Fields are kept sorted by name, so a lookup is a binary search with no hashing and no
/// allocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tags(Box<[Field]>);

/// One field, its values, and their keys, index for index.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: FieldName,
    values: Box<[Arc<str>]>,
    keys: Box<[Arc<str>]>,
}

impl Tags {
    fn field(&self, name: &str) -> Option<&Field> {
        let wanted = || name.bytes().map(|byte| byte.to_ascii_uppercase());
        self.0
            .binary_search_by(|field| field.name.as_str().bytes().cmp(wanted()))
            .ok()
            .map(|index| &self.0[index])
    }

    /// Every value of `name`, matched case-insensitively. Empty when the field is absent.
    #[must_use]
    pub fn get(&self, name: &str) -> &[Arc<str>] {
        self.field(name).map_or(&[], |field| &field.values)
    }

    /// The folded key of each value of `name`, index for index with [`get`](Self::get).
    #[must_use]
    pub fn folded(&self, name: &str) -> &[Arc<str>] {
        self.field(name).map_or(&[], |field| &field.keys)
    }

    /// The first value of `name`, matched case-insensitively.
    #[must_use]
    pub fn first(&self, name: &str) -> Option<&str> {
        self.get(name).first().map(|value| &**value)
    }

    /// Every field with its values, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&FieldName, &[Arc<str>])> {
        self.0.iter().map(|field| (&field.name, &*field.values))
    }

    /// The first `TITLE`.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.first("TITLE")
    }

    /// The first `ARTIST`.
    #[must_use]
    pub fn artist(&self) -> Option<&str> {
        self.first("ARTIST")
    }

    /// The first `ALBUM`.
    #[must_use]
    pub fn album(&self) -> Option<&str> {
        self.first("ALBUM")
    }

    /// The first `ALBUMARTIST`.
    #[must_use]
    pub fn album_artist(&self) -> Option<&str> {
        self.first("ALBUMARTIST")
    }
}

impl FromIterator<(FieldName, Arc<str>)> for Tags {
    /// Folds each value, then collects as for keyed values. A caller that holds the same values
    /// many times over should keep their [`Keyed`] and collect those, which folds nothing.
    fn from_iter<I: IntoIterator<Item = (FieldName, Arc<str>)>>(pairs: I) -> Self {
        pairs
            .into_iter()
            .map(|(name, value)| (name, Keyed::new(value)))
            .collect()
    }
}

impl FromIterator<(FieldName, Keyed)> for Tags {
    /// Sorts by field name and groups each field's values, which keep their input order.
    fn from_iter<I: IntoIterator<Item = (FieldName, Keyed)>>(pairs: I) -> Self {
        let mut pairs: Vec<_> = pairs.into_iter().collect();
        pairs.sort_by(|(a, _), (b, _)| a.cmp(b));

        let mut fields: Vec<(FieldName, Vec<Keyed>)> = Vec::new();
        for (name, keyed) in pairs {
            match fields.last_mut() {
                Some((last, values)) if *last == name => values.push(keyed),
                _ => fields.push((name, vec![keyed])),
            }
        }

        Self(
            fields
                .into_iter()
                .map(|(name, keyed)| Field {
                    name,
                    values: keyed.iter().map(|each| Arc::clone(&each.value)).collect(),
                    keys: keyed.iter().map(|each| Arc::clone(&each.key)).collect(),
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const NONE: [&str; 0] = [];

    fn tags<const N: usize>(pairs: [(&str, &str); N]) -> Tags {
        pairs
            .into_iter()
            .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
            .collect()
    }

    fn values<'a>(tags: &'a Tags, name: &str) -> Vec<&'a str> {
        tags.get(name).iter().map(|value| &**value).collect()
    }

    #[test]
    fn a_field_name_is_upper_cased_ascii_only() {
        assert_eq!(FieldName::from("Album Artist").as_str(), "ALBUM ARTIST");
        assert_eq!(FieldName::from("Été").as_str(), "ÉTé");
        assert_eq!(FieldName::from("mood").to_string(), "MOOD");
    }

    #[test]
    fn an_upper_case_shared_name_is_reused_and_any_other_is_normalised() {
        let shared: Arc<str> = Arc::from("TITLE");

        let reused = FieldName::from(Arc::clone(&shared));
        let normalised = FieldName::from(Arc::<str>::from("Title"));

        assert!(Arc::ptr_eq(&reused.0, &shared));
        assert_eq!(normalised, reused);
        assert!(!Arc::ptr_eq(&normalised.0, &shared));
    }

    #[test]
    fn lookup_ignores_ascii_case() {
        let tags = tags([("Title", "Song")]);

        assert_eq!(values(&tags, "TITLE"), ["Song"]);
        assert_eq!(values(&tags, "title"), ["Song"]);
        assert_eq!(values(&tags, "tItLe"), ["Song"]);
        assert_eq!(tags.first("title"), Some("Song"));
    }

    #[test]
    fn an_absent_field_is_empty() {
        let tags = tags([("TITLE", "Song")]);

        assert_eq!(values(&tags, "ARTIST"), NONE);
        assert_eq!(tags.first("ARTIST"), None);
        assert_eq!(values(&Tags::default(), "TITLE"), NONE);
    }

    #[test]
    fn a_prefix_of_a_field_name_is_not_that_field() {
        let tags = tags([("ALBUMARTIST", "Band")]);

        assert_eq!(values(&tags, "ALBUM"), NONE);
        assert_eq!(values(&tags, "ALBUMARTISTS"), NONE);
    }

    #[test]
    fn values_of_one_field_keep_their_input_order() {
        let tags = tags([
            ("ARTIST", "b"),
            ("TITLE", "t"),
            ("artist", "a"),
            ("ARTIST", "c"),
        ]);

        assert_eq!(values(&tags, "ARTIST"), ["b", "a", "c"]);
        assert_eq!(tags.first("ARTIST"), Some("b"));
    }

    #[test]
    fn iteration_is_in_name_order() {
        let tags = tags([
            ("TITLE", "t"),
            ("ALBUM", "a"),
            ("ARTIST", "x"),
            ("ARTIST", "y"),
        ]);

        let seen: Vec<_> = tags
            .iter()
            .map(|(name, values)| (name.as_str(), values.len()))
            .collect();

        assert_eq!(seen, [("ALBUM", 1), ("ARTIST", 2), ("TITLE", 1)]);
    }

    #[test]
    fn the_typed_accessors_read_their_fields() {
        let tags = tags([
            ("TITLE", "t"),
            ("ARTIST", "a"),
            ("ALBUM", "l"),
            ("ALBUMARTIST", "aa"),
        ]);

        assert_eq!(tags.title(), Some("t"));
        assert_eq!(tags.artist(), Some("a"));
        assert_eq!(tags.album(), Some("l"));
        assert_eq!(tags.album_artist(), Some("aa"));
        assert_eq!(Tags::default().title(), None);
        assert_eq!(Tags::default().artist(), None);
        assert_eq!(Tags::default().album(), None);
        assert_eq!(Tags::default().album_artist(), None);
    }

    #[test]
    fn keys_are_the_folded_values_index_for_index() {
        let tags = tags([
            ("ARTIST", "Mgła"),
            ("ARTIST", "Motörhead"),
            ("TITLE", "Song"),
        ]);

        let keys: Vec<&str> = tags.folded("artist").iter().map(|key| &**key).collect();

        assert_eq!(keys, ["mgla", "motorhead"]);
        assert_eq!(tags.folded("ARTIST").len(), tags.get("ARTIST").len());
        assert_eq!(&*tags.folded("TITLE")[0], "song");
        assert_eq!(values(&tags, "ALBUM"), NONE);
        assert_eq!(tags.folded("ALBUM").len(), 0);
    }

    #[test]
    fn a_key_shares_the_value_when_folding_changes_nothing() {
        let value: Arc<str> = Arc::from("already folded");

        let keyed = Keyed::new(Arc::clone(&value));

        assert!(Arc::ptr_eq(keyed.key(), &value));
        assert!(Arc::ptr_eq(keyed.value(), &value));
        let changed = Keyed::new(Arc::from("Changed"));
        assert_eq!(&**changed.value(), "Changed");
        assert_eq!(&**changed.key(), "changed");
    }

    #[test]
    fn keyed_values_collect_to_the_same_tags_as_plain_ones() {
        let plain = tags([("ARTIST", "Ænima"), ("TITLE", "t")]);

        let keyed: Tags = [("ARTIST", "Ænima"), ("TITLE", "t")]
            .into_iter()
            .map(|(name, value)| (FieldName::from(name), Keyed::new(Arc::from(value))))
            .collect();

        assert_eq!(keyed, plain);
    }

    proptest! {
        #[test]
        fn every_value_has_the_key_that_folding_it_gives(
            pairs in prop::collection::vec((0_usize..3, "\\PC{0,6}"), 0..12),
        ) {
            const NAMES: [&str; 3] = ["TITLE", "ARTIST", "X Y"];
            let tags: Tags = pairs
                .iter()
                .map(|(field, value)| (FieldName::from(NAMES[*field]), Arc::<str>::from(value.as_str())))
                .collect();

            for name in NAMES {
                let values = tags.get(name);
                let keys = tags.folded(name);
                prop_assert_eq!(values.len(), keys.len());
                for (value, key) in values.iter().zip(keys) {
                    prop_assert_eq!(&**key, &*fold(value));
                }
            }
        }

        #[test]
        fn interleaving_fields_differently_collects_to_the_same_tags(
            pairs in prop::collection::vec((0_usize..4, "[a-z]{0,3}"), 0..24),
            keys in prop::collection::vec(any::<u8>(), 4),
        ) {
            const NAMES: [&str; 4] = ["Title", "ARTIST", "album", "x y"];
            let build = |pairs: &[(usize, String)]| -> Tags {
                pairs
                    .iter()
                    .map(|(field, value)| (FieldName::from(NAMES[*field]), Arc::<str>::from(value.as_str())))
                    .collect()
            };

            // A stable sort on a per-field key reorders across fields and keeps each field's
            // own order, so the two inputs differ only in how fields interleave.
            let mut shuffled = pairs.clone();
            shuffled.sort_by_key(|(field, _)| keys[*field]);

            prop_assert_eq!(build(&pairs), build(&shuffled));
        }

        #[test]
        fn each_field_holds_exactly_its_own_values_in_order(
            pairs in prop::collection::vec((0_usize..4, "[a-z]{0,3}"), 0..24),
        ) {
            const NAMES: [&str; 4] = ["TITLE", "ARTIST", "ALBUM", "X Y"];
            let tags: Tags = pairs
                .iter()
                .map(|(field, value)| (FieldName::from(NAMES[*field]), Arc::<str>::from(value.as_str())))
                .collect();

            for (index, name) in NAMES.iter().enumerate() {
                let expected: Vec<&str> = pairs
                    .iter()
                    .filter(|(field, _)| *field == index)
                    .map(|(_, value)| value.as_str())
                    .collect();
                prop_assert_eq!(values(&tags, name), expected);
            }
        }
    }
}
