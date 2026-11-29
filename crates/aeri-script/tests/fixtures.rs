//! The fixture formats, through the public interface only.

#[cfg(test)]
mod tests {
    use aeri_script::{Fallbacks, Format, ParseErrorKind, Query};

    fn fixture(contents: &str) -> &str {
        contents.strip_suffix('\n').unwrap_or(contents)
    }

    macro_rules! valid {
        ($($name:ident => $file:literal),+ $(,)?) => {
            $(
                #[test]
                fn $name() {
                    let source = fixture(include_str!(concat!("fixtures/", $file)));
                    let format: Format = Format::parse(source, &Fallbacks::default()).expect("the fixture parses");

                    let again = Format::parse(&format.to_string(), &Fallbacks::default())
                        .expect("its canonical text parses");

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

    macro_rules! valid_queries {
        ($($name:ident => $file:literal),+ $(,)?) => {
            $(
                #[test]
                fn $name() {
                    let source = fixture(include_str!(concat!("fixtures/", $file)));
                    let query: Query = Query::parse(source, &Fallbacks::default()).expect("the fixture parses");

                    let again = Query::parse(&query.to_string(), &Fallbacks::default())
                        .expect("its canonical text parses");

                    assert_eq!(again, query);
                    assert_eq!(query.source(), source);
                }
            )+
        };
    }

    valid_queries! {
        a_search_box_query_parses => "search-box.query",
        a_grouped_query_parses => "grouped.query",
        a_query_with_braced_keys_parses => "braces.query",
        a_query_in_other_letters_parses => "unicode.query",
    }

    #[test]
    fn a_directive_in_a_group_is_refused() {
        let error = Query::parse(
            fixture(include_str!("fixtures/invalid-directive-in-group.query")),
            &Fallbacks::default(),
        )
        .expect_err("the fixture does not parse");

        assert_eq!(error.kind, ParseErrorKind::DirectiveNotAllowed);
    }

    #[test]
    fn an_unclosed_group_is_reported() {
        let error = Query::parse(
            fixture(include_str!("fixtures/invalid-unclosed-group.query")),
            &Fallbacks::default(),
        )
        .expect_err("the fixture does not parse");

        assert_eq!(error.kind, ParseErrorKind::UnclosedParenthesis);
    }

    fn kind(contents: &str) -> ParseErrorKind {
        Format::parse(fixture(contents), &Fallbacks::default())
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
            Format::parse(source, &Fallbacks::default())
                .expect("it parses")
                .to_string(),
            source
        );
    }
}
