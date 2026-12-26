use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use aeri_core::FileStamp;
use lofty::file::AudioFile as _;
use lofty::id3::v2::Frame;
use lofty::mpeg::MpegFile;
use proptest::prelude::*;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::FORMAT_ID_FLAC;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;

use super::*;
use crate::read::{self, Origin, map, read_track};
use crate::testing::fixture;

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

fn fields_of(tags: &Tags) -> Fields {
    tags.iter()
        .map(|(name, values)| {
            let values = values.iter().map(ToString::to_string).collect();
            (name.as_str().to_owned(), values)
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

/// Every FLAC and MP3 fixture that can be given its own tags. A new fixture joins it or the
/// refused ones on purpose.
const WRITABLE: [&str; 17] = [
    "cover-back-only.flac",
    "cover-embedded.flac",
    "cover-embedded.mp3",
    "custom-field.flac",
    "flac-picard-totals.flac",
    "flac-with-id3v2.flac",
    "id3-v1-and-v2-disagree.mp3",
    "id3v1-only.mp3",
    "id3v22.mp3",
    "id3v23-legacy.mp3",
    "id3v23-utf16.mp3",
    "id3v24-genres.mp3",
    "id3v24-unread-frames.mp3",
    "id3v24-variant-only.mp3",
    "mp3-v1-ape.mp3",
    "no-tags.flac",
    "no-tags.mp3",
];

fn stamp(path: &Path) -> FileStamp {
    FileStamp::of(&fs_err::metadata(path).expect("it is there")).expect("it has a stamp")
}

fn accepts_its_own_tags(path: &Path) -> bool {
    read_track(path).is_ok_and(|read| {
        WritableTags::try_from(&read.track.tags)
            .is_ok_and(|tags| check(path, stamp(path), &tags).is_ok())
    })
}

#[test]
fn the_writable_fixtures_are_the_ones_listed() {
    let found: BTreeSet<String> = fs_err::read_dir(fixture(""))
        .expect("the fixtures are there")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "flac" || extension == "mp3")
        })
        .filter(|path| accepts_its_own_tags(path))
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .collect();

    assert_eq!(found.iter().collect::<Vec<_>>(), WRITABLE);
}

const TAKEN_FOR_SOMETHING_ELSE: [&str; 4] = [
    "COVERART",
    "METADATA_BLOCK_PICTURE",
    "CHAPTER001",
    "CHAPTER001NAME",
];

/// Whether `symphonia` reads a Vorbis comment of this name as a picture or a chapter, not as a
/// tag, so that a FLAC cannot be given the field.
fn taken_for_something_else(name: &str) -> bool {
    matches!(name, "COVERART" | "METADATA_BLOCK_PICTURE")
        || name
            .strip_prefix("CHAPTER")
            .and_then(|rest| rest.as_bytes().first_chunk::<3>())
            .is_some_and(|number| number.iter().all(u8::is_ascii_digit))
}

/// What an edit of one fixture has to respect.
struct Original {
    flac: bool,
    fields: Fields,
    /// Fields held only in frames aeri cannot write, so that an edit of one is refused.
    unwritable: BTreeSet<String>,
    /// Fields an MP3 holds in a comment frame, which takes one value.
    comments: BTreeSet<String>,
}

impl Original {
    fn of(name: &str) -> Self {
        let path = fixture(name);
        let bytes = fs_err::read(&path).expect("the fixture is there");
        let before = check::contents(Cursor::new(bytes), &path).expect("it reads");
        let mp3 = !before.is_flac();
        let rules = if mp3 { map::ID3 } else { map::VORBIS };
        let named = map::name(rules, &before.raws);
        let held = |origin| {
            named
                .iter()
                .filter(move |named| named.raw.origin == origin)
                .map(|named| named.field.clone())
        };
        let mut unwritable: BTreeSet<String> = held(Origin::Kept).collect();
        for named in &named {
            if named.raw.origin != Origin::Kept {
                unwritable.remove(&named.field);
            }
        }
        let mut comments: BTreeSet<String> = held(Origin::Comment).collect();
        if mp3 {
            comments.insert("COMMENT".to_owned());
        }
        let fields = fields_of(&before.read.track.tags);
        Self {
            flac: !mp3,
            fields,
            unwritable,
            comments,
        }
    }

