//! Formats and queries typed on the command line, and what is said when one is wrong.

use std::fmt::{self, Write as _};

use aeri_script::{Fallbacks, Format, ParseError, Query};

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

pub(crate) fn query(source: &str, fallbacks: &Fallbacks) -> Result<Query, Rejected> {
    Query::parse(source, fallbacks).map_err(|error| Rejected(caret(source, &error)))
}

/// The error, then the line of `source` it is in, with a run of carets under its span:
///
/// ```text
/// error: unknown function `shout`
///   {shout(artist)}
///    ^^^^^
/// ```
///
/// The carets count characters, so a wide or combining character before the span shifts them.
/// A span that is empty, or that is at the end of the source, gets one caret.
fn caret(source: &str, error: &ParseError) -> String {
    let start = source.floor_char_boundary(error.span.start);
    let end = source.floor_char_boundary(error.span.end).max(start);
    let line_start = source[..start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = source[start..]
        .find('\n')
        .map_or(source.len(), |at| start + at);
    let line = &source[line_start..line_end];
    let marked_end = end.min(line_end);

    // Whitespace before the span is copied, so a tab moves the carets as it moves the text.
    let indent: String = source[line_start..start]
        .chars()
        .map(|c| if c == '\t' { '\t' } else { ' ' })
        .collect();
    let width = source[start..marked_end].chars().count().max(1);

    let mut text = format!("error: {}\n", error.kind);
    // Writing to a String cannot fail.
    writeln!(text, "  {line}").ok();
    write!(text, "  {indent}{}", "^".repeat(width)).ok();
    text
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
    fn the_default_format_parses_and_names_a_track_with_no_tags_by_its_file() {
        let format = format_error(DEFAULT_FORMAT).expect("it parses");
        let track = aeri_core::Track::new(aeri_core::Source::File("/m/a.flac".into()));

        let table = Fallbacks::defaults();
        let named = Format::parse(DEFAULT_FORMAT, &table).expect("it parses");

        assert_eq!(named.render(&track), "a");
        drop(format);
    }
}
