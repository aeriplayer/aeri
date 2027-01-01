//! A value that moves, deeper, shallower or to another list, takes its text and comments with it.
//!
//! Before anything is spliced, each value that does not stay where it is is picked up as it is
//! written ([`Moves::new`]). Whatever is then written somewhere new takes that text if it is the
//! same value, whole or as a part of something written afresh.

use std::fmt::Write as _;

use toml::{Table, Value};
use toml_edit::Key;

use super::list::{self, Change};
use super::{Statement, Step, dotted_keys, same, split_comments, step};

/// Something written on lines of its own or in a list, with the comments that go with it.
#[derive(Debug, Clone, Default)]
pub(super) struct Piece {
    /// The comment lines above it.
    pub(super) lead: Vec<String>,
    /// A value, or a `key = value`.
    pub(super) body: String,
    /// The comment after it on its line.
    pub(super) comment: Option<String>,
}

impl Piece {
    pub(super) fn bare(body: String) -> Self {
        Self {
            body,
            ..Self::default()
        }
    }

    /// Under the comment lines `lead`, with the comments of `after` beside it. Of several after
    /// it, only the last can stay on its line.
    pub(super) fn commented(body: String, mut lead: Vec<String>, after: &[&str]) -> Self {
        let mut after: Vec<String> = after.iter().copied().flat_map(comments).collect();
        let comment = after.pop();
        lead.extend(after);
        Self {
            lead,
            body,
            comment,
        }
    }

    pub(super) fn commentless(&self) -> bool {
        self.lead.is_empty() && self.comment.is_none()
    }

    /// `key = ` put before the value.
    pub(super) fn keyed(mut self, key: &str) -> Self {
        self.body.insert_str(0, key);
        self
    }

    /// It on lines of its own.
    pub(super) fn lines(&self, indent: &str) -> String {
        let mut out = String::new();
        for line in &self.lead {
            let _ = writeln!(out, "{indent}{line}");
        }
        let _ = write!(out, "{indent}{}", self.body);
        if let Some(comment) = &self.comment {
            let _ = write!(out, " {comment}");
        }
        out.push('\n');
        out
    }
}

/// A value as it is to be written.
#[derive(Debug, Clone)]
pub(super) struct Fragment {
    pub(super) piece: Piece,
    /// For a table, each of its `key = value`, to write as lines under a header.
    pub(super) entries: Option<Vec<Piece>>,
    /// The comment lines under the last of them.
    pub(super) below: Vec<String>,
}

impl Fragment {
    fn value(piece: Piece) -> Self {
        Self {
            piece,
            entries: None,
            below: Vec::new(),
        }
    }

    fn list(items: &[Piece]) -> Self {
        Self::value(Piece::bare(bracketed("[", "]", "", items)))
    }

    fn table(entries: Vec<Piece>) -> Self {
        Self {
            piece: Piece::bare(bracketed("{", "}", " ", &entries)),
            entries: Some(entries),
            below: Vec::new(),
        }
    }
}

/// On one line as [`list::render`] writes it, unless an item needs lines of its own.
fn bracketed(open: &str, close: &str, space: &str, items: &[Piece]) -> String {
    if items.is_empty() {
        return format!("{open}{close}");
    }
    let one_line = items
        .iter()
        .all(|item| item.commentless() && !item.body.contains('\n'));
    if one_line {
        let bodies: Vec<&str> = items.iter().map(|item| item.body.as_str()).collect();
        return format!("{open}{space}{}{space}{close}", bodies.join(", "));
    }
    let mut out = format!("{open}\n");
    for item in items {
        let mut item = item.clone();
        item.body.push(',');
        out.push_str(&item.lines("    "));
    }
    out.push_str(close);
    out
}

/// The comments in text that holds nothing but space, commas and comments.
fn comments(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.find('#').and_then(|at| line.get(at..)))
        .map(str::to_owned)
        .collect()
}

/// The comment lines of `lead` that are not set apart by a blank line from what follows.
pub(super) fn attached(lead: &str) -> Vec<String> {
    comments(split_comments(lead).1)
}

