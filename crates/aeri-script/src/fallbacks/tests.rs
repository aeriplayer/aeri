use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::{FieldName, Source, Track};
use proptest::prelude::*;

use super::*;
use crate::format::Format;
use crate::query::Query;
use crate::search::{Key, facet, search};

fn track(tags: &[(&str, &str)]) -> Track {
    let mut track = Track::new(Source::File(PathBuf::from("/0/Some Song.flac")));
    track.tags = tags
        .iter()
        .map(|(name, value)| (FieldName::from(*name), Arc::<str>::from(*value)))
        .collect();
    track
}

fn render(source: &str, table: &Fallbacks, tags: &[(&str, &str)]) -> String {
    Format::parse(source, table)
        .unwrap_or_else(|error| panic!("{source:?} does not parse: {error}"))
        .render(&track(tags))
}

fn shows(source: &str, tags: &[(&str, &str)]) -> String {
    render(source, &Fallbacks::defaults(), tags)
}

#[test]
fn artist_falls_back_to_album_artist_then_composer_then_performer() {
    assert_eq!(
        shows("{artist}", &[("ARTIST", "a"), ("COMPOSER", "c")]),
        "a"
    );
    assert_eq!(
        shows("{artist}", &[("ALBUMARTIST", "aa"), ("COMPOSER", "c")]),
        "aa"
    );
    assert_eq!(
        shows("{artist}", &[("COMPOSER", "c"), ("PERFORMER", "p")]),
        "c"
    );
    assert_eq!(shows("{artist}", &[("PERFORMER", "p")]), "p");
    assert_eq!(shows("<{artist}>", &[("TITLE", "t")]), "<>");
}

#[test]
fn album_artist_falls_back_to_artist_and_the_rest() {
    assert_eq!(shows("{albumartist}", &[("ARTIST", "a")]), "a");
    assert_eq!(shows("{albumartist}", &[("COMPOSER", "c")]), "c");
    assert_eq!(shows("{albumartist}", &[("PERFORMER", "p")]), "p");
    assert_eq!(
        shows("{albumartist}", &[("ALBUMARTIST", "aa"), ("ARTIST", "a")]),
        "aa"
    );
}

#[test]
fn album_falls_back_to_venue_and_title_to_the_file_name() {
    assert_eq!(shows("{album}", &[("VENUE", "Hall")]), "Hall");
    assert_eq!(
        shows("{album}", &[("ALBUM", "LP"), ("VENUE", "Hall")]),
        "LP"
    );
    assert_eq!(shows("{title}", &[]), "Some Song");
    assert_eq!(shows("{title}", &[("TITLE", "Real")]), "Real");
    assert_eq!(shows("<{genre}>", &[("STYLE", "x")]), "<>");
}

#[test]
fn raw_is_the_tag_alone() {
    let only_composer = [("COMPOSER", "c")];

    assert_eq!(shows("<{raw(artist)}>", &only_composer), "<>");
    assert_eq!(shows("{raw(artist) ?? composer}", &only_composer), "c");
    assert_eq!(
        shows("{raw(artist) ?? conductor}", &[("CONDUCTOR", "k")]),
        "k"
    );
    assert_eq!(shows("<{raw(title)}>", &[]), "<>");
    assert_eq!(shows("{RAW(ARTIST)}", &[("ARTIST", "a")]), "a");
    assert_eq!(shows("{raw( `artist` )}", &[("ARTIST", "a")]), "a");
}

#[test]
fn raw_reaches_a_tag_named_like_a_property() {
    let mut song = track(&[("BITRATE", "tag"), ("FILENAME", "tagged")]);
    song.properties.bitrate_kbps = std::num::NonZeroU32::new(128);
    let table = Fallbacks::defaults();

    let format = |source: &str| {
        Format::parse(source, &table)
            .expect("it parses")
            .render(&song)
    };

    assert_eq!(format("{bitrate} {raw(bitrate)}"), "128 tag");
    assert_eq!(format("{filename} {raw(filename)}"), "Some Song tagged");
}

