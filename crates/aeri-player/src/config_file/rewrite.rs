//! Changes the text of a TOML file so that it reads as another table, touching as little as it
//! can.
//!
//! `toml_edit` says where everything is, and the text is spliced there, so that what is not
//! changed is the same bytes: a comment cannot move or be lost by the file being written out
//! again. A file is a list of statements, each a `[header]` or a `key = value` with the comments
//! above it and at the end of its line; a bracketed value is a list of elements in the same way
//! (the `list` module). A comment with a blank line under it belongs to no statement, and stays
//! when its neighbor is deleted. A value that moves takes the rest of its comments along (the
//! `moves` module).

use std::fmt::Write as _;
use std::ops::Range;

use toml::{Table, Value};
use toml_edit::{Document, Item, Key};

mod list;
mod moves;

use moves::{Moves, Piece};

#[cfg(test)]
pub(super) use list::render;

/// `text` changed to read as `wanted`, with `\n` line endings and no byte-order mark. `None` when
/// that cannot be done: `text` is not TOML, or `wanted` holds something TOML cannot say.
pub(super) fn rewrite(text: &str, wanted: &Table) -> Option<String> {
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let current: Table = toml::from_str(&text).ok()?;
    let document = Document::parse(text.as_str()).ok()?;

    let mut statements = Vec::new();
    collect(&text, document.as_table(), &mut Vec::new(), &mut statements)?;
    statements.sort_by_key(|statement| statement.span.start);

    let moves = Moves::new(&text, &statements, &current, wanted);
    let mut edits = Edits::new(&text, statements, moves);
    edits.table(&[], &current, wanted)?;
    let after = edits.apply();

    // What the splicing is for, checked: a mistake in it is an error, never a wrong file.
    let read: Table = toml::from_str(&after).ok()?;
    same_table(&read, wanted).then_some(after)
}

/// Whether two tables hold the same values, in any order.
pub(super) fn same_table(a: &Table, b: &Table) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(key, value)| b.get(key).is_some_and(|other| same(value, other)))
}

/// Whether two values are the same: as `==`, except that a float is itself even when it is not a
/// number, and that zero and minus zero differ.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Float(a), Value::Float(b)) => {
            a.to_bits() == b.to_bits()
                || (a.is_nan() && b.is_nan() && a.is_sign_negative() == b.is_sign_negative())
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Table(a), Value::Table(b)) => same_table(a, b),
        _ => a == b,
    }
}

/// One step on the way to a value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    /// An element of an array of tables.
    Index(usize),
}

fn step(path: &[Step], next: Step) -> Vec<Step> {
    let mut path = path.to_vec();
    path.push(next);
    path
}

/// A `[header]`, or a `key = value`.
#[derive(Debug)]
struct Statement<'d> {
    /// What it defines.
    path: Vec<Step>,
    /// From the start of its line to the end of the header or the value.
    span: Range<usize>,
    /// The value, for an entry; `None` for a header.
    value: Option<&'d toml_edit::Value>,
}

fn collect<'d>(
    text: &str,
    table: &'d toml_edit::Table,
    path: &mut Vec<Step>,
    statements: &mut Vec<Statement<'d>>,
) -> Option<()> {
    let line_start = |at: usize| {
        text.get(..at)
            .map(|before| before.rfind('\n').map_or(0, |i| i + 1))
    };

    if !path.is_empty() && !table.is_dotted() && !table.is_implicit() {
        let header = table.span()?;
        statements.push(Statement {
            path: path.clone(),
            span: line_start(header.start)?..header.end,
            value: None,
        });
    }
    for (name, item) in table {
        path.push(Step::Key(name.to_owned()));
        match item {
            Item::Value(value) => {
                let key = table.key(name).and_then(Key::span)?;
                statements.push(Statement {
                    path: path.clone(),
                    span: line_start(key.start)?..value.span()?.end,
                    value: Some(value),
                });
            }
            Item::Table(inner) => collect(text, inner, path, statements)?,
            Item::ArrayOfTables(array) => {
                for (index, inner) in array.iter().enumerate() {
                    path.push(Step::Index(index));
                    collect(text, inner, path, statements)?;
                    path.pop();
                }
            }
            Item::None => {}
        }
        path.pop();
    }
    Some(())
}

