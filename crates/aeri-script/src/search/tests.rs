use std::path::PathBuf;
use std::time::Duration;

use aeri_core::{FieldName, Source, Track};
use proptest::prelude::*;

use super::*;
use crate::fallbacks::Fallbacks;

/// A track whose `ID` tag is `id`, with the other tags given.
fn track(id: usize, tags: &[(&str, &str)]) -> Arc<Track> {
    let mut track = Track::new(Source::File(PathBuf::from(format!("/0/{id}.ogg"))));
    let id = id.to_string();
    track.tags = std::iter::once(("ID", id.as_str()))
        .chain(tags.iter().copied())
        .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
        .collect();
    track
        .properties
        .duration
        .replace(Duration::from_secs(u64::try_from(id.len()).unwrap_or(0)));
    Arc::new(track)
}

fn library(rows: &[&[(&str, &str)]]) -> Vec<Arc<Track>> {
    rows.iter()
        .enumerate()
        .map(|(id, tags)| track(id, tags))
        .collect()
}

fn query(source: &str) -> Query {
    Query::parse(source, &Fallbacks::default()).expect("the query parses")
}

fn id_of(track: &Arc<Track>) -> usize {
    track
        .tags
        .first("ID")
        .and_then(|id| id.parse().ok())
        .expect("every track has a numeric ID")
}

fn ids(tracks: &[Arc<Track>]) -> Vec<String> {
    tracks
        .iter()
        .map(|track| {
            track
                .tags
                .first("ID")
                .expect("every track has an ID")
                .to_owned()
        })
        .collect()
}

fn found(source: &str, tracks: &[Arc<Track>]) -> Vec<String> {
    ids(&search(&query(source), tracks))
}

#[test]
fn without_directives_the_matches_keep_their_order() {
    let tracks = library(&[
        &[("ARTIST", "b")],
        &[("ARTIST", "a")],
        &[("ARTIST", "b")],
        &[("ARTIST", "c")],
    ]);

    assert_eq!(found("", &tracks), ["0", "1", "2", "3"]);
    assert_eq!(found("artist:b", &tracks), ["0", "2"]);
    assert_eq!(found("artist:zzz", &tracks), Vec::<String>::new());
    assert_eq!(found("artist:b limit:1", &tracks), ["0"]);
    assert_eq!(found("limit:9", &tracks), ["0", "1", "2", "3"]);
    assert_eq!(search(&query(""), &[]).len(), 0);
}

#[test]
fn a_sort_orders_by_the_folded_key_with_digits_as_numbers() {
    let tracks = library(&[
        &[("TITLE", "Track 10")],
        &[("TITLE", "track 2")],
        &[("TITLE", "Track 1")],
        &[("TITLE", "Éclair")],
        &[("TITLE", "eclat")],
        &[("TITLE", "Zed")],
    ]);

    assert_eq!(found("sort:title", &tracks), ["3", "4", "2", "1", "0", "5"]);
    assert_eq!(
        found("sort:-title", &tracks),
        ["5", "0", "1", "2", "4", "3"]
    );
}

#[test]
fn a_tie_on_the_folded_key_is_broken_by_the_text_and_then_the_input_order() {
    let tracks = library(&[
        &[("TITLE", "o")],
        &[("TITLE", "Ö")],
        &[("TITLE", "O")],
        &[("TITLE", "o")],
    ]);

    assert_eq!(found("sort:title", &tracks), ["2", "0", "3", "1"]);
    assert_eq!(found("sort:-title", &tracks), ["1", "0", "3", "2"]);
}

#[test]
fn a_missing_key_sorts_last_whichever_way_the_sort_goes() {
    let tracks = library(&[&[("TITLE", "b")], &[], &[("TITLE", "a")], &[]]);

    assert_eq!(found("sort:title", &tracks), ["2", "0", "1", "3"]);
    assert_eq!(found("sort:-title", &tracks), ["0", "2", "1", "3"]);
}

#[test]
fn an_earlier_sort_wins_and_a_later_one_breaks_its_ties() {
    let tracks = library(&[
        &[("ARTIST", "b"), ("TITLE", "1")],
        &[("ARTIST", "a"), ("TITLE", "2")],
        &[("ARTIST", "b"), ("TITLE", "0")],
        &[("ARTIST", "a"), ("TITLE", "1")],
        &[("TITLE", "0")],
    ]);

    assert_eq!(
        found("sort:artist sort:title", &tracks),
        ["3", "1", "2", "0", "4"]
    );
    assert_eq!(
        found("sort:artist sort:-title", &tracks),
        ["1", "3", "0", "2", "4"]
    );
    assert_eq!(
        found("sort:title sort:-artist", &tracks),
        ["2", "4", "0", "3", "1"]
    );
}

