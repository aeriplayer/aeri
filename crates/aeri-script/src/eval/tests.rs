use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{Codec, FieldName, Source, Track};
use proptest::prelude::*;

use crate::fallbacks::Fallbacks;
use crate::format::Format;
use crate::function::Function;

fn track(tags: &[(&str, &str)]) -> Track {
    let mut track = Track::new(Source::File(PathBuf::from(
        "/music/Band/Album/01 Song.FLAC",
    )));
    track.tags = tags
        .iter()
        .map(|(name, value)| (FieldName::from(*name), Arc::<str>::from(*value)))
        .collect();
    track
}

fn run(source: &str, track: &Track) -> String {
    Format::parse(source, &Fallbacks::default())
        .unwrap_or_else(|error| panic!("{source:?} does not parse: {error}"))
        .render(track)
}

/// What `source` renders for a track with `tags`.
fn out(source: &str, tags: &[(&str, &str)]) -> String {
    run(source, &track(tags))
}

/// Whether the expression between the braces of `{expression}` is present: it keeps a section.
fn present(expression: &str, tags: &[(&str, &str)]) -> bool {
    out(&format!("[{{{expression}}}!]"), tags).ends_with('!')
}

const MIN: &str = "-9223372036854775808";
const MAX: &str = "9223372036854775807";

#[test]
fn a_true_condition_is_present_and_shows_nothing() {
    assert!(present("eq(\"a\", \"a\")", &[]));
    assert_eq!(out("<{eq(\"a\", \"a\")}>", &[]), "<>");
}

#[test]
fn if_takes_the_then_branch_when_the_condition_is_present() {
    let titled = [("TITLE", "Song")];

    assert_eq!(out("{if(title, \"yes\", \"no\")}", &titled), "yes");
    assert_eq!(out("{if(title, \"yes\", \"no\")}", &[]), "no");
    assert_eq!(out("{if(title, \"yes\")}", &titled), "yes");
    assert_eq!(out("{if(title, \"yes\")}", &[]), "");
    assert_eq!(out("{if(\"\", \"yes\", \"no\")}", &[]), "yes");
    assert_eq!(out("{if(0, \"yes\", \"no\")}", &[]), "yes");
}

#[test]
fn if_is_missing_when_its_chosen_branch_is() {
    let titled = [("TITLE", "Song")];

    assert!(!present("if(title, album, \"x\")", &titled));
    assert!(!present("if(album, \"x\", artist)", &[]));
    assert!(present("if(album, \"x\", title)", &titled));
}

#[test]
fn if_does_not_evaluate_the_branch_it_does_not_take() {
    assert_eq!(
        out("{if(title, \"a\", upper(missing))}", &[("TITLE", "t")]),
        "a"
    );
}

#[test]
fn and_or_and_not_ask_whether_their_arguments_are_present() {
    let both = [("A", "1"), ("B", "2")];
    let one = [("A", "1")];

    assert!(present("and(a, b)", &both));
    assert!(!present("and(a, b)", &one));
    assert!(!present("and(a, b)", &[]));
    assert!(present("and(a)", &one));
    assert!(present("and(a, b, \"x\")", &both));
    assert!(!present("and(a, b, missing)", &both));

    assert!(present("or(a, b)", &one));
    assert!(present("or(missing, a)", &one));
    assert!(!present("or(missing, other)", &one));
    assert!(present("or(a)", &one));
    assert!(!present("or(missing)", &one));

    assert!(present("not(b)", &one));
    assert!(!present("not(a)", &one));
    assert!(!present("not(\"\")", &one));
}

#[test]
fn eq_compares_without_case_or_accents() {
    assert!(present("eq(\"Motörhead\", \"MOTORHEAD\")", &[]));
    assert!(present(
        "eq(artist, \"dødheimsgard\")",
        &[("ARTIST", "Dødheimsgard")]
    ));
    assert!(!present("eq(\"a\", \"b\")", &[]));
    assert!(present(
        "eq(count(artist), 2)",
        &[("ARTIST", "A"), ("ARTIST", "B")]
    ));
    assert!(present("eq(\"\", \"\")", &[]));
    assert!(!present("eq(artist, \"x\")", &[]));
    assert!(!present("eq(\"x\", artist)", &[]));
}