/// Where new text goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// Above the statement and the comments that are its own.
    Before(usize),
    /// Under the statement's line.
    After(usize),
    /// Under everything.
    End,
}

#[derive(Debug)]
enum New {
    /// A `key = value` line, with its end.
    Entry(String),
    /// A header and its lines, set off by blank lines.
    Section(String),
}

/// What is to happen to each statement.
#[derive(Debug)]
struct Edits<'d> {
    text: &'d str,
    moves: Moves<'d>,
    statements: Vec<Statement<'d>>,
    deleted: Vec<bool>,
    replaced: Vec<Option<String>>,
    new: Vec<(At, New)>,
}

impl<'d> Edits<'d> {
    fn new(text: &'d str, statements: Vec<Statement<'d>>, moves: Moves<'d>) -> Self {
        Self {
            text,
            moves,
            deleted: vec![false; statements.len()],
            replaced: vec![None; statements.len()],
            statements,
            new: Vec::new(),
        }
    }

    /// The changes to the table at `path`, which is written as statements.
    fn table(&mut self, path: &[Step], current: &Table, wanted: &Table) -> Option<()> {
        for name in current.keys().filter(|name| !wanted.contains_key(*name)) {
            self.delete(&step(path, Step::Key(name.clone())));
        }
        for (name, value) in wanted {
            match current.get(name) {
                None => self.insert(path, name, value)?,
                // One that did not change comes out as it was written.
                Some(old) => self.change(path, name, old, value)?,
            }
        }
        Some(())
    }

    fn change(&mut self, parent: &[Step], name: &str, old: &Value, new: &Value) -> Option<()> {
        let path = step(parent, Step::Key(name.to_owned()));
        let entry = self
            .statements
            .iter()
            .enumerate()
            .find_map(|(index, statement)| {
                (statement.path == path).then_some((index, statement.value?))
            });
        let moved = !same(old, new) && self.moves.replaced(old, new);
        if let Some((index, node)) = entry {
            let span = &self.statements.get(index)?.span;
            let value = node.span()?;
            let mut body = self.text.get(span.start..value.start)?.to_owned();
            if moved {
                // A line of its own, where this one was.
                let key = body.trim_start_matches([' ', '\t']);
                let indent = body.get(..body.len() - key.len())?;
                let line = self.moves.write(new).piece.keyed(key).lines(indent);
                *self.deleted.get_mut(index)? = true;
                self.new.push((At::After(index), New::Entry(line)));
                return Some(());
            }
            body.push_str(&list::value(&mut self.moves, self.text, node, old, new)?);
            *self.replaced.get_mut(index)? = Some(body);
            return Some(());
        }
        match (old, new) {
            // The header stays, with its comments, and what is under it makes way.
            (Value::Table(_), Value::Table(table)) if moved && self.header(&path).is_some() => {
                let header = self.header(&path)?;
                self.delete(&path);
                *self.deleted.get_mut(header)? = false;
                let lines = self.lines(table);
                self.new.push((At::After(header), New::Entry(lines)));
                Some(())
            }
            // A table with no header exists only through what is in it.
            (Value::Table(old), Value::Table(new))
                if !moved && (self.header(&path).is_some() || !new.is_empty()) =>
            {
                self.table(&path, old, new)
            }
            (Value::Array(old), Value::Array(new))
                if !new.is_empty() && new.iter().all(Value::is_table) =>
            {
                self.tables(&path, old, new)
            }
            _ => {
                self.delete(&path);
                self.insert(parent, name, new)
            }
        }
    }