#[test]
fn a_limit_keeps_the_first_after_sorting() {
    let tracks = library(&[&[("TITLE", "c")], &[("TITLE", "a")], &[("TITLE", "b")]]);

    assert_eq!(found("sort:title limit:2", &tracks), ["1", "2"]);
    assert_eq!(found("limit:2 sort:-title", &tracks), ["0", "2"]);
    assert_eq!(found("sort:title limit:10", &tracks), ["1", "2", "0"]);
    assert_eq!(found("title:b sort:title limit:1", &tracks), ["2"]);
}

#[test]
fn a_sort_key_may_be_an_expression_or_a_property() {
    let tracks = library(&[
        &[("DATE", "1995-03-01")],
        &[("DATE", "1970")],
        &[("DATE", "2001-12")],
        &[("DATE", "unknown")],
    ]);

    assert_eq!(found("sort:{year(date)}", &tracks), ["1", "0", "2", "3"]);
    assert_eq!(found("sort:-{year(date)}", &tracks), ["2", "0", "1", "3"]);
    assert_eq!(found("sort:filename", &tracks), ["0", "1", "2", "3"]);
}

#[test]
fn natural_order_compares_digit_runs_as_numbers_of_any_size() {
    use Ordering::{Equal, Greater, Less};

    let cases = [
        ("2", "10", Less),
        ("10", "2", Greater),
        ("a2", "a10", Less),
        ("a10b", "a10c", Less),
        ("a", "ab", Less),
        ("ab", "a", Greater),
        ("", "a", Less),
        ("a", "", Greater),
        ("", "", Equal),
        ("abc", "abc", Equal),
        ("01", "1", Equal),
        ("001", "01", Equal),
        ("0", "00", Equal),
        ("a1", "a b", Greater),
        ("a b", "a1", Less),
        ("é", "e", Greater),
        ("99999999999999999999999", "100000000000000000000000", Less),
        ("1a", "1b", Less),
        ("x1y2", "x1y10", Less),
        ("1", "a", Less),
    ];

    for (a, b, expected) in cases {
        assert_eq!(natural(a, b), expected, "{a:?} {b:?}");
    }
}

#[test]
fn facets_count_the_tracks_with_each_value() {
    let tracks = library(&[
        &[("GENRE", "Jazz")],
        &[("GENRE", "Rock")],
        &[("GENRE", "Jazz"), ("GENRE", "Blues")],
        &[("GENRE", "jazz")],
        &[],
        &[("GENRE", "Rock"), ("GENRE", "Rock")],
    ]);
    let key: Key = Key::parse("genre", &Fallbacks::default()).expect("the key parses");

    let facets = facet(&key, &tracks);

    let shown: Vec<_> = facets
        .iter()
        .map(|(value, count)| (&**value, *count))
        .collect();
    assert_eq!(shown, [("Blues", 1), ("Jazz", 3), ("Rock", 2)]);
}

#[test]
fn a_facet_may_group_by_an_expression_and_orders_numbers_naturally() {
    let tracks = library(&[
        &[("DATE", "1995-03-01")],
        &[("DATE", "1995")],
        &[("DATE", "2001")],
        &[("DATE", "99")],
        &[("DATE", "later")],
    ]);
    let key: Key = Key::parse("{year(date)}", &Fallbacks::default()).expect("the key parses");

    let shown: Vec<_> = facet(&key, &tracks)
        .into_iter()
        .map(|(value, count)| (value.to_string(), count))
        .collect();

    assert_eq!(shown, [("1995".to_owned(), 2), ("2001".to_owned(), 1)]);
    assert_eq!(facet(&key, &[]).len(), 0);
}

#[test]
fn facets_are_listed_by_folded_key_with_digits_as_numbers() {
    let tracks = library(&[
        &[("DISC", "10")],
        &[("DISC", "2")],
        &[("DISC", "Écu")],
        &[("DISC", "eclat")],
    ]);
    let key: Key = Key::parse("disc", &Fallbacks::default()).expect("the key parses");

    let shown: Vec<_> = facet(&key, &tracks)
        .into_iter()
        .map(|(value, _)| value.to_string())
        .collect();

    assert_eq!(shown, ["2", "10", "eclat", "Écu"]);
}

