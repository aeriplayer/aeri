//! Values: how a changed one is written, and above all a bracketed list, `[...]` or `{...}`,
//! changed element by element so that each keeps its own comments.

use toml::{Table, Value};

use super::{same, split_comments};

/// What happened to an element of the old list, or where a new one comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Kept(usize),
    /// The old element, and the new one it is now.
    Changed(usize, usize),
    Removed(usize),
    /// The new element.
    Added(usize),
}

/// How `old` became `new`: the most elements stay as they were, and between those, old and new are
/// paired in order.
pub(super) fn align(old: &[Value], new: &[Value]) -> Vec<Change> {
    // `common[i][j]` is how many elements `old[i..]` and `new[j..]` have in common, in order.
    let mut common = vec![vec![0_usize; new.len() + 1]; old.len() + 1];
    for (i, a) in old.iter().enumerate().rev() {
        for (j, b) in new.iter().enumerate().rev() {
            common[i][j] = if same(a, b) {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }

    let mut kept = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if same(&old[i], &new[j]) {
            kept.push((i, j));
            i += 1;
            j += 1;
        } else if common[i + 1][j] == common[i][j] {
            // Nothing is lost by passing over the old one.
            i += 1;
        } else {
            j += 1;
        }
    }

    let mut changes = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (next_i, next_j) in kept.into_iter().chain([(old.len(), new.len())]) {
        while i < next_i && j < next_j {
            changes.push(Change::Changed(i, j));
            i += 1;
            j += 1;
        }
        changes.extend((i..next_i).map(Change::Removed));
        changes.extend((j..next_j).map(Change::Added));
        if next_i < old.len() {
            changes.push(Change::Kept(next_i));
        }
        (i, j) = (next_i + 1, next_j + 1);
    }
    changes
}

/// The text for `new` where `node`, which reads as `old`, stands in `text`.
pub(super) fn value(
    text: &str,
    node: &toml_edit::Value,
    old: &Value,
    new: &Value,
) -> Option<String> {
    let span = node.span()?;
    if same(old, new) {
        return text.get(span).map(str::to_owned);
    }
    match (node, old, new) {
        (toml_edit::Value::Array(array), Value::Array(old), Value::Array(new)) => {
            let nodes: Vec<&toml_edit::Value> = array.iter().collect();
            let ends = nodes
                .iter()
                .map(|node| Some(node.span()?.end))
                .collect::<Option<Vec<_>>>()?;
            let list = List::read(text.get(span.clone())?, span.start, &ends)?;
            let mut out = Vec::new();
            for change in align(old, new) {
                out.push(match change {
                    Change::Kept(i) => Element::Old(i, None),
                    Change::Removed(i) => Element::Gone(i),
                    Change::Added(j) => Element::New(render(new.get(j)?)),
                    Change::Changed(i, j) => {
                        let node = nodes.get(i)?;
                        let body = value(text, node, old.get(i)?, new.get(j)?)?;
                        Element::Old(i, Some(body))
                    }
                });
            }
            Some(list.write(out))
        }
        (toml_edit::Value::InlineTable(table), Value::Table(old), Value::Table(new)) => {
            let mut entries: Vec<(Vec<&str>, &toml_edit::Value)> = table
                .get_values()
                .into_iter()
                .map(|(keys, node)| (keys.iter().map(|key| key.get()).collect(), node))
                .collect();
            entries.sort_by_key(|(_, node)| node.span().map(|span| span.end));
            let ends = entries
                .iter()
                .map(|(_, node)| Some(node.span()?.end))
                .collect::<Option<Vec<_>>>()?;
            let list = List::read(text.get(span.clone())?, span.start, &ends)?;

            let mut out = Vec::new();
            for (i, (path, node)) in entries.iter().enumerate() {
                out.push(match (get(old, path), get(new, path)) {
                    (Some(was), Some(is)) => {
                        // The key as it is spelled, then the value.
                        let key = list.elements.get(i)?.body;
                        let value_start = node.span()?.start - span.start;
                        let key =
                            key.get(..value_start.checked_sub(list.elements.get(i)?.start)?)?;
                        Element::Old(i, Some(format!("{key}{}", value(text, node, was, is)?)))
                    }
                    _ => Element::Gone(i),
                });
            }
            let paths: Vec<&[&str]> = entries.iter().map(|(path, _)| path.as_slice()).collect();
            added(&mut out, &mut Vec::new(), &paths, new, new);
            Some(list.write(out))
        }
        _ => Some(render(new)),
    }
}

fn get<'t>(table: &'t Table, path: &[&str]) -> Option<&'t Value> {
    let (first, rest) = path.split_first()?;
    let value = table.get(*first)?;
    if rest.is_empty() {
        Some(value)
    } else {
        get(value.as_table()?, rest)
    }
}