/// Every comment line in text that holds nothing but space, commas and comments, with an empty
/// one where a blank line sets it apart from what follows.
pub(super) fn loose(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.split_inclusive('\n') {
        match line.find('#').and_then(|at| line.get(at..)) {
            Some(comment) => lines.push(comment.trim_end().to_owned()),
            None if line.ends_with('\n') && lines.last().is_some_and(|last| !last.is_empty()) => {
                lines.push(String::new());
            }
            None => {}
        }
    }
    lines
}

/// Whether a value says enough to be known again in another place: a table or a string does, and
/// so does a list of them. Numbers, and lists of them, are too often alike by chance.
fn followed(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Array(items) => items.iter().any(followed),
        Value::Table(table) => !table.is_empty(),
        _ => false,
    }
}

fn count_in(table: &Table, value: &Value) -> usize {
    table.values().map(|item| count(item, value)).sum()
}

fn count(item: &Value, value: &Value) -> usize {
    usize::from(same(item, value))
        + match item {
            Value::Array(items) => items.iter().map(|item| count(item, value)).sum(),
            Value::Table(table) => count_in(table, value),
            _ => 0,
        }
}

/// A value being picked up: the keys that lead to it, and where it is written.
struct Place<'d> {
    path: Vec<Step>,
    source: Source<'d>,
}

#[derive(Clone, Copy)]
enum Source<'d> {
    /// In a value, with the comments around it there.
    Node(&'d toml_edit::Value, &'d Piece),
    /// In the statements under a path.
    Statements,
}

/// What moves from the old table to the new one.
#[derive(Debug)]
pub(super) struct Moves<'a> {
    old: &'a Table,
    new: &'a Table,
    found: Vec<Option<(&'a Value, Fragment)>>,
}