    fn takes_one_value(&self, name: &str) -> bool {
        Kind::of(name) != Kind::Text || self.comments.contains(name)
    }

    fn may_edit(&self, name: &str) -> bool {
        !(self.unwritable.contains(name) || self.flac && taken_for_something_else(name))
            && variants().all(|(variant, _)| name != variant)
    }

    /// Any name an edit may take: a rule's field, a timestamp, a text frame, one the file has,
    /// or one nobody has heard of.
    fn names(&self) -> impl Strategy<Value = String> + use<> {
        let known: Vec<String> = map::VORBIS
            .iter()
            .chain(map::ID3)
            .map(|rule| rule.field)
            .chain(["TDEN", "TDOR", "TDRL", "TDTG", "TDRC"])
            .chain(["TSRC", "TSOP", "TBPM", "MOOD"])
            // Only an MP3 takes these, and random names would hardly ever be one.
            .chain(TAKEN_FOR_SOMETHING_ELSE)
            .map(str::to_owned)
            .chain(self.fields.keys().cloned())
            .filter(|name| self.may_edit(name))
            .collect();
        let flac = self.flac;
        let excluded: BTreeSet<String> = self
            .unwritable
            .iter()
            .cloned()
            .chain(variants().map(|(variant, _)| variant.to_owned()))
            .collect();
        let unmapped = "[ -<>-`{-}]{1,20}".prop_filter("a name an edit may take", move |name| {
            !(excluded.contains(name) || flac && taken_for_something_else(name))
        });
        prop_oneof![3 => prop::sample::select(known), 1 => unmapped]
    }

    fn edits(&self) -> impl Strategy<Value = Vec<(String, Change)>> + use<> {
        let edit = self.names().prop_flat_map(|name| {
            let value = value_for(&name);
            let change = prop_oneof![
                prop::collection::vec(value_for(&name), 1..4).prop_map(Change::Set),
                value.prop_map(Change::Add),
                Just(Change::Remove),
            ];
            (Just(name), change)
        });
        prop::collection::vec(edit, 0..8)
    }

    /// The tags after `edits`, kept writable: a total goes with its number, and a variant stays
    /// only while it agrees with its field.
    fn edited(&self, edits: Vec<(String, Change)>) -> Tags {
        let mut fields = self.fields.clone();
        for (name, change) in edits {
            let limit = if self.takes_one_value(&name) { 1 } else { 3 };
            match change {
                Change::Set(mut values) => {
                    values.truncate(limit);
                    fields.insert(name, values);
                }
                Change::Add(value) => {
                    let values = fields.entry(name).or_default();
                    if values.len() < limit {
                        values.push(value);
                    }
                }
                Change::Remove => {
                    fields.remove(&name);
                }
            }
        }
        for (number, total) in [("TRACKNUMBER", "TOTALTRACKS"), ("DISCNUMBER", "TOTALDISCS")] {
            if !fields.contains_key(number) {
                fields.remove(total);
            }
        }
        for (variant, of) in variants() {
            if fields.get(variant) != fields.get(of) {
                fields.remove(variant);
            }
        }
        collect(&fields)
    }
}

#[derive(Debug, Clone)]
enum Change {
    Set(Vec<String>),
    Add(String),
    Remove,
}

fn value_for(name: &str) -> BoxedStrategy<String> {
    const ANY: &str = "[^\0]{1,12}";
    match Kind::of(name) {
        Kind::Text if name == "GENRE" => ANY
            .prop_filter("not a reference to a genre", |value| {
                genre::names(value) == [value.as_str()]
            })
            .boxed(),
        Kind::Text => ANY.boxed(),
        Kind::Timestamp => timestamp().boxed(),
        Kind::Number | Kind::Total { .. } => NUMBER.boxed(),
        Kind::Gain => GAIN.boxed(),
        Kind::Peak => PEAK.boxed(),
    }
}

