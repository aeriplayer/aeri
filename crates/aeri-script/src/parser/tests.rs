use aeri_core::FieldName;
use proptest::prelude::*;

use super::*;
use crate::fallbacks::Fallbacks;
use crate::format::Format;
use crate::function::Function;
use crate::tree::Property;

/// Parses with the empty fallback table.
fn parse(source: &str) -> Result<Box<[Node]>, ParseError> {
    super::parse(source, &Fallbacks::default())
}

fn nodes(source: &str) -> Vec<Node> {
    parse(source).expect("the format parses").into_vec()
}

fn error(source: &str) -> ParseError {
    parse(source).expect_err("the format does not parse")
}

fn text(content: &str) -> Node {
    Node::Text(content.into())
}

fn tag(name: &str) -> Expr {
    Expr::Field(Field::Tag(FieldName::from(name)))
}

fn property(property: Property) -> Expr {
    Expr::Field(Field::Property(property))
}

fn section(inside: Vec<Node>) -> Node {
    Node::Section(inside.into_boxed_slice())
}

fn or(terms: Vec<Expr>) -> Expr {
    Expr::Or(terms.into_boxed_slice())
}

#[test]
fn text_without_delimiters_is_one_piece_of_text() {
    assert_eq!(nodes("a plain — title"), [text("a plain — title")]);
    assert_eq!(nodes(""), []);
}

#[test]
fn a_field_is_a_tag_named_in_upper_case() {
    assert_eq!(nodes("{title}"), [Node::Expr(tag("TITLE"))]);
    assert_eq!(nodes("{Album_Artist2}"), [Node::Expr(tag("ALBUM_ARTIST2"))]);
    assert_eq!(nodes("{_x}"), [Node::Expr(tag("_X"))]);
}

#[test]
fn a_property_is_recognized_whatever_its_case() {
    assert_eq!(
        nodes("{Length}{LENGTH_SECONDS}{path}"),
        [
            Node::Expr(property(Property::Length)),
            Node::Expr(property(Property::LengthSeconds)),
            Node::Expr(property(Property::Path)),
        ]
    );
}

#[test]
fn every_property_resolves_by_its_own_name() {
    for property in Property::ALL {
        assert_eq!(
            nodes(&format!("{{{}}}", property.name())),
            [Node::Expr(Expr::Field(Field::Property(property)))]
        );
    }
}

#[test]
fn spaces_inside_braces_do_not_matter_and_outside_are_text() {
    assert_eq!(nodes("{ title }"), nodes("{title}"));
    assert_eq!(nodes("{\n title\t?? \n album}"), nodes("{title??album}"));
    assert_eq!(
        nodes(" a {x}  b "),
        [text(" a "), Node::Expr(tag("X")), text("  b ")]
    );
}

#[test]
fn alternatives_chain_in_order() {
    assert_eq!(
        nodes("{title ?? filename ?? \"none\"}"),
        [Node::Expr(or(vec![
            tag("TITLE"),
            property(Property::Filename),
            Expr::Text("none".into()),
        ]))]
    );
}

