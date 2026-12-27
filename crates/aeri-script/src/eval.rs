//! Evaluating an expression against a track.
//!
//! Nothing here can fail: an argument that is missing, or is not a number where one is needed,
//! makes the call's result missing, which a format renders as nothing. `if`, `and`, `or` and `not`
//! are the exceptions, since they ask whether a value is present.

use std::borrow::Cow;

use aeri_core::Track;

use crate::function::Function;
use crate::text::{self, Side};
use crate::tree::{Expr, Field, Property};
use crate::value::Value;

/// The widest `pad`, `pad_left` and `num` will make a text; a wider one is missing. A format cannot
/// be made to build a gigabyte string for every row.
const MAX_WIDTH: usize = 4_096;

/// What `expr` is for `track`, or `None` when it is missing.
pub(crate) fn eval<'a>(expr: &'a Expr, track: &'a Track) -> Option<Value<'a>> {
    match expr {
        Expr::Field(Field::Tag(name)) => {
            let values = track.tags.get(name.as_str());
            (!values.is_empty()).then_some(Value::Tag(values))
        }
        Expr::Field(Field::Property(property)) => property_value(track, *property),
        Expr::Text(text) => Some(Value::Text(Cow::Borrowed(text))),
        Expr::Number(number) => Some(Value::Number(*number)),
        Expr::Or(terms) => terms.iter().find_map(|term| eval(term, track)),
        Expr::Call(function, args) => call(*function, args, track),
    }
}

/// What `property` is for `track`, or `None` when the track does not say.
fn property_value(track: &Track, property: Property) -> Option<Value<'_>> {
    let properties = &track.properties;
    let seconds = || {
        properties.duration.map(|length| {
            length
                .as_secs()
                .saturating_add(u64::from(length.subsec_millis() >= 500))
        })
    };
    let file = track.source.file();
    let number = |count: u32| Value::Number(i64::from(count));
    match property {
        Property::Path => file.map(|path| Value::Text(path.to_string_lossy())),
        Property::Filename => file
            .and_then(|path| path.file_stem())
            .map(|name| Value::Text(name.to_string_lossy())),
        Property::Ext => file
            .and_then(|path| path.extension())
            .map(|extension| Value::Text(Cow::Owned(extension.to_string_lossy().to_lowercase()))),
        Property::Directory => file
            .and_then(|path| path.parent())
            .and_then(|parent| parent.file_name())
            .map(|name| Value::Text(name.to_string_lossy())),
        Property::Length => seconds().map(Value::Clock),
        Property::LengthSeconds => {
            seconds().map(|seconds| Value::Number(i64::try_from(seconds).unwrap_or(i64::MAX)))
        }
        Property::SampleRate => properties.sample_rate.map(|rate| number(rate.get())),
        Property::Channels => properties
            .channels
            .map(|channels| number(u32::from(channels.get()))),
        Property::BitDepth => properties
            .bit_depth
            .map(|bits| number(u32::from(bits.get()))),
        Property::Bitrate => properties.bitrate_kbps.map(|kbps| number(kbps.get())),
        Property::Codec => properties
            .codec
            .map(|codec| Value::Text(Cow::Borrowed(codec.name()))),
        Property::PlayCount => Some(Value::Number(
            i64::try_from(track.play_count()).unwrap_or(i64::MAX),
        )),
        Property::LastPlayed => track.plays.as_ref().map(|plays| Value::Time(&plays.last)),
    }
}