/// A writable fixture and the tags it is to be given.
fn case() -> impl Strategy<Value = (&'static str, Tags)> {
    prop::sample::select(&WRITABLE[..]).prop_flat_map(|name| {
        let original = Original::of(name);
        original
            .edits()
            .prop_map(move |edits| (name, original.edited(edits)))
    })
}

/// Like [`case`], but sometimes with an edit that a write refuses.
fn case_perhaps_refused() -> impl Strategy<Value = (&'static str, Tags)> {
    (case(), any::<bool>()).prop_map(|((name, tags), refused)| {
        let original = Original::of(name);
        let unwritable = original.unwritable.first().cloned();
        let picture = original.flac.then(|| "COVERART".to_owned());
        let comment = original
            .comments
            .contains("COMMENT")
            .then(|| "COMMENT".to_owned());
        match unwritable.or(picture).or(comment) {
            Some(field) if refused => {
                let mut fields = fields_of(&tags);
                fields.insert(field, vec!["one".to_owned(), "two".to_owned()]);
                (name, collect(&fields))
            }
            _ => (name, tags),
        }
    })
}

/// A copy of a fixture in a folder of its own.
struct Copy {
    _folder: tempfile::TempDir,
    path: PathBuf,
}

impl Copy {
    fn of(name: &str) -> Self {
        let folder = tempfile::tempdir().expect("the folder is made");
        let path = folder.path().join(name);
        fs_err::copy(fixture(name), &path).expect("the fixture is copied");
        Self {
            _folder: folder,
            path,
        }
    }

    fn write(&self, tags: &WritableTags) -> Result<Written, WriteError> {
        write(&self.path, stamp(&self.path), tags)
    }

    fn bytes(&self) -> Vec<u8> {
        fs_err::read(&self.path).expect("it is read")
    }
}

fn is_flac(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension == "flac")
}

/// A fixture as it was, a copy of it given `tags`, and what the write said it changed.
fn written(name: &str, tags: &Tags) -> (Vec<u8>, Copy, Box<[Normalization]>) {
    let writable = WritableTags::try_from(tags).expect("the tags are writable");
    let copy = Copy::of(name);
    let original = copy.bytes();
    let done = copy
        .write(&writable)
        .expect("a valid edit is written")
        .normalizations;
    (original, copy, done)
}

/// The length of the `ID3v2` tag, without a footer, that `bytes` start with.
fn tag_length(bytes: &[u8]) -> usize {
    match bytes {
        [b'I', b'D', b'3', _, _, _, a, b, c, d, ..] => {
            10 + [a, b, c, d]
                .iter()
                .fold(0, |length, &&byte| length * 128 + usize::from(byte))
        }
        _ => 0,
    }
}

/// A FLAC's metadata blocks as `(type, body)`, and its audio.
fn flac_parts(bytes: &[u8]) -> (Vec<(u8, &[u8])>, &[u8]) {
    let mut rest = bytes[tag_length(bytes)..]
        .strip_prefix(b"fLaC")
        .expect("a FLAC");
    let mut blocks = Vec::new();
    loop {
        let (&[kind, a, b, c], after) = rest.split_first_chunk().expect("a block header");
        let (body, after) = after.split_at(u32::from_be_bytes([0, a, b, c]) as usize);
        blocks.push((kind & 0x7F, body));
        rest = after;
        if kind & 0x80 != 0 {
            return (blocks, rest);
        }
    }
}

/// What an MP3 holds between its `ID3v2` tag and any APE or `ID3v1` tag.
fn mpeg_audio(bytes: &[u8]) -> &[u8] {
    let mut audio = &bytes[tag_length(bytes)..];
    if let Some((before, tag)) = audio.split_last_chunk::<128>()
        && tag.starts_with(b"TAG")
    {
        audio = before;
    }
    if let Some((_, footer)) = audio.split_last_chunk::<32>()
        && footer.starts_with(b"APETAGEX")
    {
        let word = |at: usize| u32::from_le_bytes(*footer[at..].first_chunk().expect("four bytes"));
        let header = if word(20) & 0x8000_0000 == 0 { 0 } else { 32 };
        audio = &audio[..audio.len() - word(12) as usize - header];
    }
    audio
}

/// A picture: what is said about it, as text, and its bytes.
type PictureSeen = (String, Box<[u8]>);

