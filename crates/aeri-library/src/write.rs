//! The tags a file may be given.
//!
//! aeri reads what it can of any file and writes only the correct form. [`WritableTags`] holds
//! that form for every format at once, [`check()`] says whether a file can be given it, and
//! [`write()`] gives it.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use aeri_core::{FieldName, Tags};
use lofty::config::ParsingMode;
use lofty::tag::items::Timestamp;

use crate::read::{genre, variants};

mod check;
mod flac;
mod mp3;
mod replace;
mod report;
mod walk;

pub use check::check;
#[cfg(any(fuzzing, test))]
pub use check::check_bytes;
pub(crate) use check::check_file;
pub use replace::{Written, write};
pub(crate) use replace::{flush, is_leftover, stage, temporary_copy, temporary_name, unchanged};
pub use report::{Normalization, OtherTag, WriteError};

#[cfg(test)]
mod tests;

/// The names that are another name for `field`, as `TRACKTOTAL` is for `TOTALTRACKS`: the ones
/// [`WritableTags`] merges into it or refuses beside it. Each comes once, in name order.
///
/// `field` is matched case-insensitively.
pub fn other_names(field: &str) -> impl Iterator<Item = &'static str> + use<> {
    variants()
        .filter(|(_, of)| field.eq_ignore_ascii_case(of))
        .map(|(name, _)| name)
        .collect::<BTreeSet<_>>()
        .into_iter()
}

/// Tags a write may hold.
///
/// - A name is printable ASCII up to `}`, without `=`.
/// - A value is not empty and holds no NUL.
/// - `DATE`, `TDEN`, `TDOR`, `TDRL` and `TDTG` hold one real date as `YYYY`, `YYYY-MM` or
///   `YYYY-MM-DD`, the last optionally followed by `THH`, `THH:MM` or `THH:MM:SS`.
/// - A `GENRE` value does not refer to an `ID3v1` genre, as `17` and `(17)` do.
/// - `TRACKNUMBER`, `TOTALTRACKS`, `DISCNUMBER` and `TOTALDISCS` hold one number above zero,
///   and a total comes with its number.
/// - A `ReplayGain` gain holds one value like `-6.48 dB`, and a peak one like `0.988553`.
/// - No field is another name for a field, as `TRACKTOTAL` is for `TOTALTRACKS`. One that holds
///   the same values as its field is dropped and listed in [`merged`](Self::merged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritableTags {
    tags: Tags,
    merged: Box<[(FieldName, FieldName)]>,
}

impl WritableTags {
    /// The tags to write.
    #[must_use]
    pub fn tags(&self) -> &Tags {
        &self.tags
    }

    /// Each field that was dropped because the field it is another name for holds the same
    /// values, as `(dropped, field)`.
    #[must_use]
    pub fn merged(&self) -> &[(FieldName, FieldName)] {
        &self.merged
    }
}

impl TryFrom<&Tags> for WritableTags {
    type Error = TagsError;

    fn try_from(tags: &Tags) -> Result<Self, TagsError> {
        let mut problems = Vec::new();
        let mut merged = Vec::new();
        let mut kept = Vec::new();
        for (name, values) in tags.iter() {
            let variant_of = variants()
                .find(|(variant, _)| name.as_str().eq_ignore_ascii_case(variant))
                .map(|(_, field)| field);
            if let Some(field) = variant_of {
                if values == tags.get(field) {
                    merged.push((name.clone(), FieldName::from(field)));
                    continue;
                }
                problems.push(TagProblem::Variant {
                    name: name.clone(),
                    of: FieldName::from(field),
                });
            }
            check_field(name, values, tags, &mut problems);
            kept.extend(values.iter().map(|value| (name.clone(), Arc::clone(value))));
        }
        if problems.is_empty() {
            Ok(Self {
                tags: kept.into_iter().collect(),
                merged: merged.into(),
            })
        } else {
            Err(TagsError {
                problems: problems.into(),
            })
        }
    }
}

/// Why tags cannot be written: everything that is wrong with them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("these tags cannot be written:{}", Lines(.problems))]
#[non_exhaustive]
pub struct TagsError {
    /// Every problem, in field name order.
    pub problems: Box<[TagProblem]>,
}

struct Lines<'a>(&'a [TagProblem]);