#[test]
fn strings_hold_any_character_and_two_escapes() {
    assert_eq!(
        nodes(r#"{"a {b} [c] \" \\ é"}"#),
        [Node::Expr(Expr::Text(r#"a {b} [c] " \ é"#.into()))]
    );
    assert_eq!(nodes(r#"{""}"#), [Node::Expr(Expr::Text("".into()))]);
}

#[test]
fn numbers_may_be_negative() {
    assert_eq!(nodes("{42}"), [Node::Expr(Expr::Number(42))]);
    assert_eq!(nodes("{-7}"), [Node::Expr(Expr::Number(-7))]);
    assert_eq!(nodes("{007}"), [Node::Expr(Expr::Number(7))]);
    assert_eq!(
        nodes("{9223372036854775807}"),
        [Node::Expr(Expr::Number(i64::MAX))]
    );
    assert_eq!(
        nodes("{-9223372036854775808}"),
        [Node::Expr(Expr::Number(i64::MIN))]
    );
}

#[test]
fn backticks_quote_a_name_and_double_to_hold_one() {
    assert_eq!(
        nodes("{`musicbrainz album id`}"),
        [Node::Expr(tag("MUSICBRAINZ ALBUM ID"))]
    );
    assert_eq!(nodes("{`a``b`}"), [Node::Expr(tag("A`B"))]);
    assert_eq!(nodes("{`été`}"), [Node::Expr(tag("éTé"))]);
}

#[test]
fn a_quoted_name_resolves_like_a_bare_one() {
    assert_eq!(nodes("{`PATH`}"), nodes("{path}"));
    assert_eq!(nodes("{`title`}"), nodes("{title}"));
}

#[test]
fn escaped_delimiters_are_literal_and_join_the_text_around_them() {
    assert_eq!(nodes(r"a\{b\}c\[d\]e\\f"), [text(r"a{b}c[d]e\f")]);
    assert_eq!(
        nodes(r"\{{x}\}"),
        [text("{"), Node::Expr(tag("X")), text("}")]
    );
    assert_eq!(
        nodes(r"[\[{x}\]]"),
        [section(vec![text("["), Node::Expr(tag("X")), text("]")])]
    );
}

#[test]
fn a_section_holds_text_and_expressions() {
    assert_eq!(
        nodes("[{artist} — ]{title}"),
        [
            section(vec![Node::Expr(tag("ARTIST")), text(" — ")]),
            Node::Expr(tag("TITLE")),
        ]
    );
}

#[test]
fn sections_nest_and_close_together() {
    assert_eq!(
        nodes("[{a}[ ({b})]]"),
        [section(vec![
            Node::Expr(tag("A")),
            section(vec![text(" ("), Node::Expr(tag("B")), text(")")]),
        ])]
    );
}

#[test]
fn inside_a_section_brackets_always_nest() {
    assert_eq!(
        nodes("[{a}[[{b}]{c}]]"),
        [section(vec![
            Node::Expr(tag("A")),
            section(vec![
                section(vec![Node::Expr(tag("B"))]),
                Node::Expr(tag("C")),
            ]),
        ])]
    );
}

#[test]
fn a_literal_bracket_inside_a_section_is_written_as_a_string() {
    assert_eq!(
        nodes(r#"[{artist}{"]"}]"#),
        [section(vec![
            Node::Expr(tag("ARTIST")),
            Node::Expr(Expr::Text("]".into())),
        ])]
    );
}

#[test]
fn several_sections_in_a_row_stay_separate() {
    assert_eq!(
        nodes("[{a}][{b}]"),
        [
            section(vec![Node::Expr(tag("A"))]),
            section(vec![Node::Expr(tag("B"))]),
        ]
    );
}

#[test]
fn an_error_names_the_bytes_it_is_about() {
    use ParseErrorKind::*;
    let cases: [(&str, Range<usize>, ParseErrorKind); 57] = [
        ("a {b", 2..3, UnclosedBrace),
        ("{a ??", 0..1, UnclosedBrace),
        ("{", 0..1, UnclosedBrace),
        ("a }", 2..3, UnmatchedCloseBrace),
        ("[{a}", 0..1, UnclosedSection),
        ("[{a}[{b}", 4..5, UnclosedSection),
        ("]", 0..1, UnmatchedCloseBracket),
        ("[{a}]]]", 5..6, UnmatchedCloseBracket),
        ("a]]", 1..2, UnmatchedCloseBracket),
        ("a}}", 1..2, UnmatchedCloseBrace),
        ("[[a", 1..2, UnclosedSection),
        ("[[a]]", 1..4, SectionWithoutExpression),
        ("[[{a}]]", 0..7, SectionWithoutExpression),
        ("{{a}}", 1..2, Expected("a field, a string or a number")),
        (r"a\b", 1..3, InvalidTextEscape),
        (r"é\é", 2..5, InvalidTextEscape),
        (r"[{a}\ ]", 4..6, InvalidTextEscape),
        (r"a\", 1..2, InvalidTextEscape),
        ("é]", 2..3, UnmatchedCloseBracket),
        ("[]", 0..2, SectionWithoutExpression),
        ("a[ text ]b", 1..9, SectionWithoutExpression),
        ("x[ [{a}] ]", 1..10, SectionWithoutExpression),
        ("{}", 0..2, EmptyExpression),
        ("a{  \n }", 1..7, EmptyExpression),
        ("{a b}", 3..4, Expected("`}` or `??`")),
        ("{a ? b}", 3..4, Expected("`}` or `??`")),
        ("{a ?? }", 6..7, Expected("a field, a string or a number")),
        ("{?}", 1..2, Expected("a field, a string or a number")),
        ("{é}", 1..3, Expected("a field, a string or a number")),
        ("{12abc}", 3..4, Expected("`}` or `??`")),
        ("{\"abc", 1..2, UnclosedString),
        ("{\"abc\\", 1..2, UnclosedString),
        ("{\"a\\n\"}", 3..5, InvalidEscape('n')),
        ("{\"é\\é\"}", 4..7, InvalidEscape('é')),
        ("{`abc", 1..2, UnclosedBacktick),
        ("{``}", 1..3, EmptyFieldName),
        ("{99999999999999999999}", 1..21, NumberTooLarge),
        ("{-9223372036854775809}", 1..21, NumberTooLarge),
        ("{shout(title)}", 1..6, UnknownFunction("shout".into())),
        ("{rawr(title)}", 1..5, UnknownFunction("rawr".into())),
        ("{upper()}", 1..8, arity("upper", 1, Some(1), 0)),
        ("{upper(a, b)}", 1..12, arity("upper", 1, Some(1), 2)),
        ("{if(a)}", 1..6, arity("if", 2, Some(3), 1)),
        ("{if(a, b, c, d)}", 1..15, arity("if", 2, Some(3), 4)),
        ("{and()}", 1..6, arity("and", 1, None, 0)),
        ("{x ?? left(a)}", 6..13, arity("left", 2, Some(2), 1)),
        ("{upper(a b)}", 9..10, Expected("`,`, `)` or `??`")),
        ("{upper(a}", 8..9, Expected("`,`, `)` or `??`")),
        ("{upper(a", 6..7, UnclosedParenthesis),
        ("{upper(", 6..7, UnclosedParenthesis),
        ("{upper(a,", 6..7, UnclosedParenthesis),
        ("{upper(a, ", 6..7, UnclosedParenthesis),
        ("{upper(a ??", 0..1, UnclosedBrace),
        (
            "{upper(a,)}",
            9..10,
            Expected("a field, a string or a number"),
        ),
        (
            "{upper(,a)}",
            7..8,
            Expected("a field, a string or a number"),
        ),
        ("{upper(aé)}", 8..10, Expected("`,`, `)` or `??`")),
        ("{upper (a)}", 7..8, Expected("`}` or `??`")),
    ];

    for (source, span, kind) in cases {
        let found = error(source);
        assert_eq!((found.span, found.kind), (span, kind), "{source:?}");
    }
}

fn arity(function: &'static str, min: usize, max: Option<usize>, found: usize) -> ParseErrorKind {
    ParseErrorKind::Arity {
        function,
        min,
        max,
        found,
    }
}

#[test]
fn an_unknown_function_is_named_with_its_whole_name() {
    let found = error("{ a ?? shout_2(x) }");
    assert_eq!(
        found.kind,
        ParseErrorKind::UnknownFunction("shout_2".into())
    );
    assert_eq!(found.span, 7..14);
}

#[test]
fn a_minus_without_a_digit_is_not_a_number() {
    assert_eq!(
        error("{-}").kind,
        ParseErrorKind::Expected("a field, a string or a number")
    );
    assert_eq!(
        error("{-a}").kind,
        ParseErrorKind::Expected("a field, a string or a number")
    );
}

#[test]
fn an_error_reads_as_a_sentence_with_its_place() {
    assert_eq!(
        error("{a b}").to_string(),
        "expected `}` or `??` at bytes 3..4"
    );
    assert_eq!(
        error("{`x}").to_string(),
        "a quoted field name is never closed at bytes 1..2"
    );
}

#[test]
fn the_first_error_wins() {
    assert_eq!(error("] {}").kind, ParseErrorKind::UnmatchedCloseBracket);
    assert_eq!(error("{} ]").kind, ParseErrorKind::EmptyExpression);
}

#[test]
fn sections_may_nest_to_the_limit_and_no_further() {
    let nested = |depth: usize| format!("{}{}", "[{a}".repeat(depth), "]".repeat(depth));

    assert!(parse(&nested(MAX_DEPTH)).is_ok());

    let found = error(&nested(MAX_DEPTH + 1));
    assert_eq!(found.kind, ParseErrorKind::TooDeep);
    assert_eq!(found.span, MAX_DEPTH * 4..MAX_DEPTH * 4 + 1);
}

#[test]
fn calls_may_nest_to_the_limit_and_no_further() {
    let nested = |depth: usize| format!("{{{}a{}}}", "upper(".repeat(depth), ")".repeat(depth));

    assert!(parse(&nested(MAX_DEPTH)).is_ok());

    let found = error(&nested(MAX_DEPTH + 1));
    assert_eq!(found.kind, ParseErrorKind::TooDeep);
    assert_eq!(found.span, 1 + MAX_DEPTH * 6..1 + MAX_DEPTH * 6 + 5);
}

#[test]
fn a_hundred_thousand_open_calls_are_refused_without_overflowing_the_stack() {
    let found = error(&format!("{{{}", "upper(".repeat(100_000)));
    assert_eq!(found.kind, ParseErrorKind::TooDeep);
}

#[test]
fn a_hundred_thousand_open_sections_are_refused_without_overflowing_the_stack() {
    let found = error(&"[{a}".repeat(100_000));
    assert_eq!(found.kind, ParseErrorKind::TooDeep);
}

#[test]
fn long_input_parses() {
    let long = "{a}[{b}] text ".repeat(50_000);
    assert_eq!(nodes(&long).len(), 150_000);
}

fn canonical(source: &str) -> Option<String> {
    Some(
        Format::parse(source, &Fallbacks::default())
            .ok()?
            .to_string(),
    )
}

#[test]
fn the_canonical_form_spells_every_construct_one_way() {
    let cases = [
        ("{ title  ??album }", "{raw(TITLE) ?? raw(ALBUM)}"),
        ("{Length}", "{length}"),
        ("{`été`}", "{raw(`éTé`)}"),
        ("{`a b`} {`ok`}", "{raw(`A B`)} {raw(OK)}"),
        ("{_x} {`_y`} {`1z`}", "{raw(_X)} {raw(_Y)} {raw(`1Z`)}"),
        ("{`a``b`}", "{raw(`A``B`)}"),
        (r#"{"a\"b\\c"}"#, r#"{"a\"b\\c"}"#),
        ("{007} {-0}", "{7} {0}"),
        (r"a\{b\}\[c\]\\", r"a\{b\}\[c\]\\"),
        ("[{a}[ ({b})]]", "[{raw(A)}[ ({raw(B)})]]"),
        ("", ""),
    ];

    for (source, expected) in cases {
        assert_eq!(canonical(source).as_deref(), Some(expected), "{source:?}");
    }
}

/// Text from an alphabet that keeps the delimiters in play.
fn delimited() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            "a", "b", " ", "é", "{", "}", "[", "]", "(", ")", "\"", "\\", "`", "?", "??", ",", "-",
            "1", "_", "{a}", "[{a}]", "{a ?? b}", "x(",
        ]),
        0..24,
    )
    .prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn parsing_arbitrary_text_never_panics(source in "\\PC{0,64}") {
        let _ = parse(&source);
    }

    #[test]
    fn parsing_delimiters_in_any_order_never_panics(source in delimited()) {
        let _ = parse(&source);
    }

    #[test]
    fn an_error_span_lies_inside_the_text_on_character_boundaries(
        source in prop_oneof![delimited(), "\\PC{0,24}"],
    ) {
        if let Err(found) = parse(&source) {
            prop_assert!(found.span.start < found.span.end);
            prop_assert!(source.get(found.span).is_some());
        }
    }

    #[test]
    fn text_without_delimiters_parses_to_itself(source in "[^{}\\[\\]\\\\]{0,48}") {
        let format = Format::parse(&source, &Fallbacks::default()).expect("text parses");
        prop_assert_eq!(format.to_string(), source);
    }

    #[test]
    fn escaped_text_renders_as_itself_and_survives_its_canonical_text(
        source in prop_oneof![delimited(), "\\PC{0,24}"],
    ) {
        let escaped: String = source
            .chars()
            .flat_map(|c| matches!(c, '{' | '}' | '[' | ']' | '\\').then_some('\\').into_iter().chain([c]))
            .collect();
        let format = Format::parse(&escaped, &Fallbacks::default()).expect("escaped text parses");
        let expected = if source.is_empty() { vec![] } else { vec![text(&source)] };

        prop_assert_eq!(&*format.nodes, expected);
        prop_assert_eq!(format.to_string(), escaped);
    }

    #[test]
    fn a_format_parses_back_from_its_canonical_text(source in prop_oneof![delimited(), "\\PC{0,24}"]) {
        if let Ok(format) = Format::parse(&source, &Fallbacks::default()) {
            let shown = format.to_string();
            let again = Format::parse(&shown, &Fallbacks::default()).expect("the canonical text parses");
            prop_assert_eq!(&again, &format);
            prop_assert_eq!(again.to_string(), shown);
        }
    }
}

fn call(function: Function, args: Vec<Expr>) -> Expr {
    Expr::Call(function, args.into_boxed_slice())
}

#[test]
fn a_call_holds_its_arguments_in_order() {
    assert_eq!(
        nodes("{pad(title, 10, \"-\")}"),
        [Node::Expr(call(
            Function::Pad,
            vec![tag("title"), Expr::Number(10), Expr::Text("-".into())]
        ))]
    );
}

#[test]
fn a_function_name_ignores_case_and_a_field_of_that_name_is_still_a_field() {
    assert_eq!(
        nodes("{UPPER(a)} {upper} {Count}"),
        [
            Node::Expr(call(Function::Upper, vec![tag("a")])),
            text(" "),
            Node::Expr(tag("upper")),
            text(" "),
            Node::Expr(tag("Count")),
        ]
    );
}

#[test]
fn an_argument_may_be_an_alternative_or_a_call_and_white_space_is_free() {
    let expected = [Node::Expr(call(
        Function::If,
        vec![
            or(vec![tag("a"), tag("b")]),
            call(Function::Upper, vec![tag("c")]),
        ],
    ))];

    assert_eq!(nodes("{if(a ?? b, upper(c))}"), expected);
    assert_eq!(nodes("{ if( a ?? b ,\n upper( c ) ) }"), expected);
}

#[test]
fn many_calls_in_a_row_are_not_nested() {
    let source = "{upper(a)}".repeat(MAX_DEPTH * 3);

    assert!(parse(&source).is_ok());
    assert!(
        parse(&format!(
            "{{upper({})}}",
            "lower(a), ".repeat(MAX_DEPTH * 3) + "a"
        ))
        .is_err()
    );
}

#[test]
fn an_arity_error_says_how_many_arguments_the_function_takes() {
    let cases = [
        ("{upper()}", "`upper` takes 1 argument, not 0 at bytes 1..8"),
        ("{left(a)}", "`left` takes 2 arguments, not 1 at bytes 1..8"),
        (
            "{if(a)}",
            "`if` takes 2 to 3 arguments, not 1 at bytes 1..6",
        ),
        (
            "{and()}",
            "`and` takes at least 1 argument, not 0 at bytes 1..6",
        ),
        (
            "{upper(a, b)}",
            "`upper` takes 1 argument, not 2 at bytes 1..12",
        ),
        (
            "{strip_prefix()}",
            "`strip_prefix` takes at least 1 argument, not 0 at bytes 1..15",
        ),
    ];

    for (source, message) in cases {
        assert_eq!(error(source).to_string(), message, "{source:?}");
    }
}