/// What `symphonia` sees outside aeri's fields, as text, and every picture.
fn outside_fields(bytes: &[u8]) -> (Vec<String>, Vec<PictureSeen>) {
    let stream = MediaSourceStream::new(
        Box::new(Cursor::new(bytes.to_vec())),
        MediaSourceStreamOptions::default(),
    );
    let mut reader = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .expect("it is probed");
    let container = reader.format_info().format;
    let flac = container == FORMAT_ID_FLAC;
    let mut metadata = reader.metadata();
    let Some(revision) = read::revision(container, &mut metadata) else {
        return (Vec::new(), Vec::new());
    };

    let mut tags = Vec::new();
    // Every Vorbis comment is a field.
    for tag in revision.media.tags.iter().filter(|_| !flac) {
        let id = match read::four_letter_id(&tag.raw.key) {
            "IPLS" => "TIPL",
            id => id,
        };
        let described = read::sub_field(tag, "DESCRIPTION").is_some_and(|text| !text.is_empty());
        let field = Origin::of(id) != Origin::Kept && (id != "TXXX" || described);
        // `ID3v2.4` has no place for these two.
        if !field && !matches!(id, "EQUA" | "RVAD") {
            tags.push(format!("{id} {:?} {:?}", tag.raw.value, tag.raw.sub_fields));
        }
    }
    tags.sort();
    let mut pictures: Vec<PictureSeen> = revision
        .media
        .visuals
        .iter()
        .map(|visual| {
            let about = format!(
                "{:?} {:?} {:?}",
                visual.media_type, visual.usage, visual.tags
            );
            (about, visual.data.clone())
        })
        .collect();
    pictures.sort();
    (tags, pictures)
}

/// Each `ID3v2` frame aeri does not read, as `lofty` parses it. As text, because `lofty` calls
/// some frames equal when only what identifies them is.
fn unread_frames(bytes: &[u8]) -> Vec<String> {
    let mpeg = MpegFile::read_from(&mut Cursor::new(bytes), check::parse_options(true))
        .expect("lofty parses it");
    let mut frames: Vec<String> = mpeg
        .id3v2()
        .into_iter()
        .flat_map(IntoIterator::into_iter)
        .filter(|frame| match frame {
            Frame::Text(_) | Frame::Timestamp(_) | Frame::Comment(_) => false,
            Frame::UserText(frame) => frame.description.is_empty(),
            _ => !matches!(frame.id_str(), "EQUA" | "RVAD"),
        })
        .map(|frame| format!("{frame:?}"))
        .collect();
    frames.sort();
    frames
}

/// A FLAC given `name` is refused, naming it, and is left as it was.
fn assert_a_flac_refuses(name: &str) {
    let copy = Copy::of("no-tags.flac");
    let original = copy.bytes();
    let tags: Tags = std::iter::once((field(name), Arc::<str>::from("x"))).collect();

    let error = copy
        .write(&WritableTags::try_from(&tags).expect("the tags keep every rule"))
        .expect_err("the field cannot be read back");

    assert!(
        matches!(&error, WriteError::ReadBack { field: named, .. } if *named == field(name)),
        "{error}"
    );
    assert!(copy.bytes() == original, "the file changed");
}

#[test]
fn a_flac_refuses_a_field_read_as_a_cover() {
    assert_a_flac_refuses("COVERART");
}

#[test]
fn a_flac_refuses_a_field_read_as_a_picture_block() {
    assert_a_flac_refuses("METADATA_BLOCK_PICTURE");
}

#[test]
fn a_flac_refuses_a_field_read_as_a_chapter() {
    assert_a_flac_refuses("CHAPTER001");
}

#[test]
fn a_flac_refuses_a_field_read_as_part_of_a_chapter() {
    assert_a_flac_refuses("CHAPTER001NAME");
}

