//! Formats and queries typed on the command line, and what is said when one is wrong.

use std::fmt::{self, Write as _};
use std::ops::Range;

use aeri_script::{Fallbacks, Format, ParseError, Query};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// How a track is shown when no `--format` is given. `title` falls back to the file name through
/// the default fallback table, so a track with no tags is still named.
pub(crate) const DEFAULT_FORMAT: &str = "[{artist} — ]{title}";

/// A format or query that did not parse, already laid out for the terminal. `main` prints it as
/// it is, without the `Error:` prefix that other failures get.
#[derive(Debug)]
pub(crate) struct Rejected(String);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

pub(crate) fn format(source: &str, fallbacks: &Fallbacks) -> Result<Format, Rejected> {
    Format::parse(source, fallbacks).map_err(|error| Rejected(caret(source, &error)))
}

/// The mistake a running aeri found in the bytes `span` of the format `source`.
pub(crate) fn rejected(source: &str, span: Range<usize>, why: &str) -> Rejected {
    Rejected(laid_out(source, span, why))
}

/// The order of a query that names none: by artist, then date, album, disc and track number, then title.
/// Digits compare as numbers, so track 2 comes before track 10.
const DEFAULT_SORT: &str =
    "sort:artist sort:date sort:album sort:discnumber sort:tracknumber sort:title";

/// Parses a query. One with no `sort:` gets [`DEFAULT_SORT`] added, so that a result is always in
/// an order a person can read, and the stored query of an autoplaylist says which.
pub(crate) fn query(source: &str, fallbacks: &Fallbacks) -> Result<Query, Rejected> {
    let parse = |text: &str| Query::parse(text, fallbacks);
    let query = parse(source).map_err(|error| Rejected(caret(source, &error)))?;
    if query.is_sorted() {
        return Ok(query);
    }
    let sorted = format!("{source} {DEFAULT_SORT}");
    parse(&sorted).map_err(|error| Rejected(caret(&sorted, &error)))
}

/// The error, then the line of `source` it is in, with a run of carets under its span:
///
/// ```text
/// error: unknown function `shout`
///   {shout(artist)}
///    ^^^^^
/// ```
///
/// The carets are placed by display width (Unicode Standard Annex 11): a wide character, such as
/// Chinese, Japanese or Korean text, takes two columns, and a combining mark none. A span that is
/// empty, or that is at the end of the source, gets one caret.
fn laid_out(source: &str, span: Range<usize>, why: &str) -> String {
    let start = source.floor_char_boundary(span.start);
    let end = source.floor_char_boundary(span.end).max(start);
    let line_start = source[..start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = source[start..]
        .find('\n')
        .map_or(source.len(), |at| start + at);
    let line = &source[line_start..line_end];
    let marked_end = end.min(line_end);

    // A tab before the span is copied, so it moves the carets as it moves the text; any other
    // character is as many spaces as columns it takes.
    let indent: String = source[line_start..start]
        .chars()
        .map(|c| {
            if c == '\t' {
                "\t".to_owned()
            } else {
                " ".repeat(c.width().unwrap_or(0))
            }
        })
        .collect();
    let width = source[start..marked_end].width().max(1);

    let mut text = format!("error: {why}\n");
    // Writing to a String cannot fail.
    writeln!(text, "  {line}").ok();
    write!(text, "  {indent}{}", "^".repeat(width)).ok();
    text
}

fn caret(source: &str, error: &ParseError) -> String {
    laid_out(source, error.span.clone(), &error.kind.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(source: &str) -> String {
        format_error(source).expect_err("the format is wrong").0
    }

    fn format_error(source: &str) -> Result<Format, Rejected> {
        format(source, &Fallbacks::default())
    }

    #[test]
    fn the_carets_sit_under_the_name_of_an_unknown_function() {
        assert_eq!(
            rejected("{shout(artist)}"),
            "error: unknown function `shout`\n  {shout(artist)}\n   ^^^^^"
        );
    }

    #[test]
    fn a_character_of_several_bytes_before_the_span_moves_the_carets_by_one() {
        let text = rejected("é — {shout(artist)}");

        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1], "  é — {shout(artist)}");
        assert_eq!(lines[2], "       ^^^^^");
    }

    #[test]
    fn a_wide_character_before_the_span_moves_the_carets_by_two_columns() {
        let text = rejected("日本 {shout(artist)}");

        assert_eq!(text.lines().nth(2), Some("        ^^^^^"));
    }

    #[test]
    fn a_combining_mark_takes_no_column() {
        let text = rejected("e\u{301} {shout(artist)}");

        assert_eq!(text.lines().nth(2), Some("     ^^^^^"));
    }

    #[test]
    fn a_wide_character_in_the_span_is_underlined_by_two_carets() {
        let text = rejected("{日(artist)}");

        assert_eq!(text.lines().nth(2), Some("   ^^"));
    }

    #[test]
    fn a_span_of_several_bytes_is_underlined_by_characters() {
        let text = rejected("{é(artist)}");

        assert_eq!(text.lines().nth(2), Some("   ^"));
    }

    #[test]
    fn an_error_at_the_end_of_the_source_gets_one_caret() {
        let text = rejected("{artist");

        assert!(
            text.lines()
                .nth(2)
                .is_some_and(|marks| marks.ends_with('^'))
        );
        assert_eq!(
            text.lines().nth(2).map(|marks| marks.matches('^').count()),
            Some(1)
        );
    }

    #[test]
    fn only_the_line_the_error_is_on_is_shown() {
        let text = rejected("{title}\n{shout(artist)}\n{album}");

        assert_eq!(
            text,
            "error: unknown function `shout`\n  {shout(artist)}\n   ^^^^^"
        );
    }

    #[test]
    fn a_tab_before_the_span_is_copied_so_the_carets_stay_under_it() {
        let text = rejected("\t{shout(artist)}");

        assert_eq!(text.lines().nth(2), Some("  \t ^^^^^"));
    }

    #[test]
    fn a_query_is_laid_out_the_same_way() {
        let error = query("artist:x (", &Fallbacks::default()).expect_err("it is wrong");

        assert!(error.0.starts_with("error: "), "{error}");
        assert!(error.0.lines().nth(1) == Some("  artist:x ("), "{error}");
        assert!(
            error
                .0
                .lines()
                .nth(2)
                .is_some_and(|marks| marks.contains('^'))
        );
    }

    #[test]
    fn a_query_with_no_sort_is_given_the_default_and_one_with_a_sort_is_left_alone() {
        let table = Fallbacks::default();

        let plain = query("artist:x", &table).expect("it parses");
        let own = query("artist:x sort:-date", &table).expect("it parses");

        assert_eq!(plain.source(), format!("artist:x {DEFAULT_SORT}"));
        assert_eq!(own.source(), "artist:x sort:-date");
    }

    #[test]
    fn the_default_sort_parses_after_any_query_that_parses() {
        let table = Fallbacks::default();

        for source in ["", "limit:5", "a OR b", "-(a b) limit:2", "\"x y\""] {
            assert!(query(source, &table).is_ok(), "{source}");
        }
    }

    #[test]
    fn the_default_format_parses_and_names_a_track_with_no_tags_by_its_file() {
        let format = format_error(DEFAULT_FORMAT).expect("it parses");
        let track = aeri_core::Track::new(aeri_core::Source::File("/m/a.flac".into()));

        let table = Fallbacks::defaults();
        let named = Format::parse(DEFAULT_FORMAT, &table).expect("it parses");

        assert_eq!(named.render(&track), "a");
        drop(format);
    }
}