#[test]
fn gt_and_lt_compare_numbers() {
    assert!(present("gt(2, 1)", &[]));
    assert!(!present("gt(1, 2)", &[]));
    assert!(!present("gt(2, 2)", &[]));
    assert!(present("lt(1, 2)", &[]));
    assert!(!present("lt(2, 1)", &[]));
    assert!(!present("lt(2, 2)", &[]));
    assert!(present("gt(tracknumber, 5)", &[("TRACKNUMBER", "10/12")]));
    assert!(present("lt(\"7 apples\", 8)", &[]));
    assert!(present("gt(-1, -2)", &[]));
}

#[test]
fn gt_and_lt_are_missing_for_what_is_not_a_number() {
    assert!(!present("gt(\"x\", 1)", &[]));
    assert!(!present("gt(1, \"x\")", &[]));
    assert!(!present("lt(\"x\", 1)", &[]));
    assert!(!present("lt(1, \"x\")", &[]));
    assert!(!present("gt(missing, 1)", &[]));
    assert!(!present("lt(1, missing)", &[]));
}

#[test]
fn a_length_compares_as_its_seconds() {
    let mut song = track(&[]);
    song.properties.duration = Some(Duration::from_secs(185));

    assert_eq!(run("{gt(length, 180)}{lt(length, 180)}", &song), "");
    assert!(run("[{gt(length, 180)}!]", &song).ends_with('!'));
    assert!(!run("[{lt(length, 180)}!]", &song).ends_with('!'));
    assert_eq!(run("{add(length, 1)} {len(length)}", &song), "186 4");
}

#[test]
fn join_puts_a_separator_between_values_and_a_different_one_before_the_last() {
    let artists = [("ARTIST", "A"), ("ARTIST", "B"), ("ARTIST", "C")];

    assert_eq!(out("{join(artist, \" / \")}", &artists), "A / B / C");
    assert_eq!(out("{join(artist, \", \", \" & \")}", &artists), "A, B & C");
    assert_eq!(
        out(
            "{join(artist, \", \", \" & \")}",
            &[("ARTIST", "A"), ("ARTIST", "B")]
        ),
        "A & B"
    );
    assert_eq!(
        out("{join(artist, \", \", \" & \")}", &[("ARTIST", "A")]),
        "A"
    );
    assert_eq!(out("{join(\"x\", \"-\")}", &[]), "x");
    assert_eq!(out("{join(artist, \"\")}", &artists), "ABC");
}

#[test]
fn join_is_missing_when_any_argument_is() {
    let artists = [("ARTIST", "A"), ("ARTIST", "B")];

    assert!(!present("join(missing, \",\")", &artists));
    assert!(!present("join(artist, missing)", &artists));
    assert!(!present("join(artist, \",\", missing)", &artists));
}

#[test]
fn first_nth_and_count_choose_among_several_values() {
    let artists = [("ARTIST", "A"), ("ARTIST", "B"), ("ARTIST", "C")];

    assert_eq!(out("{first(artist)}", &artists), "A");
    assert_eq!(
        out("{nth(artist, 1)}{nth(artist, 2)}{nth(artist, 3)}", &artists),
        "ABC"
    );
    assert_eq!(out("{count(artist)}", &artists), "3");
    assert_eq!(out("{count(artist)}", &[("ARTIST", "A")]), "1");
    assert_eq!(out("{count(\"text\")}", &[]), "1");
    assert_eq!(out("{first(\"text\")}", &[]), "text");
}

#[test]
fn nth_is_missing_outside_the_values() {
    let artists = [("ARTIST", "A"), ("ARTIST", "B")];

    for n in ["0", "-1", "3", MAX, MIN, "\"x\""] {
        assert!(!present(&format!("nth(artist, {n})"), &artists), "{n}");
    }
    assert!(!present("nth(missing, 1)", &artists));
    assert!(!present("first(missing)", &artists));
    assert!(!present("count(missing)", &artists));
}

