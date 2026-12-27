use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{Codec, FieldName, Plays, Source, Track};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use proptest::prelude::*;

use super::*;
use crate::error::ParseErrorKind;
use crate::fallbacks::Fallbacks;

/// A track whose path has none of the letters the tests search for.
fn track(tags: &[(&str, &str)]) -> Track {
    track_at("/0/1/2.ogg", tags)
}

fn track_at(path: &str, tags: &[(&str, &str)]) -> Track {
    let mut track = Track::new(Source::File(PathBuf::from(path)));
    track.tags = tags
        .iter()
        .map(|(name, value)| (FieldName::from(*name), Arc::<str>::from(*value)))
        .collect();
    track
}

fn query(source: &str) -> Query {
    Query::parse(source, &Fallbacks::default())
        .unwrap_or_else(|error| panic!("{source:?} does not parse: {error}"))
}

fn error(source: &str) -> ParseError {
    Query::parse(source, &Fallbacks::default()).expect_err("the query does not parse")
}

fn matches(source: &str, tags: &[(&str, &str)]) -> bool {
    query(source).matches(&track(tags))
}

#[test]
fn the_empty_query_matches_every_track() {
    for source in ["", "   ", "\n\t"] {
        assert!(matches(source, &[]), "{source:?}");
        assert!(matches(source, &[("ARTIST", "x")]), "{source:?}");
    }
    assert_eq!(query("").to_string(), "");
}

#[test]
fn a_bare_word_is_found_in_the_default_fields_and_the_path() {
    for field in DEFAULT_FIELDS {
        assert!(matches("needle", &[(field, "a needle here")]), "{field}");
    }
    let song = track_at("/music/Band/Album/01 Song.FLAC", &[]);
    assert!(query("song").matches(&song));
    assert!(query("\"band/album\"").matches(&song));
    assert!(!query("other").matches(&song));
    assert!(!matches("needle", &[("LABEL", "needle")]));
    assert!(!matches("needle", &[("ARTIST", "other")]));
    assert!(!matches("needle", &[]));
}

#[test]
fn names_from_a_metal_library_are_found_by_their_ascii_spelling() {
    let names = [
        ("Dødheimsgard", "dodheimsgard"),
        ("Mgła", "mgla"),
        ("Ævangelist", "aevangelist"),
        ("Þursaflokkurinn", "thursaflokkurinn"),
        ("Ðrudkh", "drudkh"),
        ("Motörhead", "motorhead"),
        ("Mötley Crüe", "motley crue"),
        ("Sólstafir", "solstafir"),
        ("Weiß", "weiss"),
    ];

    for (name, typed) in names {
        assert!(
            matches(&format!("\"{typed}\""), &[("ARTIST", name)]),
            "{name}"
        );
        assert!(
            matches(&format!("artist:\"{typed}\""), &[("ARTIST", name)]),
            "{name}"
        );
        assert!(
            matches(&format!("artist:=\"{typed}\""), &[("ARTIST", name)]),
            "{name}"
        );
        assert!(matches(&name.to_uppercase(), &[("ARTIST", name)]), "{name}");
    }
}

#[test]
fn a_word_with_a_colon_is_a_pair_only_when_a_name_comes_before_it() {
    assert!(matches("12:30", &[("TITLE", "12:30")]));
    assert!(!matches("12:30", &[("TITLE", "ab"), ("12", "30")]));
    assert!(matches(":x", &[("TITLE", "a:x")]));
    assert!(matches("\"a:b\"", &[("TITLE", "a:b")]));
    assert!(matches("_x:1", &[("_X", "1")]));
    assert!(matches("a_1:x", &[("A_1", "x")]));
}

