//! The aeri script language: formats that turn a track into text.
//!
//! A format is parsed once, into a tree no caller sees, with [`Format::parse`]. Parsing
//! never panics, whatever the text, and reports what is wrong with a byte span a search box or a
//! terminal can underline.
//!
//! A format also gives a track's file its place, with [`Format::render_path`].
//!
//! A query, parsed once with [`Query::parse`], picks the tracks it matches with
//! [`Query::matches`].
//!
//! This crate depends only on `aeri-core` and does no I/O.

mod error;
mod eval;
mod fallbacks;
mod format;
mod function;
mod parser;
mod path;
mod query;
mod render;
mod search;
mod text;
mod tree;
mod value;

pub use error::{ParseError, ParseErrorKind};
pub use fallbacks::Fallbacks;
pub use format::Format;
pub use path::EmptyName;
pub use query::Query;
pub use search::{Direction, Key, SortKey, facet, search, sort};

/// How deeply sections may nest. The limit keeps the tree, and everything that walks it, shallow
/// whatever the input.
pub(crate) const MAX_DEPTH: usize = 64;
