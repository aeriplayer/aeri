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
    #[error("`}}` has no `{{` before it; write `}}}}` for a literal `}}`")]
    UnmatchedCloseBrace,
    /// A `[` with no `]` after it.
    #[error("`[` is never closed")]
    UnclosedSection,
    /// A `]` outside any section.
    #[error("`]` has no `[` before it; write `]]` for a literal `]`")]
    UnmatchedCloseBracket,
    /// A section with no `{…}` of its own, which could never be hidden.
    #[error("a section needs a `{{…}}` of its own, or it can never be hidden")]
    SectionWithoutExpression,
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
    /// Sections nested deeper than the limit.
    #[error("sections are nested more than {} deep", crate::MAX_DEPTH)]
    TooDeep,
}
