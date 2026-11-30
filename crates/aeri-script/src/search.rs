//! Searching, sorting and faceting a snapshot of tracks (ADR 0042, `docs/SCRIPTING.md`).
//!
//! Pure functions over `&[Arc<Track>]`: a frontend takes the snapshot from the library and calls
//! them, and the player has no search method.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use aeri_core::{Track, fold};

use crate::error::ParseError;
use crate::eval::eval;
use crate::fallbacks::Fallbacks;
use crate::parser;
use crate::query::{Query, Sort, write_key};
use crate::tree::{Expr, Field};

/// What a filter panel or a column groups or orders by: a field name, or a `{…}` expression,
/// as in `genre` or `{year(date)}`.
///
/// Its [`Display`](fmt::Display) form is its canonical text, which parses back to an equal key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key(Expr);

impl Key {
    /// Parses `source`, a bare field name standing for its chain in `fallbacks`.
    ///
    /// # Errors
    ///
    /// [`ParseError`], with the bytes of `source` it is about.
    pub fn parse(source: &str, fallbacks: &Fallbacks) -> Result<Self, ParseError> {
        parser::parse_key(source, fallbacks).map(Self)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_key(f, &self.0)
    }
}

/// The tracks `query` matches, sorted and limited by its directives.
///
/// Without a `sort:` the tracks keep their order in `tracks`. A track that has no value for a sort
/// key comes after every track that has one, whichever way the key sorts, and tracks that tie keep
/// their order, so the result is stable. Each sort key is evaluated once per matching track, not
/// once per comparison.
#[must_use]
pub fn search(query: &Query, tracks: &[Arc<Track>]) -> Vec<Arc<Track>> {
    let mut matched = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| query.filter.holds(track));

    if query.sorts.is_empty() {
        return match query.limit {
            Some(limit) => matched
                .take(limit.get())
                .map(|(_, track)| Arc::clone(track))
                .collect(),
            None => matched.map(|(_, track)| Arc::clone(track)).collect(),
        };
    }

    let limit = query.limit.map_or(usize::MAX, std::num::NonZeroUsize::get);
    ordered(&query.sorts, matched.by_ref())
        .into_iter()
        .take(limit)
        .filter_map(|at| tracks.get(at).map(Arc::clone))
        .collect()
}

/// Which way a sort key orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Direction {
    /// Smallest first, digit runs as numbers.
    Ascending,
    /// Largest first.
    Descending,
}

impl Direction {
    /// The other direction, for a second click on the same column.
    #[must_use]
    pub const fn reversed(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// A key and the direction it orders, for [`sort`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortKey {
    key: Key,
    direction: Direction,
}

impl SortKey {
    /// `key`, ordering in `direction`.
    #[must_use]
    pub const fn new(key: Key, direction: Direction) -> Self {
        Self { key, direction }
    }

    /// The key.
    #[must_use]
    pub const fn key(&self) -> &Key {
        &self.key
    }

