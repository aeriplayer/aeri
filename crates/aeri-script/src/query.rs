//! A query: the tracks a search box, a filter or an autoplaylist picks (ADR 0042).

use std::fmt::{self, Write as _};
use std::num::NonZeroUsize;
use std::sync::Arc;

use aeri_core::{FieldName, Track, fold};

use crate::error::ParseError;
use crate::eval::eval;
use crate::fallbacks::Fallbacks;
use crate::format::write_expr;
use crate::parser;
use crate::search::Key;
use crate::text::leading_integer;
use crate::tree::{Expr, Field};
use crate::value::Value;

/// The tags a bare word is looked for in, besides the path.
pub(crate) const DEFAULT_FIELDS: [&str; 8] = [
    "artist",
    "title",
    "album",
    "albumartist",
    "performer",
    "composer",
    "genre",
    "comment",
];

/// A query such as `radiohead -live date:1995..2000 sort:date`, parsed once and matched per track.
///
/// Its [`Display`](fmt::Display) form is its canonical text, which parses back to an equal query.
/// Two queries are equal when they mean the same, whatever spacing or case they were written in,
/// so [`source`](Self::source) is not compared.
#[derive(Debug, Clone)]
pub struct Query {
    source: Box<str>,
    pub(crate) filter: Filter,
    pub(crate) sorts: Box<[Sort]>,
    pub(crate) limit: Option<NonZeroUsize>,
}

/// What the parser hands over.
pub(crate) struct Parsed {
    pub(crate) filter: Filter,
    pub(crate) sorts: Box<[Sort]>,
    pub(crate) limit: Option<NonZeroUsize>,
}

/// A condition on a track. Needles are folded keys (ADR 0043).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Filter {
    /// The empty query.
    All,
    /// A bare word or phrase, looked for in these tags and the path.
    Words(Box<str>, Box<[FieldName]>),
    /// `key:text`: some value of the key contains the text.
    Contains(Expr, Box<str>),
    /// `key:=text`: some value of the key is the text.
    Equals(Expr, Box<str>),
    /// `key:>n`: some value of the key, read as a number, compares so.
    Compare(Expr, Comparison, i64),
    /// `key:a..b`, inclusive.
    Between(Expr, i64, i64),
    /// `has:key`.
    Has(Expr),
    Not(Box<Self>),
    /// At least two, none of them an `And`.
    And(Box<[Self]>),
    /// At least two, none of them an `Or`.
    Or(Box<[Self]>),
}

impl Filter {
    /// All of `items`, flattened, without the conditions that match everything, and the item
    /// itself when there is only one.
    pub(crate) fn and(items: Vec<Self>) -> Self {
        let mut flat = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Self::All => {}
                Self::And(inner) => flat.extend(inner),
                other => flat.push(other),
            }
        }
        Self::group(flat, Self::And)
    }

    /// Any of `items`, flattened, and the item itself when there is only one.
    pub(crate) fn or(items: Vec<Self>) -> Self {
        let mut flat = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Self::Or(inner) => flat.extend(inner),
                other => flat.push(other),
            }
        }
        Self::group(flat, Self::Or)
    }

    fn group(mut items: Vec<Self>, make: fn(Box<[Self]>) -> Self) -> Self {
        match items.len() {
            0 => Self::All,
            1 => items.swap_remove(0),
            _ => make(items.into_boxed_slice()),
        }
    }

    pub(crate) fn holds(&self, track: &Track) -> bool {
        match self {
            Self::All => true,
            Self::Words(needle, fields) => {
                fields.iter().any(|field| {
                    track
                        .tags
                        .folded(field.as_str())
                        .iter()
                        .any(|key| key.contains(&**needle))
                }) || track
                    .source
                    .file()
                    .is_some_and(|path| fold(&path.to_string_lossy()).contains(&**needle))
            }
            Self::Contains(key, needle) => any_key(key, track, |text| text.contains(&**needle)),
            Self::Equals(key, needle) => any_key(key, track, |text| text == &**needle),
            Self::Compare(key, comparison, number) => {
                any_number(key, track, |value| comparison.holds(value, *number))
            }
            Self::Between(key, low, high) => {
                any_number(key, track, |value| (*low..=*high).contains(&value))
            }
            Self::Has(key) => eval(key, track).is_some(),
            Self::Not(inner) => !inner.holds(track),
            Self::And(items) => items.iter().all(|item| item.holds(track)),
            Self::Or(items) => items.iter().any(|item| item.holds(track)),
        }
    }
}

