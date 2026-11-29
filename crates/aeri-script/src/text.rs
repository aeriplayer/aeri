//! The text and number helpers behind the functions: pure, and unable to fail.

use std::iter;

/// The prefixes `strip_prefix` and `swap_prefix` use when a call names none.
pub(crate) const DEFAULT_PREFIXES: [&str; 2] = ["A", "The"];

/// The integer `text` begins with, after any white space: `1995-03-01` is 1995 and `-3 dB` is -3.
/// A run of digits too long for an `i64` saturates.
pub(crate) fn leading_integer(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let (negative, unsigned) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    let end = unsigned
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(unsigned.len());
    let digits = unsigned.get(..end).filter(|digits| !digits.is_empty())?;
    Some(match (digits.parse::<i64>(), negative) {
        (Ok(number), false) => number,
        (Ok(number), true) => -number,
        (Err(_), false) => i64::MAX,
        (Err(_), true) => i64::MIN,
    })
}

/// Whether `c` is an apostrophe, which stays inside a word when letters are on both sides.
const fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}')
}

/// `text` cut into alternating runs, each marked as a word or not, that together are all of it.
/// A word is a run of letters and digits, so `Spider-Man` and `AC/DC` are two words each. An
/// apostrophe with a letter or digit on both sides belongs to the word, so `don't` is one.
fn segments(text: &str) -> Vec<(bool, &str)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut current: Option<bool> = None;
    for (index, &(at, c)) in chars.iter().enumerate() {
        let inside = c.is_alphanumeric()
            || (is_apostrophe(c)
                && index > 0
                && chars[index - 1].1.is_alphanumeric()
                && chars
                    .get(index + 1)
                    .is_some_and(|next| next.1.is_alphanumeric()));
        if current != Some(inside) {
            if let Some(word) = current {
                out.push((word, &text[start..at]));
            }
            start = at;
            current = Some(inside);
        }
    }
    if let Some(word) = current {
        out.push((word, &text[start..]));
    }
    out
}

/// The first letter of each word upper case and every other letter lower case, so `spider-man`
/// is `Spider-Man` and `DON'T` is `Don't`. What is between words is left as it is.
pub(crate) fn caps(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (word, run) in segments(text) {
        if !word {
            out.push_str(run);
            continue;
        }
        for (index, character) in run.char_indices() {
            if index == 0 {
                out.extend(character.to_uppercase());
            } else {
                out.extend(character.to_lowercase());
            }
        }
    }
    out
}

/// The first letter of each word, and the whole number of a word that starts with a digit, so
/// `Dream Theater` is `DT`, `Blink 182` is `B182` and `AC/DC` is `AD`.
pub(crate) fn abbr(text: &str) -> String {
    let mut out = String::new();
    for (_, run) in segments(text).into_iter().filter(|(word, _)| *word) {
        let number: String = run.chars().take_while(|c| c.is_numeric()).collect();
        if number.is_empty() {
            out.extend(run.chars().take(1));
        } else {
            out.push_str(&number);
        }
    }
    out
}

/// `text` split into its first word and what follows, when the first word is one of `prefixes`
/// (ignoring case and accents, as `eq` does) and something follows.
pub(crate) fn split_prefix<'t>(
    text: &'t str,
    prefixes: &[impl AsRef<str>],
) -> Option<(&'t str, &'t str)> {
    let (word, rest) = text.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    let key = aeri_core::fold(word);
    prefixes
        .iter()
        .any(|prefix| aeri_core::fold(prefix.as_ref()) == key)
        .then_some((word, rest))
}

/// The first `count` characters of `text`.
pub(crate) fn left(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// The last `count` characters of `text`.
pub(crate) fn right(text: &str, count: usize) -> String {
    let skip = text.chars().count().saturating_sub(count);
    text.chars().skip(skip).collect()
}

/// Which end of the text the padding goes on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Side {
    /// Padding after the text, so the text is at the left.
    After,
    /// Padding before the text.
    Before,
}

/// `text` with `fill` added to `side` until it is `width` characters, or `text` itself when it is
/// already that long.
pub(crate) fn pad(text: &str, width: usize, fill: char, side: Side) -> String {
    let missing = width.saturating_sub(text.chars().count());
    let padding = iter::repeat_n(fill, missing);
    match side {
        Side::After => text.chars().chain(padding).collect(),
        Side::Before => padding.chain(text.chars()).collect(),
    }
}

/// A date, `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Date {
    pub(crate) year: i64,
    pub(crate) month: Option<i64>,
    pub(crate) day: Option<i64>,
}