impl fmt::Display for Lines<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|problem| write!(f, "\n  {problem}"))
    }
}

/// One thing that keeps tags from being written, and how to fix it.
///
/// Names and values come from files, so messages escape them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TagProblem {
    /// The name cannot be a key in a file.
    #[error(
        "{:?}: not a name a file can hold; rename it using printable ASCII up to `}}`, without `=`",
        .name.as_str()
    )]
    InvalidName {
        /// The field.
        name: FieldName,
    },

    /// A value is empty.
    #[error(
        "{}: a value is empty; give it text, or remove it",
        .field.as_str().escape_debug()
    )]
    EmptyValue {
        /// The field.
        field: FieldName,
    },

    /// A value holds a NUL character.
    #[error(
        "{}: a value holds a NUL character; delete the character",
        .field.as_str().escape_debug()
    )]
    Nul {
        /// The field.
        field: FieldName,
    },

    /// A field that takes one value has several.
    #[error(
        "{}: has {count} values but takes one; keep one",
        .field.as_str().escape_debug()
    )]
    OneValueOnly {
        /// The field.
        field: FieldName,
        /// How many values it has.
        count: usize,
    },

    /// A date field holds something else, or a date the calendar does not have.
    #[error(
        "{}: {value:?} is not a date; write a real one as YYYY, YYYY-MM or YYYY-MM-DD, \
         the last optionally followed by THH, THH:MM or THH:MM:SS",
        .field.as_str().escape_debug()
    )]
    NotTimestamp {
        /// The field.
        field: FieldName,
        /// The value.
        value: Arc<str>,
    },

    /// A genre value refers to an `ID3v1` genre, and every reader of an MP3 takes it so.
    #[error(
        "{}: {value:?} refers to a genre; write {means:?} instead",
        .field.as_str().escape_debug()
    )]
    GenreReference {
        /// The field.
        field: FieldName,
        /// The value.
        value: Arc<str>,
        /// The genres it refers to.
        means: Box<[String]>,
    },

    /// A track or disc number or total holds something other than a number above zero.
    #[error(
        "{}: {value:?} is not a number above zero; write digits only, \
         with a total in its own field",
        .field.as_str().escape_debug()
    )]
    NotNumber {
        /// The field.
        field: FieldName,
        /// The value.
        value: Arc<str>,
    },

    /// There is a total but nothing it is the total of.
    #[error(
        "{}: there is no {number}; add {number}, or remove {total}",
        .total.as_str().escape_debug()
    )]
    TotalWithoutNumber {
        /// The total.
        total: FieldName,
        /// The number that is missing.
        number: FieldName,
    },

    /// A `ReplayGain` gain is not written as one.
    #[error(
        "{}: {value:?} is not a gain; write it like \"-6.48 dB\"",
        .field.as_str().escape_debug()
    )]
    NotGain {
        /// The field.
        field: FieldName,
        /// The value.
        value: Arc<str>,
    },

    /// A `ReplayGain` peak is not written as one.
    #[error(
        "{}: {value:?} is not a peak; write it like \"0.988553\"",
        .field.as_str().escape_debug()
    )]
    NotPeak {
        /// The field.
        field: FieldName,
        /// The value.
        value: Arc<str>,
    },

    /// A field is another name for a field, and does not hold the same values.
    #[error(
        "{}: another name for {of} that does not hold the same values; \
         merge its values into {of}, or remove one of the two",
        .name.as_str().escape_debug()
    )]
    Variant {
        /// The other name.
        name: FieldName,
        /// The field it is a name for.
        of: FieldName,
    },
}

/// What a field's values have to be. Every kind but `Text` takes one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Timestamp,
    Number,
    Total { number: &'static str },
    Gain,
    Peak,
}

impl Kind {
    fn of(name: &str) -> Self {
        match name {
            "DATE" | "TDEN" | "TDOR" | "TDRL" | "TDTG" => Self::Timestamp,
            "TRACKNUMBER" | "DISCNUMBER" => Self::Number,
            "TOTALTRACKS" => Self::Total {
                number: "TRACKNUMBER",
            },
            "TOTALDISCS" => Self::Total {
                number: "DISCNUMBER",
            },
            "REPLAYGAIN_TRACK_GAIN" | "REPLAYGAIN_ALBUM_GAIN" => Self::Gain,
            "REPLAYGAIN_TRACK_PEAK" | "REPLAYGAIN_ALBUM_PEAK" => Self::Peak,
            _ => Self::Text,
        }
    }