#[test]
fn facet_values_that_order_alike_are_listed_by_spelling() {
    let tracks = library(&[&[("DISC", "1")], &[("DISC", "01")], &[("DISC", "001")]]);
    let key: Key = Key::parse("disc", &Fallbacks::default()).expect("the key parses");

    let shown: Vec<_> = facet(&key, &tracks)
        .into_iter()
        .map(|(value, count)| (value.to_string(), count))
        .collect();

    assert_eq!(
        shown,
        [
            ("001".to_owned(), 1),
            ("01".to_owned(), 1),
            ("1".to_owned(), 1)
        ]
    );
}

#[test]
fn a_key_parses_and_prints_canonically() {
    let cases = [
        ("genre", "{raw(GENRE)}"),
        ("  Genre ", "{raw(GENRE)}"),
        ("{year(date)}", "{year(raw(DATE))}"),
        ("{ `a b` }", "{raw(`A B`)}"),
        ("length", "{length}"),
    ];

    for (source, canonical) in cases {
        let key: Key = Key::parse(source, &Fallbacks::default()).expect("the key parses");
        assert_eq!(key.to_string(), canonical, "{source:?}");
    }
}

#[test]
fn a_key_with_anything_else_is_refused() {
    let cases = [
        ("", 0..0),
        ("genre x", 6..7),
        ("a:b", 1..2),
        ("-a", 0..1),
        ("{a} {b}", 4..5),
        ("{", 0..1),
        ("{}", 0..2),
        ("é", 0..2),
    ];

    for (source, span) in cases {
        let error = Key::parse(source, &Fallbacks::default()).expect_err("the key does not parse");
        assert_eq!(error.span, span, "{source:?}");
    }
}

fn tags() -> impl Strategy<Value = Vec<(&'static str, &'static str)>> {
    prop::collection::vec(
        (
            prop::sample::select(vec!["ARTIST", "TITLE", "GENRE"]),
            prop::sample::select(vec!["a", "A", "b", "é", "e", "10", "9", "x y"]),
        ),
        0..4,
    )
}

fn many() -> impl Strategy<Value = Vec<Arc<Track>>> {
    prop::collection::vec(tags(), 0..14).prop_map(|rows| {
        rows.iter()
            .enumerate()
            .map(|(id, tags)| track(id, tags))
            .collect()
    })
}

