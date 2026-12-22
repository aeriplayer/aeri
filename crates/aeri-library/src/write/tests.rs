use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;

fn tags(pairs: &[(&str, &str)]) -> Tags {
    pairs
        .iter()
        .map(|&(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
        .collect()
}

fn problems(pairs: &[(&str, &str)]) -> Vec<TagProblem> {
    match WritableTags::try_from(&tags(pairs)) {
        Ok(_) => Vec::new(),
        Err(error) => error.problems.into_vec(),
    }
}

fn field(name: &str) -> FieldName {
    FieldName::from(name)
}

#[test]
fn tags_that_keep_every_rule_are_held_as_they_are() {
    let given = tags(&[
        ("ARTIST", "A"),
        ("ARTIST", "B"),
        ("DATE", "2021"),
        ("DISCNUMBER", "1"),
        ("MOOD", "Bleak"),
        ("TITLE", "Song"),
        ("TOTALDISCS", "2"),
    ]);

    let writable = WritableTags::try_from(&given).expect("the tags keep every rule");

    assert_eq!(writable.tags(), &given);
    assert_eq!(writable.merged(), []);
}

#[test]
fn no_tags_are_writable() {
    let writable = WritableTags::try_from(&Tags::default()).expect("nothing breaks no rule");

    assert_eq!(writable.tags(), &Tags::default());
}

#[test]
fn a_name_is_printable_ascii_without_an_equals_sign() {
    for name in ["A", " ", "}", "!\"#$%&'()*+,-./:;<>?@[\\]^_`{|}", "A B"] {
        assert_eq!(problems(&[(name, "x")]), [], "{name:?}");
    }
    for name in ["", "A=B", "=", "~", "\u{1f}", "\u{7f}", "ÉTÉ", "A\n"] {
        assert_eq!(
            problems(&[(name, "x")]),
            [TagProblem::InvalidName { name: field(name) }],
            "{name:?}"
        );
    }
}

#[test]
fn a_value_is_not_empty() {
    assert_eq!(
        problems(&[("ARTIST", "A"), ("ARTIST", ""), ("ARTIST", "")]),
        [TagProblem::EmptyValue {
            field: field("ARTIST")
        }]
    );
    assert_eq!(
        problems(&[("TRACKNUMBER", "")]),
        [TagProblem::EmptyValue {
            field: field("TRACKNUMBER")
        }]
    );
}

#[test]
fn a_value_holds_no_nul() {
    assert_eq!(
        problems(&[("ARTIST", "A\0B"), ("ARTIST", "\0")]),
        [TagProblem::Nul {
            field: field("ARTIST")
        }]
    );
    assert_eq!(
        problems(&[("DATE", "2021\0")]),
        [TagProblem::Nul {
            field: field("DATE")
        }]
    );
}

const ONE_VALUE: [(&str, &str); 13] = [
    ("DATE", "2021"),
    ("TDEN", "2021"),
    ("TDOR", "2021"),
    ("TDRL", "2021"),
    ("TDTG", "2021"),
    ("TRACKNUMBER", "1"),
    ("TOTALTRACKS", "1"),
    ("DISCNUMBER", "1"),
    ("TOTALDISCS", "1"),
    ("REPLAYGAIN_TRACK_GAIN", "1 dB"),
    ("REPLAYGAIN_ALBUM_GAIN", "1 dB"),
    ("REPLAYGAIN_TRACK_PEAK", "1"),
    ("REPLAYGAIN_ALBUM_PEAK", "1"),
];

#[test]
fn some_fields_take_one_value() {
    for (name, value) in ONE_VALUE {
        let numbers = [("TRACKNUMBER", "1"), ("DISCNUMBER", "1")];
        let mut pairs: Vec<_> = numbers
            .into_iter()
            .filter(|(number, _)| *number != name)
            .collect();
        pairs.extend([(name, value), (name, value)]);

        assert_eq!(
            problems(&pairs),
            [TagProblem::OneValueOnly {
                field: field(name),
                count: 2
            }],
            "{name}"
        );
    }
}

#[test]
fn a_timestamp_is_a_real_date_spelled_in_full() {
    for value in [
        "2021",
        "0001",
        "9999",
        "2021-01",
        "2021-03",
        "2021-12",
        "2021-03-04",
        "2021-03-04T00",
        "2021-03-04T23",
        "2021-03-04T12:30",
        "2021-03-04T12:00",
        "2021-03-04T12:59",
        "2021-03-04T12:30:00",
        "2021-03-04T23:59:59",
    ] {
        assert_eq!(problems(&[("DATE", value)]), [], "{value}");
    }
    for value in [
        "2021-3",
        "2021-13",
        "2021-00",
        "2021-02-30",
        "2021-03-00",
        "0000",
        "March 2021",
        "21",
        "20210",
        "20210304",
        "2021-",
        "2021/03/04",
        " 2021",
        "2021 ",
        "2021-03-04 12:30",
        "2021-03-04T",
        "2021-03-04T24",
        "2021-03-04T12:60",
        "2021-03-04T12:30:60",
        "2021-03-04T12:30:00Z",
        "2021-03-04T12:30:00.5",
    ] {
        assert_eq!(
            problems(&[("DATE", value)]),
            [TagProblem::NotTimestamp {
                field: field("DATE"),
                value: value.into()
            }],
            "{value}"
        );
    }
}

#[test]
fn every_timestamp_field_is_checked() {
    for name in ["DATE", "TDEN", "TDOR", "TDRL", "TDTG"] {
        assert_eq!(
            problems(&[(name, "soon")]),
            [TagProblem::NotTimestamp {
                field: field(name),
                value: "soon".into()
            }]
        );
    }
}

#[test]
fn a_month_has_the_days_the_calendar_gives_it() {
    let lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for (month, last) in (1..).zip(lengths) {
        let day = |day| format!("2023-{month:02}-{day:02}");

        assert_eq!(problems(&[("DATE", &day(last))]), [], "month {month}");
        assert_ne!(problems(&[("DATE", &day(last + 1))]), [], "month {month}");
    }
}

#[test]
fn february_has_29_days_only_in_a_leap_year() {
    for year in ["2024", "2000", "0004"] {
        let date = format!("{year}-02-29");
        assert_eq!(problems(&[("DATE", &date)]), [], "{year}");
    }
    for year in ["2023", "1900", "2100"] {
        let date = format!("{year}-02-29");
        assert_ne!(problems(&[("DATE", &date)]), [], "{year}");
    }
    assert_ne!(problems(&[("DATE", "2024-02-30")]), []);
}

const NUMBERS: [&str; 4] = ["TRACKNUMBER", "TOTALTRACKS", "DISCNUMBER", "TOTALDISCS"];

#[test]
fn a_number_is_digits_that_are_not_all_zeros() {
    for name in NUMBERS {
        let with = |value: &str| {
            let others = [("TRACKNUMBER", "1"), ("DISCNUMBER", "1")];
            let mut pairs: Vec<_> = others
                .into_iter()
                .filter(|(number, _)| *number != name)
                .collect();
            pairs.push((name, value));
            problems(&pairs)
        };

        for value in ["1", "01", "10", "99999999999999999999"] {
            assert_eq!(with(value), [], "{name} {value}");
        }
        for value in ["0", "00", "03/10", "-1", "+1", "1.0", " 1", "A1", "١"] {
            assert_eq!(
                with(value),
                [TagProblem::NotNumber {
                    field: field(name),
                    value: value.into()
                }],
                "{name} {value}"
            );
        }
    }
}

#[test]
fn a_total_needs_its_number() {
    for (total, number) in [("TOTALTRACKS", "TRACKNUMBER"), ("TOTALDISCS", "DISCNUMBER")] {
        assert_eq!(
            problems(&[(total, "3")]),
            [TagProblem::TotalWithoutNumber {
                total: field(total),
                number: field(number)
            }]
        );
        assert_eq!(problems(&[(total, "3"), (number, "1")]), []);
        assert_eq!(problems(&[(number, "1")]), []);
    }
}

#[test]
fn a_gain_is_a_decimal_number_of_decibels() {
    for name in ["REPLAYGAIN_TRACK_GAIN", "REPLAYGAIN_ALBUM_GAIN"] {
        for value in ["-6.48 dB", "+6.48 dB", "6 dB", "0.00 dB"] {
            assert_eq!(problems(&[(name, value)]), [], "{value}");
        }
        for value in [
            "-6.48", "-6.48 db", "-6.48dB", "-6. dB", "-.5 dB", "+-6 dB", " dB", "- dB",
            "6.4.8 dB", "six dB", "6 dB ",
        ] {
            assert_eq!(
                problems(&[(name, value)]),
                [TagProblem::NotGain {
                    field: field(name),
                    value: value.into()
                }],
                "{value}"
            );
        }
    }
}

#[test]
fn a_peak_is_a_decimal_number_without_a_sign() {
    for name in ["REPLAYGAIN_TRACK_PEAK", "REPLAYGAIN_ALBUM_PEAK"] {
        for value in ["0.988553", "1", "0", "1.2"] {
            assert_eq!(problems(&[(name, value)]), [], "{value}");
        }
        for value in ["-0.5", "+0.5", ".5", "1.", "0,9", "1 dB", "1e3", "NaN"] {
            assert_eq!(
                problems(&[(name, value)]),
                [TagProblem::NotPeak {
                    field: field(name),
                    value: value.into()
                }],
                "{value}"
            );
        }
    }
}

const VARIANTS: [(&str, &str); 6] = [
    ("ALBUM ARTIST", "ALBUMARTIST"),
    ("TRACKTOTAL", "TOTALTRACKS"),
    ("DISCTOTAL", "TOTALDISCS"),
    ("TXXX:ALBUMARTIST", "ALBUMARTIST"),
    ("TXXX:ALBUM ARTIST", "ALBUMARTIST"),
    ("TYER", "DATE"),
];

#[test]
fn the_variants_are_the_later_keys_of_the_readers_rules() {
    assert_eq!(variants().collect::<Vec<_>>(), VARIANTS);
}

#[test]
fn the_other_names_of_a_field_are_its_variants() {
    let names = |field| other_names(field).collect::<Vec<_>>();

    assert_eq!(
        names("albumartist"),
        ["ALBUM ARTIST", "TXXX:ALBUM ARTIST", "TXXX:ALBUMARTIST"]
    );
    assert_eq!(names("TOTALTRACKS"), ["TRACKTOTAL"]);
    assert_eq!(names("TRACKTOTAL"), [""; 0]);
}

#[test]
fn a_variant_with_its_fields_values_is_merged_into_it() {
    let given = tags(&[
        ("ALBUM ARTIST", "A"),
        ("ALBUM ARTIST", "B"),
        ("ALBUMARTIST", "A"),
        ("ALBUMARTIST", "B"),
        ("TRACKNUMBER", "1"),
        ("TOTALTRACKS", "9"),
        ("TRACKTOTAL", "9"),
    ]);

    let writable = WritableTags::try_from(&given).expect("the variants agree");

    assert_eq!(
        writable.tags(),
        &tags(&[
            ("ALBUMARTIST", "A"),
            ("ALBUMARTIST", "B"),
            ("TRACKNUMBER", "1"),
            ("TOTALTRACKS", "9"),
        ])
    );
    assert_eq!(
        writable.merged(),
        [
            (field("ALBUM ARTIST"), field("ALBUMARTIST")),
            (field("TRACKTOTAL"), field("TOTALTRACKS")),
        ]
    );
}

#[test]
fn a_variant_that_differs_from_its_field_is_reported() {
    let differing: [&[(&str, &str)]; 3] = [
        &[("ALBUMARTIST", "A"), ("ALBUM ARTIST", "B")],
        &[
            ("ALBUMARTIST", "A"),
            ("ALBUMARTIST", "B"),
            ("ALBUM ARTIST", "B"),
            ("ALBUM ARTIST", "A"),
        ],
        &[("ALBUM ARTIST", "A")],
    ];
    for pairs in differing {
        assert_eq!(
            problems(pairs),
            [TagProblem::Variant {
                name: field("ALBUM ARTIST"),
                of: field("ALBUMARTIST")
            }],
            "{pairs:?}"
        );
    }
}

#[test]
fn a_genre_that_refers_to_another_is_reported_with_what_to_write() {
    for (value, means) in [
        ("17", &["Rock"][..]),
        ("RX", &["Remix"]),
        ("(17)", &["Rock"]),
        ("(4)Eurodisco", &["Eurodisco"]),
    ] {
        let reference = TagProblem::GenreReference {
            field: field("GENRE"),
            value: value.into(),
            means: means.iter().map(ToString::to_string).collect(),
        };

        assert_eq!(problems(&[("GENRE", value)]), [reference], "{value}");
    }
    let message = problems(&[("GENRE", "17")])[0].to_string();
    assert_eq!(
        message,
        "GENRE: \"17\" refers to a genre; write [\"Rock\"] instead"
    );
}

#[test]
fn a_genre_name_is_writable() {
    for value in ["Rock", "1980s Pop"] {
        assert!(
            WritableTags::try_from(&tags(&[("GENRE", value)])).is_ok(),
            "{value}"
        );
    }
}

#[test]
fn every_problem_is_reported_in_field_order() {
    assert_eq!(
        problems(&[
            ("TRACKTOTAL", ""),
            ("TOTALTRACKS", "x"),
            ("DATE", "soon"),
            ("DATE", "later"),
        ]),
        [
            TagProblem::OneValueOnly {
                field: field("DATE"),
                count: 2
            },
            TagProblem::NotTimestamp {
                field: field("DATE"),
                value: "soon".into()
            },
            TagProblem::NotTimestamp {
                field: field("DATE"),
                value: "later".into()
            },
            TagProblem::TotalWithoutNumber {
                total: field("TOTALTRACKS"),
                number: field("TRACKNUMBER")
            },
            TagProblem::NotNumber {
                field: field("TOTALTRACKS"),
                value: "x".into()
            },
            TagProblem::Variant {
                name: field("TRACKTOTAL"),
                of: field("TOTALTRACKS")
            },
            TagProblem::EmptyValue {
                field: field("TRACKTOTAL")
            },
        ]
    );
}

#[test]
fn the_message_names_each_field_and_how_to_fix_it() {
    let given = tags(&[
        ("", "x"),
        ("A=\u{1b}", ""),
        ("B", "\0"),
        ("DATE", "1\n"),
        ("DISCNUMBER", "0"),
        ("REPLAYGAIN_ALBUM_GAIN", "1"),
        ("REPLAYGAIN_ALBUM_PEAK", "x"),
        ("TOTALTRACKS", "1"),
        ("TOTALTRACKS", "2"),
        ("TYER", "1999"),
    ]);

    let error = WritableTags::try_from(&given).expect_err("the tags break rules");

    assert_eq!(
        error.to_string(),
        [
            "these tags cannot be written:",
            "  \"\": not a name a file can hold; rename it using printable ASCII up to `}`, without `=`",
            "  \"A=\\u{1b}\": not a name a file can hold; rename it using printable ASCII up to `}`, without `=`",
            "  A=\\u{1b}: a value is empty; give it text, or remove it",
            "  B: a value holds a NUL character; delete the character",
            "  DATE: \"1\\n\" is not a date; write a real one as YYYY, YYYY-MM or YYYY-MM-DD, the last optionally followed by THH, THH:MM or THH:MM:SS",
            "  DISCNUMBER: \"0\" is not a number above zero; write digits only, with a total in its own field",
            "  REPLAYGAIN_ALBUM_GAIN: \"1\" is not a gain; write it like \"-6.48 dB\"",
            "  REPLAYGAIN_ALBUM_PEAK: \"x\" is not a peak; write it like \"0.988553\"",
            "  TOTALTRACKS: has 2 values but takes one; keep one",
            "  TOTALTRACKS: there is no TRACKNUMBER; add TRACKNUMBER, or remove TOTALTRACKS",
            "  TYER: another name for DATE that does not hold the same values; merge its values into DATE, or remove one of the two",
        ]
        .join("\n")
    );
}

/// Names no rule but the name's own applies to.
fn text_name() -> impl Strategy<Value = String> {
    "[ -<>-`{|}]{1,8}".prop_filter("a plain text field", |name| {
        Kind::of(name) == Kind::Text && variants().all(|(variant, _)| name != variant)
    })
}

fn text_value() -> impl Strategy<Value = String> {
    "[^\0]{1,8}"
}

fn timestamp() -> impl Strategy<Value = String> {
    (
        1..=9999_u16,
        1..=12_u8,
        1..=28_u8,
        0..24_u8,
        0..60_u8,
        0..60_u8,
        0..6_usize,
    )
        .prop_map(|(year, month, day, hour, minute, second, precision)| {
            let full = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
            full[..[4, 7, 10, 13, 16, 19][precision]].to_owned()
        })
}

const NUMBER: &str = "0{0,2}[1-9][0-9]{0,3}";
const GAIN: &str = "[+-]?[0-9]{1,3}(\\.[0-9]{1,6})? dB";
const PEAK: &str = "[0-9]{1,2}(\\.[0-9]{1,6})?";

type Fields = BTreeMap<String, Vec<String>>;

fn one(value: impl Strategy<Value = String>) -> impl Strategy<Value = Option<Vec<String>>> {
    prop::option::of(value.prop_map(|value| vec![value]))
}

fn pair() -> impl Strategy<Value = Option<(String, Option<String>)>> {
    prop::option::of((NUMBER, prop::option::of(NUMBER)))
}

/// Fields that keep every rule.
fn keeping_every_rule() -> impl Strategy<Value = Fields> {
    let text =
        prop::collection::btree_map(text_name(), prop::collection::vec(text_value(), 1..4), 0..5);
    let dates = [
        one(timestamp()),
        one(timestamp()),
        one(timestamp()),
        one(timestamp()),
        one(timestamp()),
    ];
    let gains = [one(GAIN), one(GAIN)];
    let peaks = [one(PEAK), one(PEAK)];
    (text, dates, pair(), pair(), gains, peaks).prop_map(
        |(mut fields, dates, track, disc, gains, peaks)| {
            let checked = ["DATE", "TDEN", "TDOR", "TDRL", "TDTG"]
                .into_iter()
                .zip(dates)
                .chain(
                    ["REPLAYGAIN_TRACK_GAIN", "REPLAYGAIN_ALBUM_GAIN"]
                        .into_iter()
                        .zip(gains),
                )
                .chain(
                    ["REPLAYGAIN_TRACK_PEAK", "REPLAYGAIN_ALBUM_PEAK"]
                        .into_iter()
                        .zip(peaks),
                );
            for (name, values) in checked {
                fields.extend(values.map(|values| (name.to_owned(), values)));
            }
            for (number, total, held) in [
                ("TRACKNUMBER", "TOTALTRACKS", track),
                ("DISCNUMBER", "TOTALDISCS", disc),
            ] {
                if let Some((value, of)) = held {
                    fields.insert(number.to_owned(), vec![value]);
                    fields.extend(of.map(|of| (total.to_owned(), vec![of])));
                }
            }
            fields
        },
    )
}

fn collect(fields: &Fields) -> Tags {
    fields
        .iter()
        .flat_map(|(name, values)| {
            values
                .iter()
                .map(|value| (field(name), Arc::<str>::from(value.as_str())))
        })
        .collect()
}

/// One way to break one rule.
#[derive(Debug, Clone, Copy)]
enum Break {
    Name,
    Empty,
    Nul,
    Twice,
    Timestamp,
    Number,
    Total,
    Gain,
    Peak,
    Variant,
    Genre,
}

/// Breaks one rule in `fields`, which keep every rule, and returns the problem that makes.
fn apply(broken: Break, fields: &mut Fields) -> TagProblem {
    let mut set = |name: &str, values: &[&str]| {
        fields.insert(
            name.to_owned(),
            values.iter().map(|&value| value.to_owned()).collect(),
        );
        field(name)
    };
    match broken {
        Break::Name => TagProblem::InvalidName {
            name: set("A=B", &["x"]),
        },
        Break::Empty => TagProblem::EmptyValue {
            field: set("BROKEN", &[""]),
        },
        Break::Nul => TagProblem::Nul {
            field: set("BROKEN", &["a\0b"]),
        },
        Break::Twice => TagProblem::OneValueOnly {
            field: set("DATE", &["2021", "2021"]),
            count: 2,
        },
        Break::Timestamp => TagProblem::NotTimestamp {
            field: set("DATE", &["2021-13"]),
            value: "2021-13".into(),
        },
        Break::Number => TagProblem::NotNumber {
            field: set("TRACKNUMBER", &["0"]),
            value: "0".into(),
        },
        Break::Total => {
            let total = set("TOTALTRACKS", &["2"]);
            fields.remove("TRACKNUMBER");
            TagProblem::TotalWithoutNumber {
                total,
                number: field("TRACKNUMBER"),
            }
        }
        Break::Gain => TagProblem::NotGain {
            field: set("REPLAYGAIN_TRACK_GAIN", &["loud"]),
            value: "loud".into(),
        },
        Break::Peak => TagProblem::NotPeak {
            field: set("REPLAYGAIN_TRACK_PEAK", &["loud"]),
            value: "loud".into(),
        },
        Break::Genre => TagProblem::GenreReference {
            field: set("GENRE", &["17"]),
            value: "17".into(),
            means: ["Rock".to_owned()].into(),
        },
        Break::Variant => {
            set("ALBUMARTIST", &["A"]);
            TagProblem::Variant {
                name: set("ALBUM ARTIST", &["B"]),
                of: field("ALBUMARTIST"),
            }
        }
    }
}

proptest! {
    #[test]
    fn tags_drawn_from_the_rules_always_convert(fields in keeping_every_rule()) {
        let given = collect(&fields);

        let writable = WritableTags::try_from(&given);

        prop_assert_eq!(writable.as_ref().map(WritableTags::tags), Ok(&given));
    }

    #[test]
    fn breaking_one_rule_reports_that_problem_alone(
        mut fields in keeping_every_rule(),
        broken in prop::sample::select(&[
            Break::Name, Break::Empty, Break::Nul, Break::Twice, Break::Timestamp,
            Break::Number, Break::Total, Break::Gain, Break::Peak, Break::Variant, Break::Genre,
        ][..]),
    ) {
        let expected = apply(broken, &mut fields);

        let error = WritableTags::try_from(&collect(&fields)).expect_err("a rule is broken");

        prop_assert_eq!(&*error.problems, [expected]);
    }

    #[test]
    fn a_variant_merges_when_it_agrees_and_is_reported_when_it_does_not(
        (variant, of) in prop::sample::select(&VARIANTS[..]),
        values in prop::collection::vec(NUMBER, 1..3),
        other in prop::collection::vec(NUMBER, 1..3),
    ) {
        let mut fields = Fields::new();
        // Beside the total or the date, which take one value.
        let values = if matches!(of, "ALBUMARTIST") { values } else { vec!["2001".to_owned()] };
        for number in ["TRACKNUMBER", "DISCNUMBER"] {
            fields.insert(number.to_owned(), vec!["1".to_owned()]);
        }
        fields.insert(of.to_owned(), values.clone());
        let without = collect(&fields);

        fields.insert(variant.to_owned(), values.clone());
        let writable = WritableTags::try_from(&collect(&fields)).expect("the variant agrees");
        prop_assert_eq!(writable.tags(), &without);
        prop_assert_eq!(writable.merged(), [(field(variant), field(of))]);

        prop_assume!(other != values);
        fields.insert(variant.to_owned(), other);
        let error = WritableTags::try_from(&collect(&fields)).expect_err("the variant differs");
        prop_assert_eq!(
            &*error.problems,
            [TagProblem::Variant { name: field(variant), of: field(of) }]
        );
    }

    #[test]
    fn no_value_makes_the_checks_panic(value in any::<String>()) {
        for (name, _) in ONE_VALUE {
            let _ = problems(&[(name, &value)]);
        }
    }

    #[test]
    fn what_is_writable_converts_to_itself(
        pairs in prop::collection::vec(
            (
                prop::sample::select(&["DATE", "TYER", "TRACKNUMBER", "TOTALTRACKS", "A=", "X"][..]),
                "[0-9 dB.\\-T:\0]{0,8}|2021",
            ),
            0..8,
        ),
    ) {
        let given: Tags = pairs
            .iter()
            .map(|(name, value)| (field(name), Arc::<str>::from(value.as_str())))
            .collect();

        if let Ok(writable) = WritableTags::try_from(&given) {
            let again = WritableTags::try_from(writable.tags()).expect("it was writable");
            prop_assert_eq!(again.tags(), writable.tags());
            prop_assert_eq!(again.merged(), []);
        }
    }
}
