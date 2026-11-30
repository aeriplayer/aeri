//! What the library tree, the filter panels and the search box choose together (the Phase 7
//! brief's D8): each gives a query, or none, and the selection is the tracks that match all.

use std::sync::Arc;

use aeri_core::Track;
use aeri_script::{Key, Query, facet, search};

/// The query a node of the library tree chooses.
///
/// At each level of `levels` it is the value `path` holds there. A path shorter than the levels
/// chooses a whole branch, and an empty path chooses nothing, so it is `None`.
#[must_use]
pub fn path_query(levels: &[Key], path: &[Arc<str>]) -> Option<Query> {
    combine(
        levels
            .iter()
            .zip(path)
            .map(|(key, value)| Some(Query::equals(key, value))),
    )
}

/// The query that matches what every given query matches, or `None` when none is given, which
/// is nothing chosen and not everything.
#[must_use]
pub fn combine(parts: impl IntoIterator<Item = Option<Query>>) -> Option<Query> {
    parts.into_iter().flatten().reduce(Query::and)
}

/// The values of `key` among the tracks `scope` picks, or among all of `tracks` when there is no
/// scope, each with how many tracks have it, as a filter panel or a tree level lists them.
#[must_use]
pub fn counts(tracks: &[Arc<Track>], scope: Option<&Query>, key: &Key) -> Vec<(Arc<str>, usize)> {
    scope.map_or_else(
        || facet(key, tracks),
        |scope| facet(key, &search(scope, tracks)),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use aeri_core::{FieldName, Source};
    use aeri_script::Fallbacks;

    use super::*;

    fn track(tags: &[(&str, &str)]) -> Track {
        let mut track = Track::new(Source::File(PathBuf::from("/m/a.flac")));
        track.tags = tags
            .iter()
            .map(|(name, value)| (FieldName::from(*name), Arc::<str>::from(*value)))
            .collect();
        track
    }

    fn key(source: &str) -> Key {
        Key::parse(source, &Fallbacks::default()).expect("a key")
    }

    fn query(source: &str) -> Query {
        Query::parse(source, &Fallbacks::default()).expect("a query")
    }

    fn path(values: &[&str]) -> Vec<Arc<str>> {
        values.iter().map(|value| Arc::from(*value)).collect()
    }

    #[test]
    fn nothing_chosen_is_none_and_not_everything() {
        assert_eq!(combine([]), None);
        assert_eq!(combine([None, None]), None);
        assert_eq!(path_query(&[key("album")], &[]), None);
    }

    #[test]
    fn one_part_is_itself() {
        assert_eq!(
            combine([None, Some(query("rock")), None]),
            Some(query("rock"))
        );
    }

    #[test]
    fn a_path_chooses_its_value_at_each_level_and_a_short_path_a_branch() {
        let levels = [key("albumartist"), key("album")];
        let branch = path_query(&levels, &path(&["Cher"])).expect("a query");
        let leaf = path_query(&levels, &path(&["Cher", "Believe"])).expect("a query");
        let believe = track(&[("ALBUMARTIST", "Cher"), ("ALBUM", "Believe")]);
        let other = track(&[("ALBUMARTIST", "Cher"), ("ALBUM", "Closer")]);
        let elsewhere = track(&[("ALBUMARTIST", "Sonny"), ("ALBUM", "Believe")]);

        assert!(branch.matches(&believe) && branch.matches(&other) && !branch.matches(&elsewhere));
        assert!(leaf.matches(&believe) && !leaf.matches(&other) && !leaf.matches(&elsewhere));
    }

    #[test]
    fn a_path_longer_than_the_levels_is_cut_to_them() {
        let levels = [key("album")];

        assert_eq!(
            path_query(&levels, &path(&["Believe", "extra"])),
            path_query(&levels, &path(&["Believe"]))
        );
    }

    #[test]
    fn the_tree_a_filter_and_the_search_all_have_to_hold() {
        let tree = path_query(&[key("album")], &path(&["Believe"]));
        let filter = Some(Query::equals(&key("genre"), "Pop"));
        let search = Some(query("title:love"));
        let chosen = combine([tree, filter, search]).expect("a query");

        let all = track(&[("ALBUM", "Believe"), ("GENRE", "Pop"), ("TITLE", "Love")]);
        let wrong_genre = track(&[("ALBUM", "Believe"), ("GENRE", "Rock"), ("TITLE", "Love")]);
        let wrong_title = track(&[("ALBUM", "Believe"), ("GENRE", "Pop"), ("TITLE", "Hate")]);
        let wrong_album = track(&[("ALBUM", "Closer"), ("GENRE", "Pop"), ("TITLE", "Love")]);

        assert!(chosen.matches(&all));
        assert!(!chosen.matches(&wrong_genre));
        assert!(!chosen.matches(&wrong_title));
        assert!(!chosen.matches(&wrong_album));
    }

    #[test]
    fn values_with_quotes_spaces_and_non_ascii_letters_combine_exactly() {
        for value in [
            "Don't Stop",
            "say \"hi\"",
            "  padded  ",
            "Mötley Crüe",
            "日本語 — x",
        ] {
            let chosen = combine([
                path_query(&[key("album")], &path(&[value])),
                Some(query("")),
            ])
            .expect("a query");

            assert!(chosen.matches(&track(&[("ALBUM", value)])), "{value:?}");
            assert!(!chosen.matches(&track(&[("ALBUM", "other")])), "{value:?}");
            assert_eq!(
                Query::parse(chosen.source(), &Fallbacks::default()).expect("it parses"),
                chosen,
                "{value:?}"
            );
        }
    }

    fn shared(tags: &[(&str, &str)]) -> Arc<Track> {
        Arc::new(track(tags))
    }

    #[test]
    fn counts_list_each_value_once_with_how_many_tracks_have_it() {
        let tracks = [
            shared(&[("GENRE", "Pop"), ("ARTIST", "A")]),
            shared(&[("GENRE", "Pop"), ("ARTIST", "B")]),
            shared(&[("GENRE", "Rock"), ("ARTIST", "A")]),
        ];

        let all = counts(&tracks, None, &key("genre"));
        let of_a = counts(&tracks, Some(&query("artist:=a")), &key("genre"));

        assert_eq!(all, [("Pop".into(), 2), ("Rock".into(), 1)]);
        assert_eq!(of_a, [("Pop".into(), 1), ("Rock".into(), 1)]);
    }

    #[test]
    fn a_scope_that_picks_nothing_counts_nothing() {
        let tracks = [shared(&[("GENRE", "Pop")])];

        assert_eq!(
            counts(&tracks, Some(&query("genre:=jazz")), &key("genre")),
            []
        );
    }

    #[test]
    fn a_search_with_a_sort_keeps_it_when_combined() {
        let chosen = combine([
            Some(Query::equals(&key("genre"), "Pop")),
            Some(query("sort:title")),
        ])
        .expect("a query");

        assert!(chosen.is_sorted());
    }
}