    /// The direction.
    #[must_use]
    pub const fn direction(&self) -> Direction {
        self.direction
    }
}

/// The order `tracks` take when sorted by `keys`, as indices into `tracks`.
///
/// It is the order a `sort:` directive gives in [`search`], so a header click and a query agree.
/// Earlier keys win and later ones break their ties; a track with no value for a key comes after
/// every track that has one, whichever way it sorts; tracks that tie keep their order. With no
/// keys the order is unchanged.
#[must_use]
pub fn sort(keys: &[SortKey], tracks: &[Arc<Track>]) -> Vec<usize> {
    let sorts: Vec<Sort> = keys
        .iter()
        .map(|key| Sort {
            key: key.key.0.clone(),
            descending: key.direction == Direction::Descending,
        })
        .collect();
    ordered(&sorts, tracks.iter().enumerate())
}

/// The indices of `tracks`, ordered by `sorts`. Each key is evaluated once per track, not once
/// per comparison.
fn ordered<'a>(
    sorts: &[Sort],
    tracks: impl Iterator<Item = (usize, &'a Arc<Track>)>,
) -> Vec<usize> {
    let mut keyed: Vec<(usize, Vec<Option<SortValue>>)> = tracks
        .map(|(at, track)| {
            let values = sorts
                .iter()
                .map(|sort| SortValue::of(&sort.key, track))
                .collect();
            (at, values)
        })
        .collect();
    keyed.sort_by(|(_, a), (_, b)| compare_keys(sorts, a, b));
    keyed.into_iter().map(|(at, _)| at).collect()
}

/// A track's value for one sort key: its folded key to order by, and its text to break a tie.
struct SortValue {
    folded: String,
    text: String,
}

impl SortValue {
    fn of(key: &Expr, track: &Track) -> Option<Self> {
        let text = eval(key, track)?.into_text().into_owned();
        Some(Self {
            folded: fold(&text).into_owned(),
            text,
        })
    }
}

fn compare_keys(sorts: &[Sort], a: &[Option<SortValue>], b: &[Option<SortValue>]) -> Ordering {
    for ((sort, a), b) in sorts.iter().zip(a).zip(b) {
        let ordering = match (a, b) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => {
                let ordering = natural(&a.folded, &b.folded).then_with(|| a.text.cmp(&b.text));
                if sort.descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            }
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

/// Orders text by characters, except that a run of digits is compared as a number, so `2` comes
/// before `10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.is_empty().cmp(&b.is_empty()).reverse();
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (digits_a, rest_a) = split_digits(a);
            let (digits_b, rest_b) = split_digits(b);
            let ordering = compare_numbers(digits_a, digits_b);
            if ordering != Ordering::Equal {
                return ordering;
            }
            (a, b) = (rest_a, rest_b);
        } else if x == y {
            (a, b) = (
                a.get(x.len_utf8()..).unwrap_or_default(),
                b.get(y.len_utf8()..).unwrap_or_default(),
            );
        } else {
            return x.cmp(&y);
        }
    }
}

/// `text` split after its leading run of ASCII digits.
fn split_digits(text: &str) -> (&str, &str) {
    let end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    text.split_at_checked(end).unwrap_or((text, ""))
}

/// Two runs of digits as numbers of any size: leading zeros do not count.
fn compare_numbers(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// The distinct values of `key` across `tracks`, each with how many tracks have it, for a filter
/// panel.
///
/// A track with several values counts once under each. Values whose folded keys are equal count as
/// one, shown as the first spelling seen, and a track that has the same value twice counts once.
/// The result is in the order of [`search`]'s sorts: by folded key, digits as numbers.
#[must_use]
pub fn facet(key: &Key, tracks: &[Arc<Track>]) -> Vec<(Arc<str>, usize)> {
    let mut tallies: HashMap<Arc<str>, Tally> = HashMap::new();
    for track in tracks {
        let mut seen: Vec<Arc<str>> = Vec::new();
        for (shown, folded) in values(&key.0, track) {
            if seen.contains(&folded) {
                continue;
            }
            tallies
                .entry(Arc::clone(&folded))
                .or_insert_with(|| Tally { shown, count: 0 })
                .count += 1;
            seen.push(folded);
        }
    }

    let mut facets: Vec<(Arc<str>, Tally)> = tallies.into_iter().collect();
    facets.sort_by(|(a, tally_a), (b, tally_b)| {
        natural(a, b).then_with(|| tally_a.shown.cmp(&tally_b.shown))
    });
    facets
        .into_iter()
        .map(|(_, tally)| (tally.shown, tally.count))
        .collect()
}

/// One value of a facet: its first spelling, and how many tracks have it.
struct Tally {
    shown: Arc<str>,
    count: usize,
}

/// Each value of `key` on `track`, as written and folded.
fn values(key: &Expr, track: &Track) -> Vec<(Arc<str>, Arc<str>)> {
    if let Expr::Field(Field::Tag(name)) = key {
        return track
            .tags
            .get(name.as_str())
            .iter()
            .zip(track.tags.folded(name.as_str()))
            .map(|(value, folded)| (Arc::clone(value), Arc::clone(folded)))
            .collect();
    }
    eval(key, track).map_or_else(Vec::new, |value| {
        value
            .items()
            .into_iter()
            .map(|item| (Arc::from(&*item), Arc::from(&*fold(&item))))
            .collect()
    })
}

#[cfg(test)]
mod tests;