#[test]
fn a_name_with_no_entry_stands_for_its_own_tag() {
    assert_eq!(shows("{genre}", &[("GENRE", "g")]), "g");
    assert_eq!(
        shows("{`musicbrainz album id`}", &[("MUSICBRAINZ ALBUM ID", "m")]),
        "m"
    );
    assert_eq!(shows("{raw}", &[("RAW", "r")]), "r");
}

#[test]
fn the_empty_table_gives_every_name_its_own_tag() {
    let empty = Fallbacks::default();
    let composer_only = [("COMPOSER", "c")];

    assert_eq!(render("<{artist}>", &empty, &composer_only), "<>");
    assert_eq!(render("{title}", &empty, &[]), "");
}

#[test]
fn an_entry_can_be_changed_added_and_deleted() {
    let mut table = Fallbacks::defaults();
    table.insert("genre", &["style", "filename"]);
    table.insert("artist", &["composer"]);
    table.insert("album", &[] as &[&str]);

    assert_eq!(render("{genre}", &table, &[("STYLE", "s")]), "s");
    assert_eq!(render("{genre}", &table, &[]), "Some Song");
    assert_eq!(
        render("{artist}", &table, &[("COMPOSER", "c"), ("PERFORMER", "p")]),
        "c"
    );
    assert_eq!(render("<{artist}>", &table, &[("PERFORMER", "p")]), "<>");
    assert_eq!(render("<{album}>", &table, &[("VENUE", "v")]), "<>");
    assert_eq!(render("{title}", &table, &[]), "Some Song");
}

#[test]
fn names_ignore_case_and_an_entry_never_lists_itself() {
    let mut table = Fallbacks::default();
    table.insert("Artist", &["ARTIST", "Composer"]);

    assert_eq!(render("{ARTIST}", &table, &[("COMPOSER", "c")]), "c");
    assert_eq!(render("{artist}", &table, &[("ARTIST", "a")]), "a");
    assert_eq!(table.0.len(), 1);
    assert_eq!(table.0.values().next().map(|chain| chain.len()), Some(1));
}

#[test]
fn a_chain_is_not_expanded_further_so_a_loop_cannot_form() {
    let mut table = Fallbacks::default();
    table.insert("a", &["b"]);
    table.insert("b", &["a", "c"]);

    assert_eq!(render("<{a}>", &table, &[("C", "c")]), "<>");
    assert_eq!(render("{a}", &table, &[("B", "b")]), "b");
    assert_eq!(render("{b}", &table, &[("A", "a")]), "a");
    assert_eq!(render("{b}", &table, &[("C", "c")]), "c");
}

#[test]
fn a_quoted_name_uses_the_table_like_a_bare_one() {
    assert_eq!(shows("{`artist`}", &[("COMPOSER", "c")]), "c");
    assert_eq!(shows("{`Artist`}", &[("COMPOSER", "c")]), "c");
}

#[test]
fn a_property_does_not_take_a_chain() {
    let mut table = Fallbacks::default();
    table.insert("bitrate", &["artist"]);

    assert_eq!(render("<{bitrate}>", &table, &[("ARTIST", "a")]), "<>");
}

#[test]
fn a_tag_prints_as_raw_so_text_parses_back_whatever_the_table() {
    let defaults = Fallbacks::defaults();
    let format =
        Format::parse("{artist} {raw(title)} {bitrate} {`a b`}", &defaults).expect("parses");

    let shown = format.to_string();

    assert_eq!(
        shown,
        "{raw(ARTIST) ?? raw(ALBUMARTIST) ?? raw(COMPOSER) ?? raw(PERFORMER)} {raw(TITLE)} {bitrate} {raw(`A B`)}"
    );
    assert_eq!(Format::parse(&shown, &defaults), Ok(format.clone()));
    assert_eq!(Format::parse(&shown, &Fallbacks::default()), Ok(format));
}

#[test]
fn a_query_key_is_a_chain_too() {
    let table = Fallbacks::defaults();
    let query = |source: &str| Query::parse(source, &table).expect("it parses");
    let composed = track(&[("COMPOSER", "Bach")]);
    let artist = track(&[("ARTIST", "Bach")]);

    assert!(query("artist:bach").matches(&composed));
    assert!(query("artist:=bach").matches(&composed));
    assert!(query("has:artist").matches(&composed));
    assert!(!query("has:{raw(artist)}").matches(&composed));
    assert!(!query("{raw(artist)}:bach").matches(&composed));
    assert!(query("{raw(artist)}:bach").matches(&artist));
    assert!(query("title:song").matches(&composed));
    assert!(!query("title:song").matches(&track(&[("TITLE", "other")])));
    assert!(
        !Query::parse("artist:bach", &Fallbacks::default())
            .expect("it parses")
            .matches(&composed)
    );
}