    /// What is wrong with `value`, which is not empty and holds no NUL.
    fn problem(self, field: &FieldName, value: &Arc<str>) -> Option<TagProblem> {
        let fits = match self {
            Self::Text => true,
            Self::Timestamp => is_timestamp(value),
            Self::Number | Self::Total { .. } => is_number(value),
            Self::Gain => is_gain(value),
            Self::Peak => is_decimal(value),
        };
        if fits {
            return None;
        }
        let field = field.clone();
        let value = Arc::clone(value);
        match self {
            Self::Text => None,
            Self::Timestamp => Some(TagProblem::NotTimestamp { field, value }),
            Self::Number | Self::Total { .. } => Some(TagProblem::NotNumber { field, value }),
            Self::Gain => Some(TagProblem::NotGain { field, value }),
            Self::Peak => Some(TagProblem::NotPeak { field, value }),
        }
    }
}

/// Adds everything wrong with one field of `tags` to `problems`.
fn check_field(
    field: &FieldName,
    values: &[Arc<str>],
    tags: &Tags,
    problems: &mut Vec<TagProblem>,
) {
    let name = field.as_str();
    let printable = |byte| matches!(byte, b' '..=b'}') && byte != b'=';
    if name.is_empty() || !name.bytes().all(printable) {
        problems.push(TagProblem::InvalidName {
            name: field.clone(),
        });
    }
    if values.iter().any(|value| value.is_empty()) {
        problems.push(TagProblem::EmptyValue {
            field: field.clone(),
        });
    }
    if values.iter().any(|value| value.contains('\0')) {
        problems.push(TagProblem::Nul {
            field: field.clone(),
        });
    }

    let kind = Kind::of(name);
    if kind != Kind::Text && values.len() > 1 {
        problems.push(TagProblem::OneValueOnly {
            field: field.clone(),
            count: values.len(),
        });
    }
    if let Kind::Total { number } = kind
        && tags.get(number).is_empty()
    {
        problems.push(TagProblem::TotalWithoutNumber {
            total: field.clone(),
            number: FieldName::from(number),
        });
    }
    if name == "GENRE" {
        for value in values {
            let means = genre::names(value);
            if means != [&**value] {
                problems.push(TagProblem::GenreReference {
                    field: field.clone(),
                    value: Arc::clone(value),
                    means: means.into(),
                });
            }
        }
    }
    problems.extend(
        values
            .iter()
            .filter(|value| !value.is_empty() && !value.contains('\0'))
            .filter_map(|value| kind.problem(field, value)),
    );
}

/// Whether `value` is a date, and perhaps a time, that exists and is spelled in full.
fn is_timestamp(value: &str) -> bool {
    let Ok(Some(time)) = Timestamp::parse(&mut value.as_bytes(), ParsingMode::Strict) else {
        return false;
    };
    // lofty's strict parse ignores what follows a timestamp, takes one without separators, and
    // checks no range.
    let date = time.month.is_none_or(|month| {
        (1..=12).contains(&month)
            && time
                .day
                .is_none_or(|day| (1..=days_in(time.year, month)).contains(&day))
    });
    time.to_string() == value
        && time.year > 0
        && date
        && time.hour.is_none_or(|hour| hour < 24)
        && time.minute.is_none_or(|minute| minute < 60)
        && time.second.is_none_or(|second| second < 60)
}

/// The days in `month`, from 1 to 12, of `year`.
const fn days_in(year: u16, month: u8) -> u8 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_number(text: &str) -> bool {
    is_digits(text) && text.bytes().any(|byte| byte != b'0')
}

/// Digits, optionally followed by a point and more digits.
fn is_decimal(text: &str) -> bool {
    match text.split_once('.') {
        Some((whole, fraction)) => is_digits(whole) && is_digits(fraction),
        None => is_digits(text),
    }
}

fn is_gain(text: &str) -> bool {
    text.strip_suffix(" dB")
        .is_some_and(|gain| is_decimal(gain.strip_prefix(['+', '-']).unwrap_or(gain)))
}