#[test]
fn upper_lower_caps_and_trim_change_the_text() {
    assert_eq!(out("{upper(\"straße é\")}", &[]), "STRASSE É");
    assert_eq!(out("{lower(\"ÉCOLE ABC\")}", &[]), "école abc");
    assert_eq!(out("{caps(\"dREAM tHEATER\")}", &[]), "Dream Theater");
    assert_eq!(out("<{trim(\"  a b \t\")}>", &[]), "<a b>");
    assert_eq!(out("<{trim(title)}>", &[("TITLE", " x ")]), "<x>");
    assert_eq!(out("<{trim(\"\")}>", &[]), "<>");
    assert_eq!(out("{upper(5)}", &[]), "5");
    assert!(!present("upper(missing)", &[]));
    assert!(!present("lower(missing)", &[]));
    assert!(!present("caps(missing)", &[]));
    assert!(!present("trim(missing)", &[]));
}

#[test]
fn text_functions_read_several_values_as_their_joined_text() {
    let artists = [("ARTIST", "a"), ("ARTIST", "b")];

    assert_eq!(out("{upper(artist)}", &artists), "A, B");
    assert_eq!(out("{len(artist)}", &artists), "4");
}

#[test]
fn left_and_right_take_characters_and_forgive_any_count() {
    assert_eq!(
        out("{left(\"héllo\", 2)}|{right(\"héllo\", 3)}", &[]),
        "hé|llo"
    );
    assert_eq!(
        out("<{left(\"abc\", 0)}><{right(\"abc\", 0)}>", &[]),
        "<><>"
    );
    assert_eq!(
        out("<{left(\"abc\", -4)}><{right(\"abc\", -4)}>", &[]),
        "<><>"
    );
    assert_eq!(
        out(
            &format!("{{left(\"abc\", {MAX})}}{{right(\"abc\", {MAX})}}"),
            &[]
        ),
        "abcabc"
    );
    assert_eq!(out(&format!("<{{left(\"abc\", {MIN})}}>"), &[]), "<>");
    assert!(!present("left(missing, 1)", &[]));
    assert!(!present("left(\"abc\", missing)", &[]));
    assert!(!present("right(\"abc\", \"x\")", &[]));
    assert!(!present("right(missing, 1)", &[]));
}

#[test]
fn pad_adds_a_fill_character_to_the_side_asked() {
    assert_eq!(out("{pad(\"ab\", 5, \"-\")}", &[]), "ab---");
    assert_eq!(out("{pad_left(\"7\", 3, \"0\")}", &[]), "007");
    assert_eq!(
        out("{pad(\"ab\", 4)}|{pad_left(\"ab\", 4)}", &[]),
        "ab  |  ab"
    );
    assert_eq!(out("{pad(\"ab\", 5, \"xyz\")}", &[]), "abxxx");
    assert_eq!(out("{pad(\"ab\", 4, \"\")}", &[]), "ab  ");
    assert_eq!(
        out(
            "{pad(\"abc\", 2, \"-\")}{pad_left(\"abc\", -2, \"-\")}",
            &[]
        ),
        "abcabc"
    );
    assert_eq!(out("{pad(\"é\", 3, \"é\")}", &[]), "ééé");
}

#[test]
fn pad_refuses_a_width_beyond_the_limit_and_missing_arguments() {
    assert_eq!(out("{pad(\"\", 4096, \"-\")}", &[]).len(), 4_096);
    assert_eq!(out("{pad_left(\"\", 4096, \"-\")}", &[]).len(), 4_096);
    for call in [
        "pad(\"a\", 4097)",
        "pad_left(\"a\", 4097)",
        &format!("pad(\"a\", {MAX})"),
        "pad(missing, 3)",
        "pad(\"a\", missing)",
        "pad(\"a\", \"x\")",
        "pad(\"a\", 3, missing)",
        "pad_left(\"a\", 3, missing)",
    ] {
        assert!(!present(call, &[]), "{call}");
    }
}

#[test]
fn replace_swaps_every_occurrence_and_is_literal() {
    assert_eq!(out("{replace(\"a-b-c\", \"-\", \"+\")}", &[]), "a+b+c");
    assert_eq!(out("{replace(\"xxx\", \"xx\", \"y\")}", &[]), "yx");
    assert_eq!(out("{replace(\"a-b\", \"-\", \"\")}", &[]), "ab");
    assert_eq!(out("{replace(\"abc\", \"\", \"x\")}", &[]), "abc");
    assert_eq!(out("{replace(\"A\", \"a\", \"x\")}", &[]), "A");
    assert_eq!(out("{replace(\"a.b\", \".\", \"!\")}", &[]), "a!b");
    assert!(!present("replace(missing, \"a\", \"b\")", &[]));
    assert!(!present("replace(\"a\", missing, \"b\")", &[]));
    assert!(!present("replace(\"a\", \"a\", missing)", &[]));
    assert!(!present("replace(\"\", \"\", missing)", &[]));
}