/// The entries of `table`, at `prefix` in `root`, that no entry of the inline table already says.
fn added<'t>(
    out: &mut Vec<Element>,
    prefix: &mut Vec<&'t str>,
    paths: &[&[&str]],
    root: &Table,
    table: &'t Table,
) {
    for (name, value) in table {
        prefix.push(name);
        if !paths.contains(&prefix.as_slice()) {
            // A table that dotted keys already open, and go on holding, takes more of them.
            let open = paths
                .iter()
                .any(|path| path.starts_with(prefix) && get(root, path).is_some());
            match value {
                Value::Table(inner) if open => added(out, prefix, paths, root, inner),
                _ => {
                    let key: Vec<String> = prefix
                        .iter()
                        .map(|name| toml_edit::Key::new(*name).to_string())
                        .collect();
                    out.push(Element::New(format!(
                        "{} = {}",
                        key.join("."),
                        render(value)
                    )));
                }
            }
        }
        prefix.pop();
    }
}

/// `value` written afresh, on one line.
pub(in super::super) fn render(value: &Value) -> String {
    build(value).to_string()
}

fn build(value: &Value) -> toml_edit::Value {
    match value {
        Value::String(value) => value.as_str().into(),
        Value::Integer(value) => (*value).into(),
        Value::Float(value) => (*value).into(),
        Value::Boolean(value) => (*value).into(),
        Value::Datetime(value) => (*value).into(),
        Value::Array(values) => values
            .iter()
            .map(build)
            .collect::<toml_edit::Array>()
            .into(),
        Value::Table(table) => table
            .iter()
            .map(|(name, value)| (name.as_str(), build(value)))
            .collect::<toml_edit::InlineTable>()
            .into(),
    }
}

/// An element of a list as it is written.
#[derive(Debug)]
struct Written<'t> {
    /// The comments and space above it.
    lead: &'t str,
    /// Where it starts, from the opening bracket.
    start: usize,
    body: &'t str,
    /// What is between it and its comma.
    gap: &'t str,
    /// What follows the comma on the same line, with the end of that line.
    tail: &'t str,
}

#[derive(Debug)]
struct List<'t> {
    open: &'t str,
    /// What follows the opening bracket on its line, with the end of that line.
    head: &'t str,
    elements: Vec<Written<'t>>,
    trailing_comma: bool,
    /// What is between the last element's line and the closing bracket.
    closing: &'t str,
    close: &'t str,
}

/// An element of the new list.
#[derive(Debug)]
enum Element {
    /// An old one, with its new text if it changed.
    Old(usize, Option<String>),
    Gone(usize),
    New(String),
}

/// How much of `text` is space, commas and comments.
fn trivia(text: &str) -> usize {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\n', ',']);
        if !rest.starts_with('#') {
            return text.len() - rest.len();
        }
        rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
    }
}

/// Where the comma is in space and comments.
fn comma(text: &str) -> Option<usize> {
    let mut comment = false;
    text.find(|character| {
        match character {
            '#' => comment = true,
            '\n' => comment = false,
            _ => {}
        }
        character == ',' && !comment
    })
}

/// The rest of a line, and what comes after it.
fn line(text: &str) -> (&str, &str) {
    text.split_at(text.find('\n').map_or(0, |at| at + 1))
}