/// The date `text` begins with. A time after it, set off by `T` or a space, is ignored. Months are
/// 1 to 12 and days 1 to 31, and a day is not checked against its month.
pub(crate) fn date(text: &str) -> Option<Date> {
    let date = text.split([' ', 'T']).next().unwrap_or_default();
    let mut parts = date.split('-');
    let year = number_of(parts.next()?, 4, 0..=9_999)?;
    let month = match parts.next() {
        None => None,
        Some(part) => Some(number_of(part, 2, 1..=12)?),
    };
    let day = match parts.next() {
        None => None,
        Some(part) => Some(number_of(part, 2, 1..=31)?),
    };
    if parts.next().is_some() {
        return None;
    }
    Some(Date { year, month, day })
}

/// `part`, which must be `width` ASCII digits, as a number within `range`.
fn number_of(part: &str, width: usize, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
    if part.len() != width || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse().ok().filter(|number| range.contains(number))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_leading_integer_is_read_from_the_start() {
        let cases = [
            ("1995-03-01", Some(1995)),
            ("3/12", Some(3)),
            ("  42 apples", Some(42)),
            ("-3 dB", Some(-3)),
            ("007", Some(7)),
            ("0", Some(0)),
            ("", None),
            ("-", None),
            ("x1", None),
            ("--1", None),
            ("+1", None),
            ("٣", None),
            ("99999999999999999999", Some(i64::MAX)),
            ("-99999999999999999999", Some(i64::MIN)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775807", Some(i64::MAX)),
        ];

        for (text, expected) in cases {
            assert_eq!(leading_integer(text), expected, "{text:?}");
        }
    }

    #[test]
    fn an_apostrophe_belongs_to_a_word_only_between_two_letters_or_digits() {
        assert_eq!(
            segments("rock' n'roll 'x"),
            [
                (true, "rock"),
                (false, "' "),
                (true, "n'roll"),
                (false, " '"),
                (true, "x")
            ]
        );
        assert_eq!(segments(""), []);
    }

    #[test]
    fn caps_capitalises_each_word_and_lowers_the_rest() {
        let cases = [
            ("dream theater", "Dream Theater"),
            ("DREAM THEATER", "Dream Theater"),
            ("o'neil", "O'neil"),
            ("DON'T STOP", "Don't Stop"),
            ("spider-man", "Spider-Man"),
            ("rock_n_roll", "Rock_N_Roll"),
            ("it\u{2019}s", "It\u{2019}s"),
            ("'quoted' 'x", "'Quoted' 'X"),
            ("3RD", "3rd"),
            ("  two  spaces ", "  Two  Spaces "),
            ("ǆ", "Ǆ"),
            ("éCOLE", "École"),
            ("", ""),
            ("a\tb\nc", "A\tB\nC"),
        ];

        for (text, expected) in cases {
            assert_eq!(caps(text), expected, "{text:?}");
        }
    }

    #[test]
    fn abbr_takes_the_first_letter_of_each_word() {
        let cases = [
            ("Dream Theater", "DT"),
            ("Blink 182", "B182"),
            ("Mötley Crüe", "MC"),
            ("Simon & Garfunkel", "SG"),
            ("  spaced   out ", "so"),
            ("", ""),
            ("& - ?", ""),
            ("東京 事変", "東事"),
            ("Spider-Man", "SM"),
            ("AC/DC", "AD"),
            ("R.E.M.", "REM"),
            ("Don't Stop", "DS"),
            ("3rd Eye", "3E"),
            (
                "This is a Long Title (12-inch version) [needs tags]",
                "TiaLT12ivnt",
            ),
        ];

        for (text, expected) in cases {
            assert_eq!(abbr(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_prefix_is_found_as_the_first_word_when_something_follows() {
        let defaults = DEFAULT_PREFIXES;

        assert_eq!(split_prefix("The Wall", &defaults), Some(("The", "Wall")));
        assert_eq!(split_prefix("a  day", &defaults), Some(("a", "day")));
        assert_eq!(split_prefix("THE wall", &defaults), Some(("THE", "wall")));
        assert_eq!(split_prefix("Theatre Royal", &defaults), None);
        assert_eq!(split_prefix("The", &defaults), None);
        assert_eq!(split_prefix("The ", &defaults), None);
        assert_eq!(split_prefix("Wall The", &defaults), None);
        assert_eq!(split_prefix("", &defaults), None);
        assert_eq!(
            split_prefix("Los Angeles", &["los"]),
            Some(("Los", "Angeles"))
        );
        assert_eq!(split_prefix("Él Hombre", &["el"]), Some(("Él", "Hombre")));
        assert_eq!(split_prefix("The Wall", &["Die"; 0]), None);
    }

    #[test]
    fn left_and_right_count_characters() {
        assert_eq!(left("héllo", 2), "hé");
        assert_eq!(right("héllo", 3), "llo");
        assert_eq!(left("abc", 0), "");
        assert_eq!(right("abc", 0), "");
        assert_eq!(left("abc", 10), "abc");
        assert_eq!(right("abc", 10), "abc");
        assert_eq!(left("", 3), "");
        assert_eq!(right("", 3), "");
        assert_eq!(left("abc", usize::MAX), "abc");
        assert_eq!(right("abc", usize::MAX), "abc");
        assert_eq!(left("e\u{301}x", 1), "e");
        assert_eq!(right("e\u{301}x", 2), "\u{301}x");
    }

    #[test]
    fn padding_goes_on_the_side_asked_and_never_shortens() {
        assert_eq!(pad("ab", 5, '.', Side::After), "ab...");
        assert_eq!(pad("ab", 5, '.', Side::Before), "...ab");
        assert_eq!(pad("abc", 3, '.', Side::After), "abc");
        assert_eq!(pad("abcd", 2, '.', Side::Before), "abcd");
        assert_eq!(pad("", 2, 'é', Side::After), "éé");
        assert_eq!(pad("é", 3, ' ', Side::Before), "  é");
    }

    #[test]
    fn a_date_has_a_year_and_perhaps_a_month_and_a_day() {
        let date_of = |year, month, day| Some(Date { year, month, day });

        assert_eq!(date("1995"), date_of(1995, None, None));
        assert_eq!(date("1995-03"), date_of(1995, Some(3), None));
        assert_eq!(date("1995-03-01"), date_of(1995, Some(3), Some(1)));
        assert_eq!(date("1995-03-01T12:30:00"), date_of(1995, Some(3), Some(1)));
        assert_eq!(date("1995-03-01 12:30"), date_of(1995, Some(3), Some(1)));
        assert_eq!(date("0000"), date_of(0, None, None));
        assert_eq!(date("2000-12-31"), date_of(2000, Some(12), Some(31)));
    }

    #[test]
    fn text_that_is_not_a_date_has_none() {
        for text in [
            "",
            "95",
            "19955",
            "1995-3",
            "1995-3-1",
            "1995-00",
            "1995-13",
            "1995-03-00",
            "1995-03-32",
            "1995-03-01-02",
            "1995/03/01",
            "abcd",
            "1995-",
            "-1995",
            " 1995",
            "T",
            "٣٣٣٣",
            "1995-0a",
        ] {
            assert_eq!(date(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_time_after_a_space_is_ignored_even_when_empty() {
        assert_eq!(date("1995 ").map(|found| found.year), Some(1995));
    }

    proptest! {
        #[test]
        fn leading_integer_never_panics(text in "\\PC{0,24}") {
            let _ = leading_integer(&text);
        }

        #[test]
        fn a_printed_integer_is_read_back(number in any::<i64>(), rest in "[^0-9]{0,4}") {
            prop_assert_eq!(leading_integer(&format!("{number}{rest}")), Some(number));
        }

        #[test]
        fn caps_keeps_the_number_of_words(text in "\\PC{0,24}") {
            prop_assert_eq!(
                caps(&text).split_whitespace().count(),
                text.split_whitespace().count()
            );
        }

        #[test]
        fn left_then_right_gives_the_text_back(text in "\\PC{0,24}", cut in 0usize..30) {
            let total = text.chars().count();
            let cut = cut.min(total);

            prop_assert_eq!(left(&text, cut) + &right(&text, total - cut), text);
        }

        #[test]
        fn padding_reaches_the_width_and_keeps_the_text(
            text in "\\PC{0,12}",
            width in 0usize..24,
            fill in any::<char>(),
        ) {
            let total = text.chars().count();
            for side in [Side::After, Side::Before] {
                let padded = pad(&text, width, fill, side);

                prop_assert_eq!(padded.chars().count(), total.max(width));
                prop_assert!(padded.contains(text.as_str()));
            }
        }

        #[test]
        fn no_date_helper_panics(text in "\\PC{0,16}") {
            let _ = date(&text);
            let _ = abbr(&text);
            let _ = split_prefix(&text, &DEFAULT_PREFIXES);
        }
    }
}