#[test]
fn len_counts_characters() {
    assert_eq!(out("{len(\"héllo\")}", &[]), "5");
    assert_eq!(out("{len(\"e\u{301}\")}", &[]), "2");
    assert_eq!(out("{len(\"\")}", &[]), "0");
    assert_eq!(out("{len(12345)}", &[]), "5");
    assert!(!present("len(missing)", &[]));
}

#[test]
fn prefixes_are_stripped_or_swapped_to_the_end() {
    let wall = [("TITLE", "The Wall")];

    assert_eq!(out("{strip_prefix(title)}", &wall), "Wall");
    assert_eq!(out("{swap_prefix(title)}", &wall), "Wall, The");
    assert_eq!(out("{strip_prefix(title)}", &[("TITLE", "a Day")]), "Day");
    assert_eq!(out("{swap_prefix(title)}", &[("TITLE", "a Day")]), "Day, a");
    assert_eq!(
        out("{strip_prefix(title)}", &[("TITLE", "Theatre")]),
        "Theatre"
    );
    assert_eq!(out("{swap_prefix(title)}", &[("TITLE", "Wall")]), "Wall");
    assert_eq!(
        out(
            "{strip_prefix(title, \"Die\", \"Der\")}",
            &[("TITLE", "Die Ärzte")]
        ),
        "Ärzte"
    );
    assert_eq!(
        out(
            "{swap_prefix(title, \"Die\", \"Der\")}",
            &[("TITLE", "der Plan")]
        ),
        "Plan, der"
    );
    assert_eq!(out("{strip_prefix(title, \"Die\")}", &wall), "The Wall");
    assert_eq!(out("{swap_prefix(title, \"Die\")}", &wall), "The Wall");
    assert_eq!(
        out("{strip_prefix(title, \"él\")}", &[("TITLE", "El Hombre")]),
        "Hombre"
    );
}

#[test]
fn a_prefix_function_is_missing_when_an_argument_is() {
    let wall = [("TITLE", "The Wall")];

    assert!(!present("strip_prefix(missing)", &wall));
    assert!(!present("swap_prefix(missing)", &wall));
    assert!(!present("strip_prefix(title, missing)", &wall));
    assert!(!present("swap_prefix(title, \"A\", missing)", &wall));
}

#[test]
fn abbr_takes_the_first_letters() {
    assert_eq!(out("{abbr(artist)}", &[("ARTIST", "Dream Theater")]), "DT");
    assert_eq!(out("<{abbr(\"\")}>", &[]), "<>");
    assert!(!present("abbr(missing)", &[]));
}

#[test]
fn num_pads_with_zeros_to_a_width() {
    assert_eq!(out("{num(7, 3)}", &[]), "007");
    assert_eq!(out("{num(1234, 2)}", &[]), "1234");
    assert_eq!(out("{num(-5, 3)}", &[]), "-05");
    assert_eq!(out("{num(5, 0)}{num(5, -3)}", &[]), "55");
    assert_eq!(
        out("{num(tracknumber, 2)}", &[("TRACKNUMBER", "3/12")]),
        "03"
    );
    assert_eq!(out("{num(5, 4096)}", &[]).len(), 4_096);
}

#[test]
fn num_is_missing_for_a_wide_width_or_a_non_number() {
    for call in [
        "num(5, 4097)",
        &format!("num(5, {MAX})"),
        "num(\"x\", 3)",
        "num(missing, 3)",
        "num(5, missing)",
        "num(5, \"x\")",
    ] {
        assert!(!present(call, &[]), "{call}");
    }
}

