//! Why a layout file cannot be used.

use std::ops::Range;

/// Why a layout file cannot be used, and where in it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{line}:{column}: {message}")]
#[non_exhaustive]
pub struct LayoutError {
    /// The line the error is about, counting from 1.
    pub line: usize,
    /// The column, counting characters from 1.
    pub column: usize,
    /// The bytes of the file it is about.
    pub span: Range<usize>,
    /// What is wrong, and how to fix it.
    pub message: String,
}

impl LayoutError {
    pub(crate) fn new(source: &str, span: Range<usize>, message: impl Into<String>) -> Self {
        let (line, column) = position(source, span.start);
        Self {
            line,
            column,
            span,
            message: message.into(),
        }
    }
}

/// The line and column, both from 1, of the byte at `offset` in `source`.
pub(crate) fn position(source: &str, offset: usize) -> (usize, usize) {
    let before = source.get(..offset).unwrap_or(source);
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |last| last.chars().count())
        + 1;
    (line, column)
}