#[test]
fn a_chain_key_compares_numbers_from_the_first_tag_that_has_one() {
    let mut table = Fallbacks::default();
    table.insert("rating", &["stars"]);
    let query = Query::parse("rating:>3", &table).expect("it parses");

    assert!(query.matches(&track(&[("STARS", "5")])));
    assert!(query.matches(&track(&[("RATING", "4"), ("STARS", "1")])));
    assert!(!query.matches(&track(&[("RATING", "1"), ("STARS", "5")])));
}

#[test]
fn a_bare_word_looks_in_the_tags_the_chains_add() {
    let mut table = Fallbacks::default();
    table.insert("genre", &["style"]);
    table.insert("title", &["filename", "subtitle"]);
    let song = track(&[("STYLE", "shoegaze"), ("SUBTITLE", "remastered")]);

    assert!(
        Query::parse("shoegaze", &table)
            .expect("it parses")
            .matches(&song)
    );
    assert!(
        Query::parse("remastered", &table)
            .expect("it parses")
            .matches(&song)
    );
    assert!(
        !Query::parse("shoegaze", &Fallbacks::default())
            .expect("it parses")
            .matches(&song)
    );
    assert_eq!(table.search_fields().len(), 8 + 2);
    assert!(
        Query::parse("bach", &Fallbacks::defaults())
            .expect("it parses")
            .matches(&track(&[("PERFORMER", "Bach")]))
    );
    assert_eq!(Fallbacks::defaults().search_fields().len(), 8 + 1);
    assert_eq!(Fallbacks::default().search_fields().len(), 8);
}