fn call<'a>(function: Function, args: &'a [Expr], track: &'a Track) -> Option<Value<'a>> {
    let arg = |index: usize| args.get(index).and_then(|expr| eval(expr, track));
    let number = |index: usize| arg(index)?.number();
    let string = |index: usize| arg(index).map(Value::into_text);

    match function {
        Function::If => {
            if arg(0).is_some() {
                arg(1)
            } else {
                arg(2)
            }
        }
        Function::And => Value::when(args.iter().all(|expr| eval(expr, track).is_some())),
        Function::Or => Value::when(args.iter().any(|expr| eval(expr, track).is_some())),
        Function::Not => Value::when(arg(0).is_none()),
        Function::Eq => {
            let (a, b) = (string(0)?, string(1)?);
            Value::when(aeri_core::fold(&a) == aeri_core::fold(&b))
        }
        Function::Gt => Value::when(number(0)? > number(1)?),
        Function::Lt => Value::when(number(0)? < number(1)?),

        Function::Join => join(args, track),
        Function::First => arg(0)?.items().into_iter().next().map(Value::Text),
        Function::Nth => {
            let position = usize::try_from(number(1)?.checked_sub(1)?).ok()?;
            arg(0)?.items().into_iter().nth(position).map(Value::Text)
        }
        Function::Count => Some(Value::count(arg(0)?.items().len())),

        Function::Upper => Some(Value::owned(string(0)?.to_uppercase())),
        Function::Lower => Some(Value::owned(string(0)?.to_lowercase())),
        Function::Caps => Some(Value::owned(text::caps(&string(0)?))),
        Function::Trim => Some(Value::Text(match string(0)? {
            Cow::Borrowed(text) => Cow::Borrowed(text.trim()),
            Cow::Owned(text) => Cow::Owned(text.trim().to_owned()),
        })),
        Function::Left => Some(Value::owned(text::left(&string(0)?, count(number(1)?)))),
        Function::Right => Some(Value::owned(text::right(&string(0)?, count(number(1)?)))),
        Function::Pad => padded(args, track, Side::After),
        Function::PadLeft => padded(args, track, Side::Before),
        Function::Replace => {
            let (text, from, to) = (string(0)?, string(1)?, string(2)?);
            Some(if from.is_empty() {
                Value::Text(text)
            } else {
                Value::owned(text.replace(&*from, &to))
            })
        }
        Function::Len => Some(Value::count(string(0)?.chars().count())),
        Function::StripPrefix => prefix(args, track, false),
        Function::SwapPrefix => prefix(args, track, true),
        Function::Abbr => Some(Value::owned(text::abbr(&string(0)?))),

        Function::Num => {
            let width = count(number(1)?);
            if width > MAX_WIDTH {
                return None;
            }
            Some(Value::owned(format!("{:0width$}", number(0)?)))
        }
        Function::Add => Some(Value::Number(number(0)?.saturating_add(number(1)?))),
        Function::Sub => Some(Value::Number(number(0)?.saturating_sub(number(1)?))),
        Function::Mul => Some(Value::Number(number(0)?.saturating_mul(number(1)?))),
        Function::Div => {
            let (a, b) = (number(0)?, number(1)?);
            (b != 0).then(|| Value::Number(a.saturating_div(b)))
        }
        Function::Mod => {
            let (a, b) = (number(0)?, number(1)?);
            (b != 0).then(|| Value::Number(a.wrapping_rem(b)))
        }
        Function::Min => Some(Value::Number(number(0)?.min(number(1)?))),
        Function::Max => Some(Value::Number(number(0)?.max(number(1)?))),

        Function::Year => Some(Value::Number(date(arg(0)?)?.year)),
        Function::Month => Some(Value::Number(date(arg(0)?)?.month?)),
        Function::Day => Some(Value::Number(date(arg(0)?)?.day?)),
    }
}

/// `join(values, separator[, last_separator])`.
fn join<'a>(args: &'a [Expr], track: &'a Track) -> Option<Value<'a>> {
    let arg = |index: usize| args.get(index).and_then(|expr| eval(expr, track));
    let items = arg(0)?.items();
    let separator = arg(1)?.into_text();
    let last = if args.len() > 2 {
        arg(2)?.into_text()
    } else {
        separator.clone()
    };
    let mut out = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(if index + 1 == items.len() {
                &last
            } else {
                &separator
            });
        }
        out.push_str(item);
    }
    Some(Value::owned(out))
}

/// `strip_prefix` and, with `swap`, `swap_prefix`: the text, then the prefixes to look for.
fn prefix<'a>(args: &'a [Expr], track: &'a Track, swap: bool) -> Option<Value<'a>> {
    let text = eval(args.first()?, track)?.into_text();
    let prefixes = prefixes(args, track)?;
    Some(Value::Text(match text::split_prefix(&text, &prefixes) {
        Some((word, rest)) if swap => Cow::Owned(format!("{rest}, {word}")),
        Some((_, rest)) => Cow::Owned(rest.to_owned()),
        None => text,
    }))
}

/// The date a value holds, which for several values is the first one's.
fn date(value: Value<'_>) -> Option<text::Date> {
    text::date(&value.items().into_iter().next()?)
}

/// A count from a number: negative is none, and too large for the platform is the most there is.
fn count(number: i64) -> usize {
    usize::try_from(number.max(0)).unwrap_or(usize::MAX)
}

/// `pad` and `pad_left`: the text, the width, and the optional fill character, whose first
/// character is used and which is a space when empty.
fn padded<'a>(args: &'a [Expr], track: &'a Track, side: Side) -> Option<Value<'a>> {
    let arg = |index: usize| args.get(index).and_then(|expr| eval(expr, track));
    let text = arg(0)?.into_text();
    let width = count(arg(1)?.number()?);
    if width > MAX_WIDTH {
        return None;
    }
    let fill = if args.len() > 2 {
        arg(2)?.into_text().chars().next().unwrap_or(' ')
    } else {
        ' '
    };
    Some(Value::owned(text::pad(&text, width, fill, side)))
}

/// The prefixes a call names after its text, or the defaults when it names none.
fn prefixes<'a>(args: &'a [Expr], track: &'a Track) -> Option<Vec<Cow<'a, str>>> {
    let named = args.get(1..).unwrap_or_default();
    if named.is_empty() {
        return Some(text::DEFAULT_PREFIXES.map(Cow::Borrowed).to_vec());
    }
    named
        .iter()
        .map(|expr| eval(expr, track).map(Value::into_text))
        .collect()
}

#[cfg(test)]
mod tests;
