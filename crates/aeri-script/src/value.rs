//! What an expression evaluates to.

use std::borrow::Cow;
use std::fmt::{self, Display, Write as _};
use std::sync::Arc;

use jiff::ZonedDateTime;

use crate::text;

/// A present value. A missing one is `None` where a value is expected, never a variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value<'a> {
    /// The values of a tag. Never empty: a tag with no values is missing.
    Tag(&'a [Arc<str>]),
    Text(Cow<'a, str>),
    Number(i64),
    /// Whole seconds, shown as `m:ss`, or `h:mm:ss` from an hour up.
    Clock(u64),
    /// A moment, shown as `YYYY-MM-DD HH:MM:SS` on the clock of its time zone.
    Time(&'a ZonedDateTime),
}

impl<'a> Value<'a> {
    /// What a condition holds when it is true: present, and showing nothing.
    pub(crate) const TRUE: Self = Self::Text(Cow::Borrowed(""));

    pub(crate) fn count(count: usize) -> Self {
        Self::Number(i64::try_from(count).unwrap_or(i64::MAX))
    }

    /// `Some(TRUE)` when `condition` holds, otherwise missing.
    pub(crate) const fn when(condition: bool) -> Option<Self> {
        if condition { Some(Self::TRUE) } else { None }
    }

    pub(crate) const fn owned(text: String) -> Self {
        Self::Text(Cow::Owned(text))
    }

    /// The value as a number: a number as itself, a clock as its seconds, text through its
    /// leading integer. Several values count as their first.
    pub(crate) fn number(&self) -> Option<i64> {
        match self {
            Self::Number(number) => Some(*number),
            Self::Clock(seconds) => Some(i64::try_from(*seconds).unwrap_or(i64::MAX)),
            Self::Text(text) => text::leading_integer(text),
            Self::Tag(values) => values
                .first()
                .and_then(|first| text::leading_integer(first)),
            Self::Time(time) => Some(i64::from(time.year())),
        }
    }

    /// The value as text, several values joined with `", "`.
    pub(crate) fn into_text(self) -> Cow<'a, str> {
        match self {
            Self::Text(text) => text,
            Self::Tag([only]) => Cow::Borrowed(&**only),
            other => Cow::Owned(other.to_string()),
        }
    }

    /// The text a sort orders by. A moment is ordered as it reads in UTC, which only goes
    /// forward, unlike a clock that is turned back.
    pub(crate) fn into_sort_text(self) -> Cow<'a, str> {
        match self {
            Self::Time(time) => Cow::Owned(
                time.timestamp()
                    .strftime("%Y-%m-%d %H:%M:%S.%9f")
                    .to_string(),
            ),
            other => other.into_text(),
        }
    }

    /// Each value on its own: the values of a tag, or the one text.
    pub(crate) fn items(self) -> Vec<Cow<'a, str>> {
        match self {
            Self::Tag(values) => values.iter().map(|value| Cow::Borrowed(&**value)).collect(),
            other => vec![other.into_text()],
        }
    }
}

impl Display for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tag(values) => {
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(value)?;
                }
                Ok(())
            }
            Self::Text(text) => f.write_str(text),
            Self::Time(time) => Display::fmt(&time.strftime("%Y-%m-%d %H:%M:%S"), f),
            Self::Number(number) => write!(f, "{number}"),
            Self::Clock(seconds) if *seconds >= 3_600 => write!(
                f,
                "{}:{:02}:{:02}",
                seconds / 3_600,
                seconds / 60 % 60,
                seconds % 60
            ),
            Self::Clock(seconds) => write!(f, "{}:{:02}", seconds / 60, seconds % 60),
        }
    }
}

/// Writes `value` to `out`. Writing to a `String` cannot fail.
pub(crate) fn put(out: &mut String, value: &Value<'_>) {
    let _ = write!(out, "{value}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(values: &[&str]) -> Vec<Arc<str>> {
        values
            .iter()
            .map(|value| Arc::<str>::from(*value))
            .collect()
    }

    #[test]
    fn a_value_displays_as_it_is_written() {
        let values = tag(&["a", "b"]);

        assert_eq!(Value::Tag(&values).to_string(), "a, b");
        assert_eq!(Value::Tag(&values[..1]).to_string(), "a");
        assert_eq!(Value::Text("x".into()).to_string(), "x");
        assert_eq!(Value::Number(-4).to_string(), "-4");
        assert_eq!(Value::Clock(59).to_string(), "0:59");
        assert_eq!(Value::Clock(3_599).to_string(), "59:59");
        assert_eq!(Value::Clock(3_600).to_string(), "1:00:00");
        assert_eq!(Value::Clock(3_725).to_string(), "1:02:05");
    }

    #[test]
    fn a_value_reads_as_a_number_when_it_can() {
        let values = tag(&["1995-03-01", "2000"]);

        assert_eq!(Value::Number(7).number(), Some(7));
        assert_eq!(Value::Clock(125).number(), Some(125));
        assert_eq!(Value::Clock(u64::MAX).number(), Some(i64::MAX));
        assert_eq!(Value::Text("3/12".into()).number(), Some(3));
        assert_eq!(Value::Text("x".into()).number(), None);
        assert_eq!(Value::Tag(&values).number(), Some(1995));
        assert_eq!(Value::Tag(&[]).number(), None);
    }

    #[test]
    fn a_value_becomes_text_borrowing_when_it_can() {
        let values = tag(&["a", "b"]);

        assert!(matches!(
            Value::Tag(&values[..1]).into_text(),
            Cow::Borrowed("a")
        ));
        assert_eq!(Value::Tag(&values).into_text(), "a, b");
        assert_eq!(Value::Number(5).into_text(), "5");
        assert_eq!(Value::Clock(61).into_text(), "1:01");
        assert!(matches!(
            Value::Text(Cow::Borrowed("t")).into_text(),
            Cow::Borrowed("t")
        ));
    }

    #[test]
    fn items_are_each_value_or_the_one_text() {
        let values = tag(&["a", "b"]);

        assert_eq!(Value::Tag(&values).items(), ["a", "b"]);
        assert_eq!(Value::Number(5).items(), ["5"]);
        assert_eq!(Value::Tag(&[]).items().len(), 0);
    }

    #[test]
    fn a_condition_is_present_and_empty_when_true() {
        assert_eq!(Value::when(true), Some(Value::Text("".into())));
        assert_eq!(Value::when(false), None);
        assert_eq!(Value::count(3), Value::Number(3));
        assert_eq!(Value::count(usize::MAX), Value::Number(i64::MAX));
    }
}