#[test]
fn search_and_facets_follow_the_chain() {
    let table = Fallbacks::defaults();
    let tracks: Vec<Arc<Track>> = [
        track(&[("ARTIST", "B")]),
        track(&[("COMPOSER", "A")]),
        track(&[("ALBUMARTIST", "C"), ("COMPOSER", "A")]),
    ]
    .into_iter()
    .map(Arc::new)
    .collect();

    let sorted = search(
        &Query::parse("sort:artist", &table).expect("it parses"),
        &tracks,
    );
    let artists: Vec<_> = sorted
        .iter()
        .map(|track| {
            track
                .tags
                .get("ARTIST")
                .first()
                .or_else(|| track.tags.get("COMPOSER").first())
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(
        artists,
        [
            Some("A".to_owned()),
            Some("B".to_owned()),
            Some("A".to_owned())
        ]
    );

    let key = Key::parse("artist", &table).expect("it parses");
    let counts: Vec<_> = facet(&key, &tracks)
        .into_iter()
        .map(|(value, count)| (value.to_string(), count))
        .collect();
    assert_eq!(
        counts,
        [
            ("A".to_owned(), 1),
            ("B".to_owned(), 1),
            ("C".to_owned(), 1)
        ]
    );
}

#[test]
fn entries_list_the_table_in_lower_case_by_name() {
    let entries: Vec<_> = Fallbacks::defaults().entries().collect();

    assert_eq!(
        entries,
        [
            ("album".to_owned(), vec!["venue".to_owned()]),
            (
                "albumartist".to_owned(),
                ["artist", "composer", "performer"]
                    .map(str::to_owned)
                    .to_vec()
            ),
            (
                "artist".to_owned(),
                ["albumartist", "composer", "performer"]
                    .map(str::to_owned)
                    .to_vec()
            ),
            ("title".to_owned(), vec!["filename".to_owned()]),
        ]
    );
    assert_eq!(Fallbacks::default().entries().count(), 0);
}

proptest! {
    #[test]
    fn a_table_is_rebuilt_from_its_entries(
        entry in prop::collection::vec((names(), prop::collection::vec(names(), 0..4)), 0..5),
    ) {
        let mut table = Fallbacks::default();
        for (name, chain) in &entry {
            table.insert(name, chain);
        }

        let mut rebuilt = Fallbacks::default();
        for (name, chain) in table.entries() {
            rebuilt.insert(&name, &chain);
        }

        prop_assert_eq!(rebuilt, table);
    }
}

#[test]
fn a_chain_inside_an_alternative_joins_it() {
    let defaults = Fallbacks::defaults();
    let nested = Format::parse("{title ?? raw(x)}", &defaults).expect("it parses");
    let flat = Format::parse("{raw(title) ?? filename ?? raw(x)}", &defaults).expect("it parses");

    assert_eq!(nested, flat);
    assert_eq!(Format::parse(&nested.to_string(), &defaults), Ok(nested));
}

#[test]
fn raw_wants_one_field_name_and_nothing_else() {
    use crate::error::ParseErrorKind::Expected;

    let cases = [
        ("{raw()}", 5..6, "a field name"),
        ("{raw(}", 5..6, "a field name"),
        ("{raw(\"a\")}", 5..6, "a field name"),
        ("{raw(1)}", 5..6, "a field name"),
        ("{raw(upper(a))}", 10..11, "`)` after the field name"),
        ("{raw(a, b)}", 6..7, "`)` after the field name"),
        ("{raw(a b)}", 7..8, "`)` after the field name"),
        ("{raw(a", 6..6, "`)` after the field name"),
        ("{raw(`a`", 8..8, "`)` after the field name"),
    ];

    for (source, span, what) in cases {
        let error = Format::parse(source, &Fallbacks::default()).expect_err("it does not parse");
        assert_eq!(
            (error.span, error.kind),
            (span, Expected(what)),
            "{source:?}"
        );
    }
    assert!(Format::parse("{raw(`a`", &Fallbacks::default()).is_err());
    assert_eq!(
        Format::parse("{raw(`)", &Fallbacks::default())
            .expect_err("it does not parse")
            .kind,
        crate::error::ParseErrorKind::UnclosedBacktick
    );
    assert_eq!(
        Format::parse("{raw(``)}", &Fallbacks::default())
            .expect_err("it does not parse")
            .kind,
        crate::error::ParseErrorKind::EmptyFieldName
    );
}

fn names() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a", "b", "c", "d", "filename", "length", "title"])
}

proptest! {
    #[test]
    fn a_name_renders_as_raw_and_its_chain_would(
        name in names(),
        chain in prop::collection::vec(names(), 0..4),
        entry in prop::collection::vec((names(), prop::collection::vec(names(), 0..3)), 0..4),
        tags in prop::collection::vec((names(), "[a-z]{1,3}"), 0..4),
    ) {
        let mut table = Fallbacks::default();
        for (key, entries) in &entry {
            table.insert(key, entries);
        }
        table.insert(name, &chain);
        let pairs: Vec<(&str, &str)> = tags.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let song = track(&pairs);

        let named = Format::parse(&format!("<{{{name}}}>"), &table).expect("it parses");
        let spelled_out = std::iter::once(format!("raw({name})"))
            .chain(chain.iter().map(|entry| (*entry).to_owned()))
            .collect::<Vec<_>>()
            .join(" ?? ");
        let by_hand = Format::parse(&format!("<{{{spelled_out}}}>"), &Fallbacks::default()).expect("it parses");

        if !matches!(name, "filename" | "length") {
            prop_assert_eq!(named.render(&song), by_hand.render(&song));
        }
    }

    #[test]
    fn with_the_empty_table_a_name_and_raw_are_the_same(name in names(), tags in prop::collection::vec((names(), "[a-z]{1,3}"), 0..4)) {
        let pairs: Vec<(&str, &str)> = tags.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let song = track(&pairs);
        let empty = Fallbacks::default();

        let bare = Format::parse(&format!("<{{{name}}}>"), &empty).expect("it parses");

        if !matches!(name, "filename" | "length") {
            let raw = Format::parse(&format!("<{{raw({name})}}>"), &empty).expect("it parses");
            prop_assert_eq!(&bare, &raw);
            prop_assert_eq!(bare.render(&song), raw.render(&song));
        }
    }
}
