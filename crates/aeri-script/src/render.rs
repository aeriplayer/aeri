//! Rendering a format against a track.
//!
//! Rendering cannot fail: a field that is missing renders as nothing, and the one thing a
//! format can leave out, a section, is left out whole.

use aeri_core::Track;

use crate::eval::eval;
use crate::format::Format;
use crate::tree::{Expr, Node};
use crate::value::{Value, put};

impl Format {
    /// Appends the rendering of `track` to `out`.
    ///
    /// Never fails: a missing value renders as nothing. `out` is not cleared, so one buffer can
    /// hold a row of columns, or be reused by clearing it first.
    pub fn render_into(&self, track: &Track, out: &mut String) {
        render_nodes(&self.nodes, track, out, &put);
    }

    /// The rendering of `track`.
    #[must_use]
    pub fn render(&self, track: &Track) -> String {
        let mut out = String::new();
        self.render_into(track, &mut out);
        out
    }

    /// The rendering of `track`, with what each `{…}` gives passed through `show` and the
    /// format's own text left as it is.
    ///
    /// `show` gets the finished value, so it changes neither what a function computes nor which
    /// sections are shown.
    #[must_use]
    pub fn render_with(&self, track: &Track, show: impl Fn(&str) -> String) -> String {
        let mut out = String::new();
        render_nodes(&self.nodes, track, &mut out, &|out, value| {
            out.push_str(&show(&value.to_string()));
        });
        out
    }
}

/// Renders `nodes` onto `out`, writing each value that is present with `insert`.
fn render_nodes(
    nodes: &[Node],
    track: &Track,
    out: &mut String,
    insert: &impl Fn(&mut String, &Value<'_>),
) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Expr(expr) => {
                if let Some(value) = eval(expr, track) {
                    insert(out, &value);
                }
            }
            Node::Section(inside) => {
                if inside.iter().all(|node| shown(node, track)) {
                    render_nodes(inside, track, out, insert);
                }
            }
        }
    }
}

/// Whether `node` lets the section around it show: an expression must be present, and text and
/// nested sections never hide the section they are in.
pub(crate) fn shown(node: &Node, track: &Track) -> bool {
    match node {
        Node::Expr(expr) => present(expr, track),
        Node::Text(_) | Node::Section(_) => true,
    }
}

fn present(expr: &Expr, track: &Track) -> bool {
    eval(expr, track).is_some()
}

#[cfg(test)]
mod tests;