/// Whether `test` holds for the folded key of some value of `key`.
fn any_key(key: &Expr, track: &Track, mut test: impl FnMut(&str) -> bool) -> bool {
    if let Expr::Field(Field::Tag(name)) = key {
        return track
            .tags
            .folded(name.as_str())
            .iter()
            .any(|folded| test(folded));
    }
    eval(key, track).is_some_and(|value| value.items().iter().any(|item| test(&fold(item))))
}

/// Whether `test` holds for some value of `key` read as a number.
fn any_number(key: &Expr, track: &Track, mut test: impl FnMut(i64) -> bool) -> bool {
    let mut tagged = |values: &[Arc<str>]| {
        values
            .iter()
            .filter_map(|value| leading_integer(value))
            .any(&mut test)
    };
    if let Expr::Field(Field::Tag(name)) = key {
        return tagged(track.tags.get(name.as_str()));
    }
    match eval(key, track) {
        Some(Value::Tag(values)) => tagged(values),
        Some(other) => other.number().is_some_and(test),
        None => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comparison {
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Comparison {
    const fn holds(self, value: i64, bound: i64) -> bool {
        match self {
            Self::Greater => value > bound,
            Self::GreaterOrEqual => value >= bound,
            Self::Less => value < bound,
            Self::LessOrEqual => value <= bound,
        }
    }

    const fn symbol(self) -> &'static str {
        match self {
            Self::Greater => ">",
            Self::GreaterOrEqual => ">=",
            Self::Less => "<",
            Self::LessOrEqual => "<=",
        }
    }
}

/// One `sort:` directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sort {
    pub(crate) key: Expr,
    pub(crate) descending: bool,
}

impl Query {
    /// Parses `source`, a bare field name standing for its chain in `fallbacks`.
    ///
    /// # Errors
    ///
    /// [`ParseError`], with the bytes of `source` it is about.
    pub fn parse(source: &str, fallbacks: &Fallbacks) -> Result<Self, ParseError> {
        let Parsed {
            filter,
            sorts,
            limit,
        } = parser::parse_query(source, fallbacks)?;
        Ok(Self {
            source: source.into(),
            filter,
            sorts,
            limit,
        })
    }
}

impl PartialEq for Query {
    fn eq(&self, other: &Self) -> bool {
        (&self.filter, &self.sorts, self.limit) == (&other.filter, &other.sorts, other.limit)
    }
}

impl Eq for Query {}

impl Query {
    /// Whether `track` is one the query's conditions pick. Directives (`sort:`, `limit:`) do not
    /// affect it.
    #[must_use]
    pub fn matches(&self, track: &Track) -> bool {
        self.filter.holds(track)
    }

    /// The text this query was parsed from, for storing it. Parse it again with the same table to
    /// get the same query back.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The query for the tracks one of whose values of `key` is `value`, compared by folded key:
    /// what choosing a value in a filter panel or a library tree means. It is built from the value
    /// itself, never from text, so quotes, spaces and non-ASCII letters need no escaping; its
    /// [`source`](Self::source) is its canonical text, which parses back to an equal query.
    #[must_use]
    pub fn equals(key: &Key, value: &str) -> Self {
        let mut query = Self {
            source: Box::default(),
            filter: Filter::Equals(key.0.clone(), fold(value).into()),
            sorts: Box::default(),
            limit: None,
        };
        query.source = query.to_string().into();
        query
    }

    /// The query that matches what both `self` and `other` match, so a tree selection, a filter
    /// and a search box combine without building text. The sorts are `self`'s followed by
    /// `other`'s, and the limit is the smaller of the two. Its [`source`](Self::source) is its
    /// canonical text, which parses back to an equal query.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        let mut sorts = self.sorts.into_vec();
        sorts.extend(other.sorts.into_vec());
        let limit = match (self.limit, other.limit) {
            (Some(first), Some(second)) => Some(first.min(second)),
            (first, second) => first.or(second),
        };
        let mut combined = Self {
            source: Box::default(),
            filter: Filter::and(vec![self.filter, other.filter]),
            sorts: sorts.into_boxed_slice(),
            limit,
        };
        combined.source = combined.to_string().into();
        combined
    }

    /// Whether the query has a `sort:` directive, so that it orders its result itself.
    #[must_use]
    pub const fn is_sorted(&self) -> bool {
        !self.sorts.is_empty()
    }
}

