//! Rendering a format against a track (ADR 0042, `docs/SCRIPTING.md`).
//!
//! Rendering cannot fail: a field that is missing renders as nothing, and the one thing a
//! format can leave out, a section, is left out whole.

use std::borrow::Cow;
use std::fmt::{self, Display, Write as _};

use aeri_core::Track;

use crate::format::Format;
use crate::tree::{Expr, Field, Node, Property};

impl Format {
    /// Appends the rendering of `track` to `out`.
    ///
    /// Never fails: a missing value renders as nothing. `out` is not cleared, so one buffer can
    /// hold a row of columns, or be reused by clearing it first.
    pub fn render_into(&self, track: &Track, out: &mut String) {
        render_nodes(&self.nodes, track, out);
    }

    /// The rendering of `track`.
    #[must_use]
    pub fn render(&self, track: &Track) -> String {
        let mut out = String::new();
        self.render_into(track, &mut out);
        out
    }
}

fn render_nodes(nodes: &[Node], track: &Track, out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Expr(expr) => render_expr(expr, track, out),
            Node::Section(inside) => {
                if inside.iter().all(|node| shown(node, track)) {
                    render_nodes(inside, track, out);
                }
            }
        }
    }
}

/// Whether `node` lets the section around it show: an expression must be present, and text and
/// nested sections never hide the section they are in.
fn shown(node: &Node, track: &Track) -> bool {
    match node {
        Node::Expr(expr) => present(expr, track),
        Node::Text(_) | Node::Section(_) => true,
    }
}

fn present(expr: &Expr, track: &Track) -> bool {
    match expr {
        Expr::Field(Field::Tag(name)) => !track.tags.get(name.as_str()).is_empty(),
        Expr::Field(Field::Property(property)) => value(track, *property).is_some(),
        Expr::Text(_) | Expr::Number(_) => true,
        Expr::Or(terms) => terms.iter().any(|term| present(term, track)),
    }
}

fn render_expr(expr: &Expr, track: &Track, out: &mut String) {
    match expr {
        Expr::Field(Field::Tag(name)) => {
            let mut values = track.tags.get(name.as_str()).iter();
            if let Some(first) = values.next() {
                out.push_str(first);
                for value in values {
                    out.push_str(", ");
                    out.push_str(value);
                }
            }
        }
        Expr::Field(Field::Property(property)) => {
            if let Some(value) = value(track, *property) {
                put(out, value);
            }
        }
        Expr::Text(text) => out.push_str(text),
        Expr::Number(number) => put(out, number),
        Expr::Or(terms) => {
            if let Some(term) = terms.iter().find(|term| present(term, track)) {
                render_expr(term, track, out);
            }
        }
    }
}

/// Writes `value` to `out`. Writing to a `String` cannot fail.
fn put(out: &mut String, value: impl Display) {
    let _ = write!(out, "{value}");
}

/// A property's value, which is either text or a number.
enum Value<'a> {
    Text(Cow<'a, str>),
    Number(u64),
    /// Whole seconds, shown as `m:ss`, or `h:mm:ss` from an hour up.
    Clock(u64),
}

impl Display for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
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

/// What `property` is for `track`, or `None` when the track does not say.
fn value(track: &Track, property: Property) -> Option<Value<'_>> {
    let properties = &track.properties;
    let seconds = || {
        properties.duration.map(|length| {
            length
                .as_secs()
                .saturating_add(u64::from(length.subsec_millis() >= 500))
        })
    };
    let file = track.source.file();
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
        Property::LengthSeconds => seconds().map(Value::Number),
        Property::SampleRate => properties
            .sample_rate
            .map(|rate| Value::Number(u64::from(rate.get()))),
        Property::Channels => properties
            .channels
            .map(|channels| Value::Number(u64::from(channels.get()))),
        Property::BitDepth => properties
            .bit_depth
            .map(|bits| Value::Number(u64::from(bits.get()))),
        Property::Bitrate => properties
            .bitrate_kbps
            .map(|kbps| Value::Number(u64::from(kbps.get()))),
        Property::Codec => properties
            .codec
            .map(|codec| Value::Text(Cow::Borrowed(codec.name()))),
    }
}

#[cfg(test)]
mod tests;