#[test]
fn arithmetic_is_whole_number_arithmetic() {
    assert_eq!(out("{add(2, 3)} {sub(2, 3)} {mul(4, -3)}", &[]), "5 -1 -12");
    assert_eq!(out("{div(7, 2)} {div(-7, 2)} {div(0, 5)}", &[]), "3 -3 0");
    assert_eq!(
        out("{mod(7, 3)} {mod(-7, 3)} {mod(7, -3)} {mod(6, 3)}", &[]),
        "1 -1 1 0"
    );
    assert_eq!(
        out("{min(3, 5)} {min(5, 3)} {max(3, 5)} {max(5, 3)}", &[]),
        "3 3 5 5"
    );
    assert_eq!(
        out("{add(tracknumber, 1)}", &[("TRACKNUMBER", "3/12")]),
        "4"
    );
    assert_eq!(out("{sub(\"10 x\", \"4 y\")}", &[]), "6");
}

#[test]
fn arithmetic_saturates_and_dividing_by_zero_is_missing() {
    assert_eq!(out(&format!("{{add({MAX}, 1)}}"), &[]), MAX);
    assert_eq!(out(&format!("{{sub({MIN}, 1)}}"), &[]), MIN);
    assert_eq!(out("{mul(4611686018427387904, 4)}", &[]), MAX);
    assert_eq!(out("{mul(-4611686018427387904, 4)}", &[]), MIN);
    assert_eq!(out(&format!("{{div({MIN}, -1)}}"), &[]), MAX);
    assert_eq!(out(&format!("{{mod({MIN}, -1)}}"), &[]), "0");
    assert!(!present("div(1, 0)", &[]));
    assert!(!present("mod(1, 0)", &[]));
    assert!(!present("div(missing, 2)", &[]));
}

#[test]
fn arithmetic_is_missing_for_what_is_not_a_number() {
    for name in ["add", "sub", "mul", "div", "mod", "min", "max"] {
        assert!(!present(&format!("{name}(\"x\", 1)"), &[]), "{name}");
        assert!(!present(&format!("{name}(1, \"x\")"), &[]), "{name}");
        assert!(!present(&format!("{name}(missing, 1)"), &[]), "{name}");
        assert!(!present(&format!("{name}(1, missing)"), &[]), "{name}");
    }
}

#[test]
fn year_month_and_day_read_a_date() {
    let full = [("DATE", "1995-03-07")];

    assert_eq!(
        out("{year(date)}-{month(date)}-{day(date)}", &full),
        "1995-3-7"
    );
    assert_eq!(out("{year(date)}", &[("DATE", "1995")]), "1995");
    assert_eq!(
        out("{year(date)}{month(date)}", &[("DATE", "1995-03")]),
        "19953"
    );
    assert_eq!(
        out("{year(date)}", &[("DATE", "1995-03-07T10:00:00")]),
        "1995"
    );
    assert_eq!(
        out("{year(date)}", &[("DATE", "1995-03-07"), ("DATE", "2001")]),
        "1995"
    );
    assert_eq!(out("{num(year(date), 6)}", &full), "001995");
}

#[test]
fn a_part_a_date_lacks_is_missing() {
    assert!(!present("month(date)", &[("DATE", "1995")]));
    assert!(!present("day(date)", &[("DATE", "1995")]));
    assert!(!present("day(date)", &[("DATE", "1995-03")]));
    for call in ["year(date)", "month(date)", "day(date)"] {
        assert!(!present(call, &[("DATE", "sometime")]), "{call}");
        assert!(!present(call, &[]), "{call}");
    }
}

#[test]
fn calls_compose() {
    let song = [
        ("TITLE", "the wall"),
        ("ARTIST", "pink floyd"),
        ("TRACKNUMBER", "3/12"),
    ];

    assert_eq!(
        out(
            "{num(tracknumber, 2)}. {caps(swap_prefix(title))} ({upper(left(artist, 4))})",
            &song
        ),
        "03. Wall, The (PINK)"
    );
    assert_eq!(
        out(
            "{lower(title ?? \"none\")} {upper(album ?? \"none\")}",
            &song
        ),
        "the wall NONE"
    );
    assert_eq!(out("[{upper(album)} - ]{title}", &song), "the wall");
    assert_eq!(
        out("[{upper(artist)} - ]{title}", &song),
        "PINK FLOYD - the wall"
    );
}

