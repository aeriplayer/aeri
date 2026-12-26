//! Why a format could not be parsed, and where.

use std::ops::Range;

/// A format could not be parsed: what is wrong, and the bytes of the source it is wrong at.
///
/// The span is a byte range into the text that was parsed, and always begins and ends on a
/// character boundary, so a caller can underline it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind} at bytes {}..{}", span.start, span.end)]
pub struct ParseError {
    /// The bytes of the source the error is about.
    pub span: Range<usize>,
    /// What is wrong.
    pub kind: ParseErrorKind,
}

/// What is wrong with a format.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseErrorKind {
    /// A `{` with no `}` after it.
    #[error("`{{` is never closed")]
    UnclosedBrace,
    /// A `}` with no `{` before it.
    #[error("`}}` has no `{{` before it; write `\\}}` for a literal `}}`")]
    UnmatchedCloseBrace,
    /// A `[` with no `]` after it.
    #[error("`[` is never closed; write `\\[` for a literal `[`")]
    UnclosedSection,
    /// A `]` outside any section.
    #[error("`]` has no `[` before it; write `\\]` for a literal `]`")]
    UnmatchedCloseBracket,
    /// A section with no `{…}` of its own, which could never be hidden.
    #[error(
        "a section needs a `{{…}}` of its own, or it can never be hidden; write `\\[` for a literal `[`"
    )]
    SectionWithoutExpression,
    /// A backslash outside braces that is not before a delimiter or another backslash.
    #[error(
        "`\\` outside braces goes only before `[`, `]`, `{{`, `}}` or `\\`; write `\\\\` for a backslash"
    )]
    InvalidTextEscape,
    /// A `{}` with nothing in it.
    #[error("nothing between the braces")]
    EmptyExpression,
    /// A character that cannot go here.
    #[error("expected {0}")]
    Expected(&'static str),
    /// A `"` with no closing `"`.
    #[error("a string is never closed")]
    UnclosedString,
    /// A backslash followed by something other than `"` or a backslash.
    #[error("`\\{0}` is not an escape; write `\\\"` or `\\\\`")]
    InvalidEscape(char),
    /// A backtick with no closing backtick.
    #[error("a quoted field name is never closed")]
    UnclosedBacktick,
    /// A pair of backticks with nothing between them.
    #[error("a quoted field name is empty")]
    EmptyFieldName,
    /// An integer too large to hold.
    #[error("the number does not fit in 64 bits")]
    NumberTooLarge,
    /// A call to a function that does not exist.
    #[error("unknown function `{0}`")]
    UnknownFunction(Box<str>),
    /// A `(` with no `)` after it.
    #[error("`(` is never closed")]
    UnclosedParenthesis,
    /// A `)` with no `(` before it.
    #[error("`)` has no `(` before it")]
    UnmatchedCloseParenthesis,
    /// `sort:` or `limit:` inside parentheses, after `-`, or beside `OR`.
    #[error(
        "`sort:` and `limit:` apply to the whole query: write them at the top level, outside parentheses and not after `-` or `OR`"
    )]
    DirectiveNotAllowed,
    /// A second `limit:`.
    #[error("the query already has a `limit:`")]
    DuplicateLimit,
    /// A function called with too few or too many arguments.
    #[error("`{function}` takes {}, not {found}", takes(*.min, *.max))]
    Arity {
        /// The function's name.
        function: &'static str,
        /// The fewest arguments it takes.
        min: usize,
        /// The most it takes, or `None` for any number.
        max: Option<usize>,
        /// How many the call has.
        found: usize,
    },
    /// Sections, or calls, nested deeper than the limit.
    #[error("nested more than {} deep", crate::MAX_DEPTH)]
    TooDeep,
}

/// "2 arguments", "2 to 3 arguments", "at least 1 argument".
fn takes(min: usize, max: Option<usize>) -> String {
    let (count, plural) = match max {
        Some(max) if max == min => (min.to_string(), min != 1),
        Some(max) => (format!("{min} to {max}"), true),
        None => (format!("at least {min}"), min != 1),
    };
    format!("{count} argument{}", if plural { "s" } else { "" })
}