    /// The changes to the array of tables at `path`.
    fn tables(&mut self, path: &[Step], old: &[Value], new: &[Value]) -> Option<()> {
        // Where the next element that stays or goes begins, for one added above it.
        let mut next = 0;
        for change in list::align(&self.moves, old, new) {
            match change {
                list::Change::Kept(index) => next = index + 1,
                // What follows it is one that stays or goes, or one that takes its place.
                list::Change::Removed(index) => self.delete(&step(path, Step::Index(index))),
                list::Change::Changed(index, to) => {
                    let element = step(path, Step::Index(index));
                    let (Value::Table(old), Value::Table(new)) = (old.get(index)?, new.get(to)?)
                    else {
                        return None;
                    };
                    self.table(&element, old, new)?;
                    next = index + 1;
                }
                list::Change::Added(to) => {
                    let element = step(path, Step::Index(next));
                    let at = if next < old.len() {
                        At::Before(self.within(&element).next()?)
                    } else {
                        let last = step(path, Step::Index(old.len().checked_sub(1)?));
                        At::After(self.within(&last).last()?)
                    };
                    let Value::Table(table) = new.get(to)? else {
                        return None;
                    };
                    let section = self.section(&format!("[[{}]]", dotted(path)?), table);
                    self.new.push((at, New::Section(section)));
                }
            }
        }
        Some(())
    }

    /// The statements that define `path` or something in it.
    fn within<'s>(&'s self, path: &'s [Step]) -> impl Iterator<Item = usize> + 's {
        self.statements
            .iter()
            .enumerate()
            .filter(move |(_, statement)| statement.path.starts_with(path))
            .map(|(index, _)| index)
    }

    fn header(&self, path: &[Step]) -> Option<usize> {
        self.statements
            .iter()
            .position(|statement| statement.value.is_none() && statement.path == path)
    }

    fn delete(&mut self, path: &[Step]) {
        for (statement, deleted) in self.statements.iter().zip(&mut self.deleted) {
            *deleted |= statement.path.starts_with(path);
        }
    }

    /// A key that the table at `parent` does not have yet.
    fn insert(&mut self, parent: &[Step], name: &str, value: &Value) -> Option<()> {
        if parent.is_empty() {
            let key = Key::new(name).to_string();
            match value {
                Value::Table(table) => {
                    let section = self.section(&format!("[{key}]"), table);
                    self.new.push((At::End, New::Section(section)));
                    return Some(());
                }
                Value::Array(array) if !array.is_empty() && array.iter().all(Value::is_table) => {
                    for element in array {
                        let section = self.section(&format!("[[{key}]]"), element.as_table()?);
                        self.new.push((At::End, New::Section(section)));
                    }
                    return Some(());
                }
                _ => {}
            }
        }

        // The nearest table above that has a header of its own, or else the top of the file.
        let (depth, header) = (1..=parent.len())
            .rev()
            .find_map(|depth| Some((depth, Some(self.header(parent.get(..depth)?)?))))
            .unwrap_or((0, None));
        let mut key = dotted_keys(parent.get(depth..)?)?;
        key.push(Key::new(name).to_string());

        let first = header.map_or(0, |header| header + 1);
        let entries = || {
            self.statements
                .iter()
                .enumerate()
                .skip(first)
                .take_while(|(_, statement)| statement.value.is_some())
        };
        // Beside the other keys of a dotted table, or else after the last of the section.
        let sibling = entries()
            .filter(|(_, statement)| statement.path.starts_with(parent))
            .last()
            .or_else(|| entries().last());
        let indent = sibling
            .and_then(|(_, statement)| self.text.get(statement.span.clone()))
            .map_or("", |body| {
                &body[..body.len() - body.trim_start_matches([' ', '\t']).len()]
            });
        let key = format!("{} = ", key.join("."));
        let indent = indent.to_owned();
        let line = self.moves.write(value).piece.keyed(&key).lines(&indent);
        let at = match (sibling, header) {
            (Some((index, _)), _) | (None, Some(index)) => At::After(index),
            (None, None) if self.statements.is_empty() => At::End,
            (None, None) => At::Before(0),
        };
        self.new.push((at, New::Entry(line)));
        Some(())
    }

    /// The lines that make `table` under a header.
    fn lines(&mut self, table: &Table) -> String {
        let fragment = self.moves.write(&Value::Table(table.clone()));
        let mut lines = String::new();
        // Comments it had around it go above what is in it.
        let around = fragment.piece.lead.iter().chain(&fragment.piece.comment);
        for comment in around {
            let _ = writeln!(lines, "{comment}");
        }
        lines.push_str(&under(fragment.entries, &fragment.below));
        lines
    }