impl<'a> Moves<'a> {
    pub(super) fn new(
        text: &str,
        statements: &[Statement<'_>],
        old: &'a Table,
        new: &'a Table,
    ) -> Self {
        let mut moves = Self {
            old,
            new,
            found: Vec::new(),
        };
        let file = File { text, statements };
        for (name, value) in old {
            let place = Place {
                path: vec![Step::Key(name.clone())],
                source: Source::Statements,
            };
            moves.pick_up(file, place, value, new.get(name));
        }
        moves
    }

    /// Whether the table or list `new` in the place of `old` is a move, of the one out or of the
    /// other in, and not an edit of what is there.
    pub(super) fn replaced(&self, old: &Value, new: &Value) -> bool {
        let moved = |value: &Value| !value.is_str() && followed(value);
        // Still as often in the file: it went elsewhere. Not more often: it came from elsewhere.
        (moved(old) && count_in(self.new, old) >= count_in(self.old, old))
            || (moved(new) && count_in(self.old, new) >= count_in(self.new, new))
    }

    /// Picks up `old`, and what is in it, unless `new` in its place is the same.
    fn pick_up(
        &mut self,
        file: File<'_, '_>,
        place: Place<'_>,
        old: &'a Value,
        new: Option<&'a Value>,
    ) {
        let Place { path, source } = place;
        if new.is_some_and(|new| same(old, new)) {
            return;
        }
        // A value written as a statement is read from its node from here on.
        let statement = matches!(source, Source::Statements)
            .then(|| file.entry(&path))
            .flatten();
        let around = statement.map(|(index, _)| file.around(index));
        let source = match (statement, &around) {
            (Some((_, node)), Some(around)) => Source::Node(node, around),
            _ => source,
        };

        let edited = new.filter(|new| {
            matches!(
                (old, new),
                (Value::Table(_), Value::Table(_)) | (Value::Array(_), Value::Array(_))
            ) && !self.replaced(old, new)
        });
        // A string under a key is part of its table: only one in a list moves by itself.
        let alone = !matches!(old, Value::String(_)) || matches!(path.last(), Some(Step::Index(_)));
        if edited.is_none() && followed(old) && alone {
            // A header that stays, for the table that takes this one's place, keeps its comments.
            let header_stays =
                matches!(path.last(), Some(Step::Key(_))) && matches!(new, Some(Value::Table(_)));
            let fragment = match source {
                Source::Node(node, around) => from_node(file.text, node, old, around),
                Source::Statements => file.fragment(&path, old, !header_stays),
            };
            if let Some(fragment) = fragment {
                self.found.push(Some((old, fragment)));
            }
        }
        // What is still as often in the file moves whole: its parts go along, and are no one
        // else's to take. An array of tables is the exception: under its new name each element gets
        // a header of its own, and so is taken by itself.
        let headers = matches!((source, old), (Source::Statements, Value::Array(_)));
        if !headers && followed(old) && count_in(self.new, old) >= count_in(self.old, old) {
            return;
        }

        let place = Place { path, source };
        match old {
            Value::Table(table) => {
                self.pick_up_entries(file, &place, table, edited.and_then(Value::as_table));
            }
            Value::Array(items) => {
                self.pick_up_items(file, &place, items, edited.and_then(Value::as_array));
            }
            _ => {}
        }
    }

    /// [`pick_up`](Self::pick_up) for each value of a table, which is `new` if it is edited.
    fn pick_up_entries(
        &mut self,
        file: File<'_, '_>,
        place: &Place<'_>,
        table: &'a Table,
        new: Option<&'a Table>,
    ) {
        let parts = match place.source {
            Source::Node(node, _) => node
                .as_inline_table()
                .and_then(|node| list::entries(file.text, node)),
            Source::Statements => None,
        };
        for (name, value) in table {
            let part = parts.as_ref().and_then(|parts| {
                parts
                    .iter()
                    .find(|(keys, ..)| keys.as_slice() == [name.as_str()])
            });
            let inner = Place {
                path: step(&place.path, Step::Key(name.clone())),
                source: part.map_or(Source::Statements, |(_, node, around)| {
                    Source::Node(node, around)
                }),
            };
            self.pick_up(file, inner, value, new.and_then(|new| new.get(name)));
        }
    }

    /// [`pick_up`](Self::pick_up) for each item of a list that does not stay, which is `new` if
    /// it is edited.
    fn pick_up_items(
        &mut self,
        file: File<'_, '_>,
        place: &Place<'_>,
        items: &'a [Value],
        new: Option<&'a Vec<Value>>,
    ) {
        let parts = match place.source {
            Source::Node(node, _) => node
                .as_array()
                .and_then(|node| list::items(file.text, node)),
            Source::Statements => None,
        };
        let every = || (0..items.len()).map(|from| (from, None)).collect();
        let going: Vec<(usize, Option<&Value>)> = new.map_or_else(every, |new| {
            list::align(self, items, new)
                .into_iter()
                .filter_map(|change| match change {
                    Change::Changed(from, to) => Some((from, new.get(to))),
                    Change::Removed(from) => Some((from, None)),
                    Change::Kept(_) | Change::Added(_) => None,
                })
                .collect()
        });
        for (from, new) in going {
            let Some(value) = items.get(from) else {
                continue;
            };
            let part = parts.as_ref().and_then(|parts| parts.get(from));
            let inner = Place {
                path: step(&place.path, Step::Index(from)),
                source: part.map_or(Source::Statements, |(node, around)| {
                    Source::Node(node, around)
                }),
            };
            self.pick_up(file, inner, value, new);
        }
    }

    /// The text of `value` if it was picked up, and no other has taken it.
    fn take(&mut self, value: &Value) -> Option<Fragment> {
        let found = self
            .found
            .iter_mut()
            .find(|found| found.as_ref().is_some_and(|(it, _)| same(it, value)))?;
        found.take().map(|(_, fragment)| fragment)
    }

    /// `value` as an item of a list, where it was not before.
    pub(super) fn item(&mut self, value: &Value) -> Fragment {
        self.take(value).unwrap_or_else(|| self.fresh(value))
    }

    /// `value` as it is to be written under a key that did not have it.
    pub(super) fn write(&mut self, value: &Value) -> Fragment {
        // A string that left a list is no key's.
        if value.is_str() {
            return self.fresh(value);
        }
        self.item(value)
    }

    fn fresh(&mut self, value: &Value) -> Fragment {
        match value {
            Value::Array(items) => {
                let items: Vec<Piece> = items.iter().map(|item| self.item(item).piece).collect();
                Fragment::list(&items)
            }
            Value::Table(table) => Fragment::table(
                table
                    .iter()
                    .map(|(name, value)| {
                        let key = format!("{} = ", Key::new(name));
                        self.write(value).piece.keyed(&key)
                    })
                    .collect(),
            ),
            other => Fragment::value(Piece::bare(list::render(other))),
        }
    }
}

/// The file's text and where its statements are.
#[derive(Clone, Copy)]
struct File<'a, 'd> {
    text: &'a str,
    statements: &'a [Statement<'d>],
}