impl<'t> List<'t> {
    /// Reads the list that is `text`, which starts at `offset` in its file and whose elements end
    /// at `ends` there.
    fn read(text: &'t str, offset: usize, ends: &[usize]) -> Option<Self> {
        let inside_end = text.len().checked_sub(1)?;
        let open = text.get(..1)?;
        let close = text.get(inside_end..)?;

        let first = text.get(1..inside_end)?;
        let (head, mut lead) = line(first.get(..trivia(first))?);
        let mut at = 1 + trivia(first);

        let mut elements = Vec::with_capacity(ends.len());
        let mut closing = lead;
        let mut trailing_comma = false;
        for (index, end) in ends.iter().enumerate() {
            let end = end.checked_sub(offset)?;
            let body = text.get(at..end)?;
            let rest = text.get(end..inside_end)?;
            let between = rest.get(..trivia(rest))?;
            let comma = comma(between);
            let (gap, after) = match comma {
                Some(comma) => (between.get(..comma)?, between.get(comma + 1..)?),
                None => ("", between),
            };
            let (tail, next) = line(after);
            elements.push(Written {
                lead,
                start: at,
                body,
                gap,
                tail,
            });
            lead = next;
            at = end + between.len();
            if index + 1 == ends.len() {
                trailing_comma = comma.is_some();
                closing = next;
            }
        }
        if ends.is_empty() {
            closing = lead;
        }
        Some(Self {
            open,
            head,
            elements,
            trailing_comma,
            closing,
            close,
        })
    }

    /// The list holding `elements`, spaced as this one is.
    fn write(&self, elements: Vec<Element>) -> String {
        let plain = |lead: &str| !lead.contains(['\n', '#']);
        // Whether a new element gets a line of its own, as the last one has.
        let multiline = self
            .elements
            .last()
            .map_or(!self.head.is_empty(), |element| {
                element.tail.ends_with('\n')
            });
        let next_space = self.elements.get(1).map_or(" ", |element| element.lead);
        let indent = self.elements.last().map_or("  ", |element| {
            &element.lead[element.lead.rfind('\n').map_or(0, |at| at + 1)..]
        });
        let first_space = self
            .elements
            .first()
            .map_or(if multiline { indent } else { "" }, |element| element.lead);

        let mut out = Vec::new();
        // Comments that a removed element did not take with it.
        let mut left = String::new();
        for element in elements {
            let (lead, body, gap, tail) = match element {
                Element::Gone(index) => {
                    left.push_str(split_comments(self.elements[index].lead).0);
                    continue;
                }
                Element::Old(index, body) => {
                    let old = &self.elements[index];
                    let body = body.unwrap_or_else(|| old.body.to_owned());
                    (old.lead, body, old.gap, old.tail)
                }
                Element::New(body) if multiline => (indent, body, "", "\n"),
                Element::New(body) => (next_space, body, "", ""),
            };
            // Space on one line goes by place, not by element.
            let space = if !plain(lead) {
                lead
            } else if out.is_empty() {
                if plain(first_space) {
                    first_space
                } else {
                    lead
                }
            } else if !multiline && plain(next_space) {
                next_space
            } else {
                lead
            };
            left.push_str(space);
            left.push_str(&body);
            out.push((std::mem::take(&mut left), gap, tail));
        }

        let mut text = format!("{}{}", self.open, self.head);
        let count = out.len();
        for (index, (start, gap, tail)) in out.into_iter().enumerate() {
            text.push_str(&start);
            text.push_str(gap);
            if index + 1 < count || self.trailing_comma {
                text.push(',');
            }
            text.push_str(tail);
        }
        text.push_str(&left);
        if count == 0 && plain(&text[1..]) && plain(self.closing) {
            text.truncate(1);
        } else if self.elements.is_empty() && self.open == "{" && plain(&text[1..]) {
            // With nothing to copy the spacing of, the usual one.
            text.insert(1, ' ');
            text.push(' ');
        } else {
            text.push_str(self.closing);
        }
        text.push_str(self.close);
        text
    }
}
