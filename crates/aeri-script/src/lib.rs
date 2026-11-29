//! The aeri script language: formats that turn a track into text (ADR 0042, `docs/SCRIPTING.md`).
//!
//! A format is parsed once, into a tree no caller sees, with `"…".parse::<Format>()`. Parsing
//! never panics, whatever the text, and reports what is wrong with a byte span a search box or a
//! terminal can underline.
//!
//! A query, parsed once with `"…".parse::<Query>()`, picks the tracks it matches with
//! [`Query::matches`].
//!
//! This crate depends only on `aeri-core` and does no I/O.

mod error;
mod eval;
mod format;
mod function;
mod parser;
mod query;
mod render;
mod search;
mod text;
mod tree;
mod value;

pub use error::{ParseError, ParseErrorKind};
pub use format::Format;
pub use query::Query;
pub use search::{Key, facet, search};

/// How deeply sections may nest. The limit keeps the tree, and everything that walks it, shallow
/// whatever the input.
pub(crate) const MAX_DEPTH: usize = 64;