proptest! {
    #[test]
    fn without_directives_a_search_is_the_filter(
        tracks in many(),
        text in prop::sample::select(vec!["", "a", "-a", "artist:b OR title:é", "genre:e -title:x", "has:genre"]),
    ) {
        let query = query(text);
        let expected: Vec<_> = tracks.iter().filter(|t| query.matches(t)).cloned().collect();

        prop_assert_eq!(ids(&search(&query, &tracks)), ids(&expected));
    }

    #[test]
    fn a_sorted_search_is_a_stable_ordered_limited_subset(
        tracks in many(),
        descending in any::<bool>(),
        limit in prop::option::of(1usize..8),
    ) {
        let direction = if descending { "-" } else { "" };
        let limit_text = limit.map_or(String::new(), |n| format!(" limit:{n}"));
        let limited = query(&format!("sort:{direction}title{limit_text}"));
        let everything = search(&query(&format!("sort:{direction}title")), &tracks);

        let result = search(&limited, &tracks);

        prop_assert_eq!(result.len(), limit.map_or(tracks.len(), |n| n.min(tracks.len())));
        prop_assert_eq!(ids(&result), ids(&everything[..result.len()]));
        let joined = |t: &Arc<Track>| {
            let values = t.tags.get("TITLE");
            (!values.is_empty()).then(|| values.join(", "))
        };
        let key = |t: &Arc<Track>| joined(t).map(|title| fold(&title).into_owned());
        for pair in everything.windows(2) {
            let (a, b) = (key(&pair[0]), key(&pair[1]));
            match (&a, &b) {
                (Some(a), Some(b)) => {
                    let ordering = natural(a, b);
                    let ordering = if descending { ordering.reverse() } else { ordering };
                    prop_assert!(ordering != Ordering::Greater);
                    if a == b && joined(&pair[0]) == joined(&pair[1]) {
                        prop_assert!(id_of(&pair[0]) < id_of(&pair[1]));
                    }
                }
                (None, Some(_)) => prop_assert!(false, "a missing key came before a present one"),
                _ => {}
            }
        }
        for track in &result {
            prop_assert!(tracks.iter().any(|t| Arc::ptr_eq(t, track)));
        }
    }

    #[test]
    fn facet_counts_add_up_to_the_distinct_values_of_each_track(tracks in many()) {
        let key: Key = Key::parse("genre", &Fallbacks::default()).expect("the key parses");
        let expected: usize = tracks
            .iter()
            .map(|track| {
                let mut seen: Vec<&Arc<str>> = Vec::new();
                for folded in track.tags.folded("genre") {
                    if !seen.contains(&folded) {
                        seen.push(folded);
                    }
                }
                seen.len()
            })
            .sum();

        let facets = facet(&key, &tracks);

        prop_assert_eq!(facets.iter().map(|(_, count)| count).sum::<usize>(), expected);
        let mut folded: Vec<_> = facets.iter().map(|(value, _)| fold(value).into_owned()).collect();
        folded.dedup();
        prop_assert_eq!(folded.len(), facets.len());
    }

    #[test]
    fn natural_order_is_consistent(a in "[a-c0-9 é]{0,6}", b in "[a-c0-9 é]{0,6}", c in "[a-c0-9 é]{0,6}") {
        prop_assert_eq!(natural(&a, &b), natural(&b, &a).reverse());
        prop_assert_eq!(natural(&a, &a), Ordering::Equal);
        if natural(&a, &b) != Ordering::Greater && natural(&b, &c) != Ordering::Greater {
            prop_assert!(natural(&a, &c) != Ordering::Greater);
        }
    }
}

#[test]
fn a_direction_reverses_into_the_other() {
    assert_eq!(Direction::Ascending.reversed(), Direction::Descending);
    assert_eq!(Direction::Descending.reversed(), Direction::Ascending);
}

#[test]
fn sorting_by_keys_gives_the_order_a_sort_directive_gives() {
    let tracks = library(&[
        &[("TITLE", "b"), ("ARTIST", "x")],
        &[("TITLE", "a"), ("ARTIST", "y")],
        &[("ARTIST", "z")],
        &[("TITLE", "a"), ("ARTIST", "x")],
        &[("TITLE", "10")],
        &[("TITLE", "9")],
    ]);
    let fallbacks = Fallbacks::default();
    let key = |text| Key::parse(text, &fallbacks).expect("the key parses");

    let by_title = sort(&[SortKey::new(key("title"), Direction::Ascending)], &tracks);
    let by_title_then_artist_desc = sort(
        &[
            SortKey::new(key("title"), Direction::Ascending),
            SortKey::new(key("artist"), Direction::Descending),
        ],
        &tracks,
    );

    let order = |indices: &[usize]| -> Vec<String> {
        indices
            .iter()
            .map(|&i| ids(&tracks[i..=i])[0].clone())
            .collect()
    };
    assert_eq!(order(&by_title), found("sort:title", &tracks));
    assert_eq!(
        order(&by_title_then_artist_desc),
        found("sort:title sort:-artist", &tracks)
    );
}

#[test]
fn sorting_by_no_keys_leaves_the_order_alone() {
    let tracks = library(&[&[("TITLE", "b")], &[("TITLE", "a")]]);

    assert_eq!(sort(&[], &tracks), [0, 1]);
}

proptest! {
    #[test]
    fn a_sort_is_a_stable_permutation_that_matches_search(
        tracks in many(),
        descending in any::<bool>(),
    ) {
        let direction = if descending { Direction::Descending } else { Direction::Ascending };
        let key = Key::parse("title", &Fallbacks::default()).expect("the key parses");
        let text = format!("sort:{}title", if descending { "-" } else { "" });

        let order = sort(&[SortKey::new(key, direction)], &tracks);

        let mut seen = order.clone();
        seen.sort_unstable();
        prop_assert_eq!(seen, (0..tracks.len()).collect::<Vec<_>>());
        let sorted: Vec<Arc<Track>> = order.iter().map(|&i| Arc::clone(&tracks[i])).collect();
        prop_assert_eq!(ids(&sorted), ids(&search(&query(&text), &tracks)));
    }
}
