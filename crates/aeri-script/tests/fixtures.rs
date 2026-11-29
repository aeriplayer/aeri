//! The fixture formats, through the public interface only.

#[cfg(test)]
mod tests {
    use aeri_script::{Format, ParseErrorKind};

    fn fixture(contents: &str) -> &str {
        contents.strip_suffix('\n').unwrap_or(contents)
    }

    macro_rules! valid {
        ($($name:ident => $file:literal),+ $(,)?) => {
            $(
                #[test]
                fn $name() {
                    let source = fixture(include_str!(concat!("fixtures/", $file)));
                    let format: Format = source.parse().expect("the fixture parses");

                    let again: Format =
                        format.to_string().parse().expect("its canonical text parses");

                    assert_eq!(again, format);
                }
            )+
        };
    }

    valid! {
        columns_parse => "columns.format",
        track_lines_parse => "track-line.format",
        nested_sections_parse => "nested-sections.format",
        escapes_parse => "escapes.format",
        quoted_names_and_numbers_parse => "quoted-and-numbers.format",
        unicode_parses => "unicode.format",
        functions_parse => "functions.format",
    }

    fn kind(contents: &str) -> ParseErrorKind {
        fixture(contents)
            .parse::<Format>()
            .expect_err("the fixture does not parse")
            .kind
    }

    #[test]
    fn an_unclosed_section_is_reported() {
        assert_eq!(
            kind(include_str!("fixtures/invalid-unclosed-section.format")),
            ParseErrorKind::UnclosedSection
        );
    }

    #[test]
    fn an_unknown_function_is_named() {
        assert_eq!(
            kind(include_str!("fixtures/invalid-function.format")),
            ParseErrorKind::UnknownFunction("shout".into())
        );
    }

    #[test]
    fn a_call_with_the_wrong_number_of_arguments_is_reported() {
        assert_eq!(
            kind(include_str!("fixtures/invalid-arity.format")),
            ParseErrorKind::Arity {
                function: "left",
                min: 2,
                max: Some(2),
                found: 1
            }
        );
    }

    #[test]
    fn a_section_that_could_never_be_hidden_is_refused() {
        assert_eq!(
            kind(include_str!(
                "fixtures/invalid-section-without-expression.format"
            )),
            ParseErrorKind::SectionWithoutExpression
        );
    }

    #[test]
    fn a_missing_alternative_is_reported() {
        assert_eq!(
            kind(include_str!("fixtures/invalid-missing-alternative.format")),
            ParseErrorKind::Expected("a field, a string or a number")
        );
    }

    #[test]
    fn the_canonical_text_of_the_escapes_fixture_is_the_fixture() {
        let source = fixture(include_str!("fixtures/escapes.format"));

        assert_eq!(
            source.parse::<Format>().expect("it parses").to_string(),
            source
        );
    }
}