#[test]
fn a_property_feeds_a_function() {
    let mut song = track(&[]);
    song.properties.duration = Some(Duration::from_secs(3_725));
    song.properties.codec = Some(Codec::Flac);
    song.properties.bitrate_kbps = NonZeroU32::new(900);

    assert_eq!(
        run(
            "{lower(codec)} {num(length_seconds, 6)} {upper(ext)} {len(filename)} {div(bitrate, 100)}",
            &song
        ),
        "flac 003725 FLAC 7 9"
    );
}

#[test]
fn every_function_has_a_documented_signature_that_parses() {
    let args = ["a", "\"b\"", "3"];

    for function in Function::ALL {
        let arity = function.arity();
        let count = arity.min.max(1);
        let call = format!(
            "{}({})",
            function.name(),
            args.iter()
                .cycle()
                .take(count)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(
            Format::parse(&call, &Fallbacks::default()).is_ok(),
            "{call}"
        );
    }
}

fn arguments() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "a",
        "title",
        "missing",
        "date",
        "length",
        "path",
        "\"\"",
        "\"é\"",
        "\" x \"",
        "\"1995-03-01\"",
        "0",
        "1",
        "-1",
        "3",
        "4097",
        MAX,
        MIN,
        "\"The Wall\"",
        "artist ?? 5",
        "upper(a)",
    ])
    .prop_map(str::to_owned)
}

proptest! {
    #[test]
    fn no_function_panics_on_any_arguments(
        function in prop::sample::select(Function::ALL.to_vec()),
        extra in 0usize..3,
        pool in prop::collection::vec(arguments(), 6),
    ) {
        let arity = function.arity();
        let count = arity.max.map_or(arity.min + extra, |max| (arity.min + extra).min(max));
        let source = format!("{{{}({})}}", function.name(), pool[..count].join(", "));
        let mut song = track(&[("A", "x"), ("A", "42"), ("TITLE", "The Wall"), ("DATE", "1995-03-01"), ("ARTIST", "é")]);
        song.properties.duration = Some(Duration::from_millis(61_500));

        let format: Format = Format::parse(&source, &Fallbacks::default()).expect("the arity is respected");

        prop_assert!(format.render(&song).len() <= 8_192 + 64 * 64);
    }

    #[test]
    fn upper_and_lower_keep_the_number_of_words(text in "[ a-zA-Zéß\\t]{0,16}") {
        let song = track(&[("T", text.as_str())]);
        let words = text.split_whitespace().count();

        for function in ["upper", "lower", "caps"] {
            let rendered = run(&format!("{{{function}(t)}}"), &song);

            prop_assert_eq!(rendered.split_whitespace().count(), words, "{}", function);
        }
    }

    #[test]
    fn left_then_right_gives_the_text_back(text in "[a-zé ]{0,12}", cut in 0i64..16) {
        let song = track(&[("T", text.as_str())]);
        let cut = cut.min(i64::try_from(text.chars().count()).unwrap());

        let rendered = run(
            &format!("{{left(t, {cut})}}{{right(t, sub(len(t), {cut}))}}"),
            &song,
        );

        prop_assert_eq!(rendered, text);
    }

    #[test]
    fn pad_reaches_its_width(text in "[a-zé]{1,8}", width in 0i64..40) {
        let song = track(&[("T", text.as_str())]);
        let expected = text.chars().count().max(usize::try_from(width).unwrap());

        for function in ["pad", "pad_left"] {
            let rendered = run(&format!("{{{function}(t, {width}, \"é\")}}"), &song);

            prop_assert_eq!(rendered.chars().count(), expected, "{}", function);
        }
    }

    #[test]
    fn add_and_sub_undo_each_other_within_range(a in -1_000_000i64..1_000_000, b in -1_000_000i64..1_000_000) {
        let song = track(&[]);

        prop_assert_eq!(run(&format!("{{sub(add({a}, {b}), {b})}}"), &song), a.to_string());
    }

    #[test]
    fn eq_ignores_case(text in "\\PC{0,12}") {
        let song = track(&[("T", text.as_str())]);

        let rendered = run("[{eq(upper(t), lower(t))}!]", &song);

        prop_assert!(rendered.ends_with('!') || text.is_empty());
    }
}