    /// `[header]` and the lines of `table` under it.
    fn section(&mut self, header: &str, table: &Table) -> String {
        let fragment = self.moves.write(&Value::Table(table.clone()));
        let header = Piece {
            body: header.to_owned(),
            ..fragment.piece
        };
        let mut section = header.lines("");
        section.push_str(&under(fragment.entries, &fragment.below));
        section
    }

    fn apply(&self) -> String {
        let mut out = Output::default();
        let mut cursor = 0;
        for (index, statement) in self.statements.iter().enumerate() {
            let lead = &self.text[cursor..statement.span.start];
            let rest = &self.text[statement.span.end..];
            let tail = &rest[..rest.find('\n').map_or(rest.len(), |at| at + 1)];
            cursor = statement.span.end + tail.len();

            let (detached, attached) = split_comments(lead);
            out.copy(detached);
            self.insert_at(At::Before(index), &mut out);
            if self.deleted[index] {
                out.deleted = true;
            } else {
                out.copy(attached);
                out.copy(
                    self.replaced[index]
                        .as_deref()
                        .unwrap_or_else(|| &self.text[statement.span.clone()]),
                );
                out.copy(tail);
            }
            self.insert_at(At::After(index), &mut out);
        }
        out.copy(&self.text[cursor..]);
        if out.deleted {
            while out.text.ends_with("\n\n") {
                out.text.pop();
            }
        }
        self.insert_at(At::End, &mut out);
        out.text
    }

    fn insert_at(&self, at: At, out: &mut Output) {
        // Keys before sections: under a header, a key would belong to it.
        let here = || self.new.iter().filter(|(place, _)| *place == at);
        let entries = here().filter(|(_, new)| matches!(new, New::Entry(_)));
        let sections = here().filter(|(_, new)| matches!(new, New::Section(_)));
        for (_, new) in entries.chain(sections) {
            out.end_line();
            if matches!(new, New::Section(_)) {
                out.blank_line();
            }
            let (New::Entry(text) | New::Section(text)) = new;
            out.push(text);
            if matches!(at, At::Before(_)) {
                out.push("\n");
            }
        }
    }
}

/// The text being put together.
#[derive(Debug, Default)]
struct Output {
    text: String,
    /// Something was left out just above, so blank lines must not pile up where it was.
    deleted: bool,
}

impl Output {
    /// Adds a piece of the file.
    fn copy(&mut self, mut piece: &str) {
        if self.deleted {
            while (self.text.is_empty() || self.text.ends_with("\n\n")) && piece.starts_with('\n') {
                piece = &piece[1..];
            }
        }
        if piece.is_empty() {
            return;
        }
        self.push(piece);
    }

    fn push(&mut self, piece: &str) {
        self.text.push_str(piece);
        self.deleted = false;
    }

    fn end_line(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
    }

    fn blank_line(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with("\n\n") {
            self.text.push('\n');
        }
    }
}

/// The comments and blank lines above something, as what a blank line sets apart from it and what
/// is its own.
fn split_comments(lead: &str) -> (&str, &str) {
    let mut end = 0;
    let mut own = 0;
    for line in lead.split_inclusive('\n') {
        end += line.len();
        if line.ends_with('\n') && line.trim().is_empty() {
            own = end;
        }
    }
    lead.split_at(own)
}

/// What goes under a header: each entry, then the comment lines below the last.
fn under(entries: Option<Vec<Piece>>, below: &[String]) -> String {
    let mut out = String::new();
    for entry in entries.unwrap_or_default() {
        out.push_str(&entry.lines(""));
    }
    for line in below {
        let _ = writeln!(out, "{line}");
    }
    out
}

fn dotted_keys(path: &[Step]) -> Option<Vec<String>> {
    path.iter()
        .map(|step| match step {
            Step::Key(name) => Some(Key::new(name).to_string()),
            Step::Index(_) => None,
        })
        .collect()
}

/// The name of the table at `path` in a header, where the elements of an array are not said.
fn dotted(path: &[Step]) -> Option<String> {
    let keys: Vec<String> = path
        .iter()
        .filter_map(|step| match step {
            Step::Key(name) => Some(Key::new(name).to_string()),
            Step::Index(_) => None,
        })
        .collect();
    (!keys.is_empty()).then(|| keys.join("."))
}
