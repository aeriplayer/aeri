//! A track's tags: an open map from field name to one or more values (ADR 0009, ADR 0031).

use std::fmt;
use std::sync::Arc;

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

/// A track's tags: each field holds one or more values, in the order the file gave them.
///
/// Fields are kept sorted by name, so a lookup is a binary search with no hashing and no
/// allocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tags(Box<[Field]>);

/// One field and all its values.
type Field = (FieldName, Box<[Arc<str>]>);

impl Tags {
    /// Every value of `name`, matched case-insensitively. Empty when the field is absent.
    #[must_use]
    pub fn get(&self, name: &str) -> &[Arc<str>] {
        let wanted = || name.bytes().map(|byte| byte.to_ascii_uppercase());
        self.0
            .binary_search_by(|(field, _)| field.as_str().bytes().cmp(wanted()))
            .map_or(&[], |index| self.0[index].1.as_ref())
    }

    /// The first value of `name`, matched case-insensitively.
    #[must_use]
    pub fn first(&self, name: &str) -> Option<&str> {
        self.get(name).first().map(|value| &**value)
    }

    /// Every field with its values, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&FieldName, &[Arc<str>])> {
        self.0.iter().map(|(field, values)| (field, &**values))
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
    /// Sorts by field name and groups each field's values, which keep their input order.
    fn from_iter<I: IntoIterator<Item = (FieldName, Arc<str>)>>(pairs: I) -> Self {
        let mut pairs: Vec<_> = pairs.into_iter().collect();
        pairs.sort_by(|(a, _), (b, _)| a.cmp(b));

        let mut fields: Vec<(FieldName, Vec<Arc<str>>)> = Vec::new();
        for (name, value) in pairs {
            match fields.last_mut() {
                Some((last, values)) if *last == name => values.push(value),
                _ => fields.push((name, vec![value])),
            }
        }

        Self(
            fields
                .into_iter()
                .map(|(name, values)| (name, values.into_boxed_slice()))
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

    proptest! {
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