#[test]
fn a_phrase_must_appear_as_written() {
    let tagged = [("TITLE", "Dark Side of the Moon")];

    assert!(matches("\"side of\"", &tagged));
    assert!(!matches("\"side moon\"", &tagged));
    assert!(matches("side moon", &tagged));
    assert!(matches(
        r#""a \"quoted\" word""#,
        &[("TITLE", "a \"quoted\" word")]
    ));
    assert!(matches(r#""back\\slash""#, &[("TITLE", "back\\slash")]));
}

#[test]
fn a_key_finds_its_text_in_any_value() {
    let artists = [("ARTIST", "First Band"), ("ARTIST", "Second Band")];

    assert!(matches("artist:second", &artists));
    assert!(matches("ARTIST:first", &artists));
    assert!(matches("artist:\"d band\"", &artists));
    assert!(!matches("artist:third", &artists));
    assert!(!matches("title:first", &artists));
    assert!(!matches("artist:first", &[]));
}

#[test]
fn an_equals_key_wants_the_whole_value() {
    let artists = [("ARTIST", "Metallica"), ("ARTIST", "Motörhead")];

    assert!(matches("artist:=metallica", &artists));
    assert!(matches("artist:=motorhead", &artists));
    assert!(!matches("artist:=metal", &artists));
    assert!(!matches("artist:=metallicas", &artists));
    assert!(!matches("artist:=metallica", &[]));
    assert!(matches("artist:=\"a b\"", &[("ARTIST", "A B")]));
}

#[test]
fn comparisons_read_the_leading_integer() {
    let track_ten = [("TRACKNUMBER", "10/12")];

    assert!(matches("tracknumber:>9", &track_ten));
    assert!(!matches("tracknumber:>10", &track_ten));
    assert!(matches("tracknumber:>=10", &track_ten));
    assert!(!matches("tracknumber:>=11", &track_ten));
    assert!(matches("tracknumber:<11", &track_ten));
    assert!(!matches("tracknumber:<10", &track_ten));
    assert!(matches("tracknumber:<=10", &track_ten));
    assert!(!matches("tracknumber:<=9", &track_ten));
    assert!(matches("rating:>-1", &[("RATING", "0")]));
}

#[test]
fn a_key_that_is_an_expression_compares_its_values_as_numbers() {
    let rated = [("RATING", "4"), ("RATING", "9")];

    assert!(matches("{upper(missing) ?? rating}:>8", &rated));
    assert!(matches("{upper(missing) ?? rating}:<5", &rated));
    assert!(!matches("{upper(missing) ?? rating}:>9", &rated));
    assert!(matches("{add(rating, 1)}:5", &[("RATING", "4")]));
    assert!(!matches("{upper(missing)}:>0", &rated));
    assert!(!matches("{upper(missing)}:0..9", &rated));
}

#[test]
fn a_value_that_is_not_a_number_matches_no_comparison() {
    let words = [("RATING", "great")];

    for source in [
        "rating:>0",
        "rating:<0",
        "rating:>=0",
        "rating:<=0",
        "rating:0..9",
    ] {
        assert!(!matches(source, &words), "{source}");
        assert!(!matches(source, &[]), "{source}");
    }
}

#[test]
fn a_range_is_inclusive_at_both_ends() {
    let dated = |date| [("DATE", date)];

    assert!(matches("date:1990..1999", &dated("1995-03-01")));
    assert!(matches("date:1990..1999", &dated("1990")));
    assert!(matches("date:1990..1999", &dated("1999")));
    assert!(!matches("date:1990..1999", &dated("1989")));
    assert!(!matches("date:1990..1999", &dated("2000")));
    assert!(!matches("date:1999..1990", &dated("1995")));
    assert!(matches("rating:-3..-1", &[("RATING", "-2")]));
    assert!(matches("rating:5..5", &[("RATING", "5")]));
}

#[test]
fn a_range_that_is_not_numbers_is_text() {
    assert!(matches("title:wait..what", &[("TITLE", "Wait..What")]));
    assert!(matches("title:1..x", &[("TITLE", "1..x")]));
    assert!(!matches("title:\"1..2\"", &[("TITLE", "1")]));
    assert!(matches("title:\"1..2\"", &[("TITLE", "1..2")]));
}

#[test]
fn has_asks_whether_a_field_is_present() {
    assert!(matches("has:rating", &[("RATING", "1")]));
    assert!(!matches("has:rating", &[]));
    assert!(matches("-has:rating", &[]));
    assert!(!matches("-has:rating", &[("RATING", "1")]));
    let mut flac = track(&[]);
    flac.properties.codec = Some(Codec::Flac);
    assert!(query("has:codec").matches(&flac));
    assert!(matches("HAS:ext", &[]));
    assert!(!matches("has:bitrate", &[]));
    assert!(matches("has:{upper(artist)}", &[("ARTIST", "x")]));
    assert!(!matches("has:{upper(artist)}", &[]));
}

#[test]
fn a_key_may_be_a_property_or_an_expression() {
    let mut song = track_at("/music/Band/Album/01 Song.FLAC", &[("DATE", "1965-05-01")]);
    song.properties.codec = Some(Codec::Flac);
    song.properties.duration = Some(Duration::from_secs(200));

    for source in [
        "codec:flac",
        "codec:=flac",
        "ext:flac",
        "path:band",
        "filename:\"01 song\"",
        "directory:=album",
        "length:>180",
        "length:<=200",
        "length_seconds:200..200",
        "{year(date)}:<1970",
        "{year(date)}:1965",
        "{upper(codec)}:=flac",
        "{lower(\"ABC\")}:b",
        "{`date`}:1965",
    ] {
        assert!(query(source).matches(&song), "{source}");
    }
    for source in [
        "codec:mp3",
        "length:>200",
        "{year(date)}:>1970",
        "{missing}:x",
    ] {
        assert!(!query(source).matches(&song), "{source}");
    }
}

#[test]
fn terms_side_by_side_must_all_match() {
    let tagged = [("ARTIST", "Band"), ("TITLE", "Song")];

    assert!(matches("band song", &tagged));
    assert!(!matches("band other", &tagged));
    assert!(!matches("other song", &tagged));
}

#[test]
fn or_binds_tighter_than_the_space() {
    let band_song = [("ARTIST", "band"), ("TITLE", "song")];
    let only_c = [("ARTIST", "c")];
    let a_and_b = [("ARTIST", "a b")];

    assert!(matches("a OR b", &[("ARTIST", "b")]));
    assert!(matches("a OR b", &[("ARTIST", "a")]));
    assert!(!matches("a OR b", &[("ARTIST", "c")]));
    assert!(matches("band song OR other", &band_song));
    assert!(!matches("a b OR c", &only_c));
    assert!(matches("a b OR c", &[("ARTIST", "a c")]));
    assert!(!matches("a b OR c", &[("ARTIST", "b c")]));
    assert!(matches("a b OR c", &a_and_b));
    assert!(matches("a OR b OR c", &only_c));
    assert!(!matches("or", &[("ARTIST", "x")]));
    assert!(matches("or", &[("ARTIST", "for")]));
}

#[test]
fn parentheses_group() {
    assert!(matches("(a b) OR c", &[("ARTIST", "c")]));
    assert!(!matches("(a b) OR c", &[("ARTIST", "a")]));
    assert!(matches("(a b) OR c", &[("ARTIST", "a b")]));
    assert!(matches("(a OR b) c", &[("ARTIST", "b c")]));
    assert!(!matches("(a OR b) c", &[("ARTIST", "b")]));
    assert!(matches("((a))", &[("ARTIST", "a")]));
    assert!(matches("(a)(b)", &[("ARTIST", "a b")]));
    assert!(matches("x(y)", &[("ARTIST", "x y")]));
}

#[test]
fn a_minus_negates_one_term() {
    assert!(matches("-live", &[("TITLE", "studio")]));
    assert!(!matches("-live", &[("TITLE", "live")]));
    assert!(matches("a -b", &[("ARTIST", "a")]));
    assert!(!matches("a -b", &[("ARTIST", "a b")]));
    assert!(matches("-(a b)", &[("ARTIST", "a")]));
    assert!(!matches("-(a b)", &[("ARTIST", "a b")]));
    assert!(matches("-(-a)", &[("ARTIST", "a")]));
    assert!(matches("-\"two words\"", &[("ARTIST", "two")]));
    assert!(matches("-artist:x", &[("ARTIST", "y")]));
    assert!(matches("-{artist}:x", &[("ARTIST", "y")]));
    assert!(matches("a-b", &[("ARTIST", "a-b")]));
}

#[test]
fn directives_do_not_change_what_matches() {
    let tagged = [("ARTIST", "band")];

    assert!(matches("band sort:artist limit:3", &tagged));
    assert!(matches("sort:-date band", &tagged));
    assert!(matches("sort:artist", &tagged));
    assert!(!matches("limit:1 other", &tagged));
    assert!(matches("SORT:artist LIMIT:5", &tagged));
    assert!(matches("sort:{upper(artist)} sort:-title limit:1", &tagged));
    assert!(matches("sorted", &[("ARTIST", "sorted")]));
    assert!(matches("limits:2", &[("LIMITS", "2")]));
}

#[test]
fn the_query_keeps_its_source_and_equals_its_meaning() {
    let spaced = query("  band   artist:x ");

    assert_eq!(spaced.source(), "  band   artist:x ");
    assert_eq!(spaced, query("BAND ARTIST:X"));
    assert_ne!(spaced, query("band artist:y"));
    assert_ne!(query("a sort:x"), query("a sort:y"));
    assert_ne!(query("a sort:x"), query("a sort:-x"));
    assert_ne!(query("a limit:1"), query("a limit:2"));
    assert_ne!(query("a limit:1"), query("a"));
}

#[test]
fn the_canonical_text_spells_every_construct_one_way() {
    let cases = [
        ("Motörhead", r#""motorhead""#),
        ("  a   b ", r#""a" "b""#),
        ("artist:Beyoncé", r#"{raw(ARTIST)}:"beyonce""#),
        ("ARTIST:=x", r#"{raw(ARTIST)}:="x""#),
        (
            "rating:>=3 rating:<5 rating:>1 rating:<=2",
            "{raw(RATING)}:>=3 {raw(RATING)}:<5 {raw(RATING)}:>1 {raw(RATING)}:<=2",
        ),
        ("date:1990..1999", "{raw(DATE)}:1990..1999"),
        (
            "has:artist -has:{upper(a)}",
            "has:{raw(ARTIST)} -has:{upper(raw(A))}",
        ),
        ("a OR b c", r#""a" OR "b" "c""#),
        ("(a b) OR c", r#"("a" "b") OR "c""#),
        ("a OR (b OR c)", r#""a" OR "b" OR "c""#),
        ("a (b c)", r#""a" "b" "c""#),
        ("-(a b)", r#"-("a" "b")"#),
        ("-(a OR b)", r#"-("a" OR "b")"#),
        ("-(-a)", r#"-(-"a")"#),
        ("-a", r#"-"a""#),
        (
            "a sort:-date sort:title limit:25",
            r#""a" sort:-{raw(DATE)} sort:{raw(TITLE)} limit:25"#,
        ),
        ("limit:3", "limit:3"),
        ("sort:date", "sort:{raw(DATE)}"),
        (r#""a \"b\" \\""#, r#""a \"b\" \\""#),
        (
            "{`musicbrainz album id`}:x",
            r#"{raw(`MUSICBRAINZ ALBUM ID`)}:"x""#,
        ),
    ];

    for (source, canonical) in cases {
        assert_eq!(query(source).to_string(), canonical, "{source}");
        assert_eq!(query(canonical).to_string(), canonical, "{source}");
        assert_eq!(query(canonical), query(source), "{source}");
    }
}

#[test]
fn a_mistake_is_reported_with_its_place() {
    use ParseErrorKind::*;
    let expected = |what| Expected(what);
    let term = "a word, a phrase, `key:value` or a group";
    let cases = [
        ("(a", 0..1, UnclosedParenthesis),
        ("a (b", 2..3, UnclosedParenthesis),
        ("a)", 1..2, UnmatchedCloseParenthesis),
        (")", 0..1, UnmatchedCloseParenthesis),
        ("()", 0..2, expected(term)),
        ("( )", 0..3, expected(term)),
        ("a OR", 4..4, expected(term)),
        ("a OR )", 5..6, expected(term)),
        ("OR a", 0..2, expected(term)),
        ("a OR OR b", 5..7, expected(term)),
        ("-", 1..1, expected(term)),
        ("a - b", 3..4, expected(term)),
        ("--a", 1..2, expected(term)),
        ("-)", 1..2, expected(term)),
        ("artist:", 7..7, expected("a value after the colon")),
        ("artist: x", 7..8, expected("a value after the colon")),
        ("artist:=", 8..8, expected("a value after the colon")),
        ("rating:>x", 8..9, expected("a whole number")),
        ("rating:>", 8..8, expected("a value after the colon")),
        ("rating:>1.5", 8..11, expected("a whole number")),
        (
            "\"\"",
            0..2,
            expected("text with something in it once case and accents are ignored"),
        ),
        (
            "artist:\"\"",
            7..9,
            expected("text with something in it once case and accents are ignored"),
        ),
        (
            "\u{301}",
            0..2,
            expected("text with something in it once case and accents are ignored"),
        ),
        ("\"abc", 0..1, UnclosedString),
        ("artist:\"abc", 7..8, UnclosedString),
        ("\"a\\n\"", 2..4, InvalidEscape('n')),
        ("{artist x", 8..9, expected("`}` or `??`")),
        ("{artist}", 8..8, expected("`:` after a key")),
        ("{artist} x", 8..9, expected("`:` after a key")),
        ("{}:x", 0..2, EmptyExpression),
        ("{upper(a)}:", 11..11, expected("a value after the colon")),
        ("has:", 4..4, expected("a field name or a `{…}` expression")),
        (
            "has: a",
            4..5,
            expected("a field name or a `{…}` expression"),
        ),
        (
            "has:\"a\"",
            4..5,
            expected("a field name or a `{…}` expression"),
        ),
        (
            "sort:",
            5..5,
            expected("a field name or a `{…}` expression"),
        ),
        (
            "sort:-",
            6..6,
            expected("a field name or a `{…}` expression"),
        ),
        ("limit:", 6..6, expected("a whole number above zero")),
        ("limit:0", 6..7, expected("a whole number above zero")),
        ("limit:-1", 6..8, expected("a whole number above zero")),
        ("limit:x", 6..7, expected("a whole number above zero")),
        ("limit:1 limit:2", 8..15, DuplicateLimit),
        ("(sort:x)", 1..6, DirectiveNotAllowed),
        ("-sort:x", 1..6, DirectiveNotAllowed),
        ("a OR limit:3", 5..11, DirectiveNotAllowed),
        ("a (b limit:3)", 5..11, DirectiveNotAllowed),
    ];

    for (source, span, kind) in cases {
        let found = error(source);
        assert_eq!((found.span, found.kind), (span, kind), "{source:?}");
    }
}

#[test]
fn an_error_reads_as_a_sentence() {
    assert_eq!(error("(a").to_string(), "`(` is never closed at bytes 0..1");
    assert!(
        error("a (b limit:3)")
            .to_string()
            .contains("`sort:` and `limit:` apply to the whole query")
    );
    assert_eq!(
        error("limit:1 limit:2").to_string(),
        "the query already has a `limit:` at bytes 8..15"
    );
}

#[test]
fn parentheses_may_nest_to_the_limit_and_no_further() {
    let nested = |depth: usize| format!("{}a{}", "(".repeat(depth), ")".repeat(depth));

    assert!(Query::parse(&nested(crate::MAX_DEPTH), &Fallbacks::default()).is_ok());

    let found = error(&nested(crate::MAX_DEPTH + 1));
    assert_eq!(found.kind, ParseErrorKind::TooDeep);
    assert_eq!(found.span, crate::MAX_DEPTH..crate::MAX_DEPTH + 1);
}

#[test]
fn a_hundred_thousand_open_parentheses_are_refused_without_overflowing_the_stack() {
    assert_eq!(error(&"(".repeat(100_000)).kind, ParseErrorKind::TooDeep);
    assert_eq!(error(&"-(".repeat(100_000)).kind, ParseErrorKind::TooDeep);
}

#[test]
fn a_long_query_parses() {
    let long = "word artist:x OR (a b) ".repeat(20_000);

    assert!(Query::parse(&long, &Fallbacks::default()).is_ok());
}

fn pool() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "a",
        "b",
        "c",
        "x:y",
        "artist:a",
        "artist:=b",
        "title:\"a b\"",
        "rating:>2",
        "rating:1..3",
        "has:artist",
        "has:rating",
        "-a",
        "-has:b",
        "(a OR b)",
        "-(a b)",
        "a OR b",
        "\"a b\"",
        "{upper(artist)}:A",
    ])
}

fn tags() -> impl Strategy<Value = Vec<(&'static str, String)>> {
    prop::collection::vec(
        (
            prop::sample::select(vec!["ARTIST", "TITLE", "RATING", "X"]),
            prop::sample::select(vec!["a", "b", "a b", "c", "1", "2", "5", "Ä", "y"])
                .prop_map(str::to_owned),
        ),
        0..5,
    )
}

fn track_of(tags: &[(&'static str, String)]) -> Track {
    let pairs: Vec<(&str, &str)> = tags.iter().map(|(n, v)| (*n, v.as_str())).collect();
    track(&pairs)
}

proptest! {
    #[test]
    fn parsing_arbitrary_text_never_panics_and_errors_point_inside_it(text in "\\PC{0,40}") {
        if let Err(error) = Query::parse(&text, &Fallbacks::default()) {
            prop_assert!(text.get(error.span.clone()).is_some(), "{error}");
        }
    }

    #[test]
    fn terms_side_by_side_match_exactly_when_both_do(
        a in pool(),
        b in pool(),
        tags in tags(),
    ) {
        let song = track_of(&tags);

        prop_assert_eq!(
            query(&format!("({a}) ({b})")).matches(&song),
            query(a).matches(&song) && query(b).matches(&song)
        );
        prop_assert_eq!(
            query(&format!("({a}) OR ({b})")).matches(&song),
            query(a).matches(&song) || query(b).matches(&song)
        );
        prop_assert_eq!(query(&format!("-({a})")).matches(&song), !query(a).matches(&song));
    }

    #[test]
    fn negated_has_matches_exactly_when_has_does_not(tags in tags()) {
        let song = track_of(&tags);

        for field in ["artist", "rating", "x", "codec"] {
            prop_assert_eq!(
                query(&format!("-has:{field}")).matches(&song),
                !query(&format!("has:{field}")).matches(&song)
            );
        }
    }

    #[test]
    fn changing_the_case_of_values_never_changes_a_match(
        words in prop::collection::vec(pool(), 1..4),
        tags in tags(),
    ) {
        let source = words.join(" ");
        let lower = track_of(&tags);
        let upper_tags: Vec<_> = tags.iter().map(|(n, v)| (*n, v.to_uppercase())).collect();
        let upper = track_of(&upper_tags);

        let parsed = query(&source);

        prop_assert_eq!(parsed.matches(&lower), parsed.matches(&upper));
    }

    #[test]
    fn printing_a_query_and_parsing_it_again_changes_nothing(
        words in prop::collection::vec(pool(), 0..5),
        directives in prop::sample::select(vec!["", " sort:artist", " limit:2", " sort:-title limit:3 sort:artist"]),
        tags in tags(),
    ) {
        let parsed = query(&(words.join(" ") + directives));
        let again = query(&parsed.to_string());
        let song = track_of(&tags);

        prop_assert_eq!(&again, &parsed);
        prop_assert_eq!(again.to_string(), parsed.to_string());
        prop_assert_eq!(again.matches(&song), parsed.matches(&song));
    }
}

#[test]
fn a_query_is_sorted_when_it_has_a_sort_directive_anywhere_at_the_top_level() {
    let parse = |source: &str| Query::parse(source, &Fallbacks::default()).expect("it parses");

    assert!(!parse("").is_sorted());
    assert!(!parse("a limit:3").is_sorted());
    assert!(parse("a sort:title").is_sorted());
    assert!(parse("sort:-title a").is_sorted());
}

// ---- combining queries ----

#[test]
fn combining_two_queries_matches_what_both_match() {
    let pairs = [
        ("artist:a", "genre:b"),
        ("artist:a OR artist:b", "genre:c"),
        ("-artist:a", "has:genre"),
        ("", "genre:b"),
    ];
    let rows: [&[(&str, &str)]; 5] = [
        &[("ARTIST", "a"), ("GENRE", "b")],
        &[("ARTIST", "b"), ("GENRE", "c")],
        &[("ARTIST", "a"), ("GENRE", "c")],
        &[("GENRE", "b")],
        &[],
    ];

    for (first, second) in pairs {
        let both = query(first).and(query(second));
        for row in rows {
            let track = track(row);
            assert_eq!(
                both.matches(&track),
                query(first).matches(&track) && query(second).matches(&track),
                "{first:?} and {second:?} over {row:?}"
            );
        }
    }
}

#[test]
fn combining_keeps_the_sorts_in_order_and_the_smaller_limit() {
    let combined = query("sort:title limit:50").and(query("sort:-date limit:20"));

    assert_eq!(combined, query("sort:title sort:-date limit:20"));
    assert_eq!(
        query("limit:7").and(query("")),
        query("limit:7"),
        "a limit on one side stays"
    );
}

#[test]
fn a_combined_query_prints_and_parses_back_to_itself() {
    let pairs = [
        ("artist:a OR artist:b", "genre:c"),
        ("artist:a", "genre:b OR genre:c sort:title"),
        ("-(artist:a OR title:x)", "limit:5"),
        ("", ""),
    ];

    for (first, second) in pairs {
        let combined = query(first).and(query(second));

        assert_eq!(
            query(&combined.to_string()),
            combined,
            "{first:?} {second:?}"
        );
        assert_eq!(query(combined.source()), combined, "{first:?} {second:?}");
    }
}

#[test]
fn a_chosen_value_matches_that_value_exactly_whatever_its_characters() {
    let fallbacks = Fallbacks::default();
    let key = Key::parse("album", &fallbacks).expect("a key");
    for value in [
        "Plain",
        "Don't Stop",
        "say \"hi\"",
        "back\\slash",
        "  padded  ",
        "Mötley Crüe — 日本語",
        "-dash",
        "a:b c",
    ] {
        let chosen = Query::equals(&key, value);

        assert!(
            chosen.matches(&track(&[("ALBUM", value)])),
            "{value:?} matches itself"
        );
        assert!(
            !chosen.matches(&track(&[("ALBUM", &format!("{value} more"))])),
            "{value:?} does not match a longer value"
        );
        assert_eq!(
            Query::parse(chosen.source(), &fallbacks).expect("its text parses"),
            chosen,
            "{value:?} survives its own text"
        );
    }
}

#[test]
fn a_chosen_value_is_compared_without_case_or_accents() {
    let key = Key::parse("artist", &Fallbacks::default()).expect("a key");

    assert!(Query::equals(&key, "BEYONCE").matches(&track(&[("ARTIST", "Beyoncé")])));
    assert!(!Query::equals(&key, "Beyonce").matches(&track(&[("ALBUM", "Beyoncé")])));
}

/// `count` plays, the latest at `seconds` after 1970 UTC, to be read in `zone`.
fn plays(count: u64, seconds: i64, zone: &TimeZone) -> Plays {
    Plays {
        count: NonZeroU64::new(count).expect("at least one"),
        last: Timestamp::from_second(seconds)
            .expect("a time")
            .to_zoned_datetime(zone.clone()),
    }
}

/// December 22, 2026 at 14:03:05 UTC.
const PLAYED: i64 = 1_797_948_185;

#[test]
fn a_query_finds_tracks_by_their_play_count() {
    let never = track(&[]);
    let mut often = track(&[]);
    often.plays = Some(plays(10, PLAYED, &TimeZone::UTC));

    for (source, of_never, of_often) in [
        ("play_count:=0", true, false),
        // `:` is "contains" for a number too.
        ("play_count:0", true, true),
        ("play_count:>0", false, true),
    ] {
        let query = query(source);
        assert_eq!(
            (query.matches(&never), query.matches(&often)),
            (of_never, of_often),
            "{source}"
        );
    }
}

#[test]
fn tracks_sort_by_their_play_count() {
    let played = |count: u64| {
        let mut track = track(&[]);
        track.plays = NonZeroU64::new(count).map(|count| Plays {
            count,
            ..plays(1, PLAYED, &TimeZone::UTC)
        });
        Arc::new(track)
    };
    let tracks = [played(2), played(0), played(10)];

    for (source, order) in [
        ("sort:play_count", [1, 0, 2]),
        ("sort:-play_count", [2, 0, 1]),
    ] {
        let sorted = crate::search(&query(source), &tracks);
        let at: Vec<usize> = sorted
            .iter()
            .filter_map(|found| tracks.iter().position(|track| Arc::ptr_eq(track, found)))
            .collect();
        assert_eq!(at, order, "{source}");
    }
}

#[test]
fn a_query_finds_tracks_by_when_they_were_last_played() {
    let never = track(&[]);
    let mut played = track(&[]);
    played.plays = Some(plays(1, PLAYED, &TimeZone::UTC));

    for (source, of_never, of_played) in [
        ("has:last_played", false, true),
        ("-has:last_played", true, false),
        ("last_played:2026-12", false, true),
        ("last_played:2026-11", false, false),
        ("{month(last_played)}:=12", false, true),
    ] {
        let query = query(source);
        assert_eq!(
            (query.matches(&never), query.matches(&played)),
            (of_never, of_played),
            "{source}"
        );
    }
}

#[test]
fn tracks_sort_by_the_moment_of_the_last_play_when_clocks_go_back() {
    let pacific = TimeZone::posix("PST8PDT,M3.2.0,M11.1.0").expect("a zone");
    let played = |seconds: i64| {
        let mut track = track(&[]);
        track.plays = Some(plays(1, seconds, &pacific));
        Arc::new(track)
    };
    // November 1, 2026: 01:50 daylight time, then a quarter of an hour later, 01:05 standard.
    let earlier = played(1_793_523_000);
    let later = played(1_793_523_900);
    let tracks = [earlier, Arc::new(track(&[])), later];

    let shown = |track: &Track| {
        crate::Format::parse("{last_played}", &Fallbacks::default())
            .expect("the format parses")
            .render(track)
    };
    assert_eq!(shown(&tracks[0]), "2026-11-01 01:50:00");
    assert_eq!(shown(&tracks[2]), "2026-11-01 01:05:00");

    for (source, order) in [
        ("sort:last_played", [0, 2, 1]),
        ("sort:-last_played", [2, 0, 1]),
    ] {
        let sorted = crate::search(&query(source), &tracks);
        let at: Vec<usize> = sorted
            .iter()
            .filter_map(|found| tracks.iter().position(|track| Arc::ptr_eq(track, found)))
            .collect();
        assert_eq!(at, order, "{source}");
    }
}