impl<'d> File<'_, 'd> {
    /// The `key = value` that is `path`.
    fn entry(self, path: &[Step]) -> Option<(usize, &'d toml_edit::Value)> {
        self.statements
            .iter()
            .enumerate()
            .find_map(|(index, statement)| {
                (statement.path == path).then_some((index, statement.value?))
            })
    }

    /// The comments above a statement and on its line.
    fn around(self, index: usize) -> Piece {
        let line_after = |at: usize| {
            self.text
                .get(at..)
                .and_then(|rest| rest.split('\n').next())
                .unwrap_or("")
        };
        let Some(statement) = self.statements.get(index) else {
            return Piece::default();
        };
        let above = index
            .checked_sub(1)
            .and_then(|above| self.statements.get(above));
        // What is between the statements, less the end of the line the one above is on.
        let lead = above
            .map_or_else(
                || self.text.get(..statement.span.start),
                |above| {
                    let between = self.text.get(above.span.end..statement.span.start)?;
                    Some(between.split_once('\n')?.1)
                },
            )
            .unwrap_or("");
        let after = line_after(statement.span.end);
        Piece::commented(String::new(), attached(lead), &[after])
    }

    /// The table or array of tables that the statements under `path` make. `commented` says
    /// whether the comments of its own header go with it.
    fn fragment(self, path: &[Step], value: &Value, commented: bool) -> Option<Fragment> {
        match value {
            Value::Table(table) => {
                let mut entries = Vec::new();
                for (name, value) in table {
                    let child = step(path, Step::Key(name.clone()));
                    let sections = self.statements.iter().any(|statement| {
                        statement.value.is_none() && statement.path.starts_with(&child)
                    });
                    if sections {
                        let fragment = self.fragment(&child, value, true)?;
                        let key = format!("{} = ", Key::new(name));
                        entries.push(fragment.piece.keyed(&key));
                        continue;
                    }
                    // One `key = value`, or the several that dotted keys make a table of.
                    for (index, statement) in self.statements.iter().enumerate() {
                        let Some(node) = statement.value else {
                            continue;
                        };
                        if !statement.path.starts_with(&child) {
                            continue;
                        }
                        let key = dotted_keys(statement.path.get(path.len()..)?)?.join(".");
                        let mut piece = self.around(index);
                        piece.body = format!("{key} = {}", self.text.get(node.span()?)?);
                        entries.push(piece);
                    }
                }
                // A dotted key inside an inline table makes a table that no statement says.
                if entries.is_empty() && !table.is_empty() {
                    return None;
                }
                let mut fragment = Fragment::table(entries);
                let header = self
                    .statements
                    .iter()
                    .position(|statement| statement.value.is_none() && statement.path == path);
                if let Some(header) = header.filter(|_| commented) {
                    let around = self.around(header);
                    fragment.piece.lead = around.lead;
                    fragment.piece.comment = around.comment;
                }
                Some(fragment)
            }
            Value::Array(items) => {
                let items = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let path = step(path, Step::Index(index));
                        Some(self.fragment(&path, item, true)?.piece)
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Fragment::list(&items))
            }
            _ => None,
        }
    }
}

/// `value` as `node` writes it, with the comments around it.
fn from_node(
    text: &str,
    node: &toml_edit::Value,
    value: &Value,
    around: &Piece,
) -> Option<Fragment> {
    let mut piece = around.clone();
    text.get(node.span()?)?.clone_into(&mut piece.body);
    let (entries, below) = match (node.as_inline_table(), value) {
        (Some(node), Value::Table(_)) => {
            let (entries, below) = list::lines(text, node)?;
            (Some(entries), below)
        }
        _ => (None, Vec::new()),
    };
    Some(Fragment {
        piece,
        entries,
        below,
    })
}