impl fmt::Display for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut written = !matches!(self.filter, Filter::All);
        write_filter(f, &self.filter)?;
        for sort in &self.sorts {
            if written {
                f.write_char(' ')?;
            }
            written = true;
            f.write_str(if sort.descending { "sort:-{" } else { "sort:{" })?;
            write_expr(f, &sort.key)?;
            f.write_char('}')?;
        }
        if let Some(limit) = self.limit {
            if written {
                f.write_char(' ')?;
            }
            write!(f, "limit:{limit}")?;
        }
        Ok(())
    }
}

fn write_filter(f: &mut fmt::Formatter<'_>, filter: &Filter) -> fmt::Result {
    match filter {
        Filter::All => Ok(()),
        Filter::Words(needle, _) => write_quoted(f, needle),
        Filter::Contains(key, needle) => {
            write_key(f, key)?;
            f.write_char(':')?;
            write_quoted(f, needle)
        }
        Filter::Equals(key, needle) => {
            write_key(f, key)?;
            f.write_str(":=")?;
            write_quoted(f, needle)
        }
        Filter::Compare(key, comparison, number) => {
            write_key(f, key)?;
            write!(f, ":{}{number}", comparison.symbol())
        }
        Filter::Between(key, low, high) => {
            write_key(f, key)?;
            write!(f, ":{low}..{high}")
        }
        Filter::Has(key) => {
            f.write_str("has:")?;
            write_key(f, key)
        }
        Filter::Not(inner) => {
            f.write_char('-')?;
            if matches!(**inner, Filter::And(_) | Filter::Or(_) | Filter::Not(_)) {
                f.write_char('(')?;
                write_filter(f, inner)?;
                f.write_char(')')
            } else {
                write_filter(f, inner)
            }
        }
        Filter::And(items) => write_items(f, items, " ", false),
        Filter::Or(items) => write_items(f, items, " OR ", true),
    }
}

/// `items` apart by `separator`; when `group_and`, an `And` among them is in parentheses.
fn write_items(
    f: &mut fmt::Formatter<'_>,
    items: &[Filter],
    separator: &str,
    group_and: bool,
) -> fmt::Result {
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            f.write_str(separator)?;
        }
        if group_and && matches!(item, Filter::And(_)) {
            f.write_char('(')?;
            write_filter(f, item)?;
            f.write_char(')')?;
        } else {
            write_filter(f, item)?;
        }
    }
    Ok(())
}

pub(crate) fn write_key(f: &mut fmt::Formatter<'_>, key: &Expr) -> fmt::Result {
    f.write_char('{')?;
    write_expr(f, key)?;
    f.write_char('}')
}

fn write_quoted(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    f.write_char('"')?;
    for character in text.chars() {
        if matches!(character, '"' | '\\') {
            f.write_char('\\')?;
        }
        f.write_char(character)?;
    }
    f.write_char('"')
}

#[cfg(test)]
mod tests;