proptest! {
    #[test]
    fn the_strategy_builds_only_writable_tags((name, tags) in case()) {
        let writable = WritableTags::try_from(&tags);

        prop_assert!(writable.is_ok(), "{}: {:?}", name, writable);
    }

    #[test]
    fn what_is_written_is_read_back((name, tags) in case()) {
        let (_, copy, done) = written(name, &tags);

        let writable = WritableTags::try_from(&tags).expect("the tags are writable");
        let mut expected = fields_of(writable.tags());
        for change in &done {
            // A dropped frame's field has the frame's id for a name.
            if let Normalization::FrameDropped { id } = change {
                expected.remove(&**id);
            }
        }
        let read = read_track(&copy.path).expect("it reads");
        prop_assert_eq!(read.track.tags, collect(&expected));
    }

    #[test]
    fn a_write_leaves_the_audio_as_it_was((name, tags) in case()) {
        let (original, copy, _) = written(name, &tags);

        let after = copy.bytes();
        if is_flac(name) {
            prop_assert_eq!(flac_parts(&after).1, flac_parts(&original).1);
        } else {
            prop_assert_eq!(&after[tag_length(&after)..], mpeg_audio(&original));
        }
    }

    #[test]
    fn a_write_leaves_everything_but_the_fields_as_it_was((name, tags) in case()) {
        let (original, copy, _) = written(name, &tags);

        let after = copy.bytes();
        prop_assert_eq!(outside_fields(&after), outside_fields(&original));
        if is_flac(name) {
            // All but `PADDING`, `VORBIS_COMMENT` and `PICTURE`.
            let others = |bytes| {
                let mut blocks = flac_parts(bytes).0;
                blocks.retain(|(kind, _)| !matches!(kind, 1 | 4 | 6));
                blocks
            };
            prop_assert_eq!(others(&after), others(&original));
        } else {
            prop_assert_eq!(unread_frames(&after), unread_frames(&original));
        }
    }

    #[test]
    fn a_second_write_of_the_same_tags_changes_nothing((name, tags) in case()) {
        let (_, copy, _) = written(name, &tags);
        let first = copy.bytes();
        let held = read_track(&copy.path).expect("it reads").track.tags;

        let again = copy
            .write(&WritableTags::try_from(&held).expect("what was written is writable"))
            .expect("it is written again");

        prop_assert_eq!(&*again.normalizations, []);
        prop_assert!(copy.bytes() == first, "{} changed", name);
    }

    #[test]
    fn check_says_what_write_does((name, tags) in case_perhaps_refused()) {
        let writable = WritableTags::try_from(&tags).expect("the tags are writable");
        let copy = Copy::of(name);

        let checked = check(&copy.path, stamp(&copy.path), &writable);
        let done = copy.write(&writable);

        match (checked, done) {
            (Ok(checked), Ok(done)) => prop_assert_eq!(checked, done.normalizations),
            (Err(checked), Err(done)) => {
                prop_assert_eq!(format!("{checked:?}"), format!("{done:?}"));
            }
            (checked, done) => prop_assert!(false, "check: {checked:?}, write: {done:?}"),
        }
    }
}

#[test]
fn every_fixture_that_can_be_written_keeps_its_audios_identity() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let directory = tempfile::tempdir().expect("a directory");
    let mut written = Vec::new();
    for entry in fs_err::read_dir(fixtures).expect("listed") {
        let from = entry.expect("an entry").path();
        let name = from.file_name().expect("a name").to_owned();
        let path = directory.path().join(&name);
        fs_err::copy(&from, &path).expect("copied");
        let Ok(before) = read_track(&path) else {
            continue;
        };
        let tags = tags(&[
            ("TITLE", "A new and rather longer title"),
            ("ARTIST", "Someone else"),
        ]);
        let tags = WritableTags::try_from(&tags).expect("writable tags");
        let stamp = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("stamped");
        if write(&path, stamp, &tags).is_err() {
            continue;
        }

        let after = read_track(&path).expect("reads");

        assert!(before.audio.is_some(), "{name:?}");
        assert_eq!(after.audio, before.audio, "{name:?}");
        written.push(name);
    }
    for tagged_at_the_end in [
        "mp3-v1-ape.mp3",
        "id3v1-only.mp3",
        "id3-v1-and-v2-disagree.mp3",
    ] {
        assert!(
            written.iter().any(|name| name == tagged_at_the_end),
            "{tagged_at_the_end} was not written: {written:?}"
        );
    }
}
