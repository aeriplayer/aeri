//! Changes to a layout, made to the table of its file.
//!
//! A node is named by its place: the positions in `children` to take from the root. An operation
//! that finds no node it can be made to at its place changes nothing.

use std::num::NonZeroU32;

use toml::{Table, Value};

use crate::tree::Axis;

/// What an operation did to the widgets' places, so that a view can stay with its widget even
/// where two widgets are the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edit {
    /// The place, in the layout as it was, of what went.
    pub gone: Option<Vec<usize>>,
    /// The place, in the layout as it is now, of what is new.
    pub fresh: Option<Vec<usize>>,
    /// The widget that moved: its place in the layout as it was, and as it is now.
    pub moved: Option<(Vec<usize>, Vec<usize>)>,
    /// The tab stack that has a page to show, by its place, and that page.
    pub reveal: Option<(Vec<usize>, usize)>,
}

impl Edit {
    /// What putting the earlier layout back does.
    #[must_use]
    pub fn undone(self) -> Self {
        Self {
            gone: self.fresh,
            fresh: self.gone,
            moved: self.moved.map(|(was, is)| (is, was)),
            reveal: None,
        }
    }
}

/// The side of a pane that a new one goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Before it in a row.
    Left,
    /// After it in a row.
    Right,
    /// Before it in a column.
    Above,
    /// After it in a column.
    Below,
}

impl Side {
    const fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Row,
            Self::Above | Self::Below => Axis::Column,
        }
    }

    /// Where the new of two panes goes: 0 for first, 1 for second.
    const fn new_at(self) -> usize {
        match self {
            Self::Left | Self::Above => 0,
            Self::Right | Self::Below => 1,
        }
    }
}

/// Where a widget that is moved goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Onto<'a> {
    /// Beside a widget, on that side of it.
    Beside(Side),
    /// Into a tab stack, as its last page. The page is called what the widget's own page was, or
    /// else `name`.
    Stack {
        /// What the page is called when the widget was none.
        name: &'a str,
    },
}

const fn axis_name(axis: Axis) -> &'static str {
    match axis {
        Axis::Row => "row",
        Axis::Column => "column",
    }
}

/// The node of the widget `id` with `settings`.
#[must_use]
pub fn widget(id: &str, settings: Table) -> Table {
    let mut node = Table::new();
    node.insert("kind".to_owned(), "widget".into());
    node.insert("widget".to_owned(), id.into());
    if !settings.is_empty() {
        node.insert("settings".to_owned(), settings.into());
    }
    node
}

fn node_mut<'a>(file: &'a mut Table, place: &[usize]) -> Option<&'a mut Value> {
    let mut node = file.get_mut("root");
    for &child in place {
        node = node
            .and_then(|node| node.get_mut("children"))
            .and_then(|children| children.get_mut(child));
    }
    node
}

fn node<'a>(file: &'a Table, place: &[usize]) -> Option<&'a Value> {
    let mut node = file.get("root");
    for &child in place {
        node = node
            .and_then(|node| node.get("children"))
            .and_then(|children| children.get(child));
    }
    node
}

fn kind(node: &Value) -> Option<&str> {
    node.get("kind").and_then(Value::as_str)
}

fn children(node: &Value) -> &[Value] {
    node.get("children")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// How many widgets `node` holds.
fn widgets(node: &Value) -> usize {
    if kind(node) == Some("widget") {
        1
    } else {
        children(node).iter().map(widgets).sum()
    }
}

/// The array under `key` of `node`.
fn array<'a>(node: &'a mut Value, key: &str) -> Option<&'a mut Vec<Value>> {
    node.get_mut(key).and_then(Value::as_array_mut)
}

fn strings(values: &[&str]) -> Value {
    Value::Array(values.iter().map(|value| (*value).into()).collect())
}

/// A node of `kind` holding `first` and `second`, with each of `said` about them.
fn pair<const N: usize>(
    kind: &str,
    said: [(&str, Value); N],
    first: Value,
    second: Value,
) -> Value {
    let mut node = Table::new();
    node.insert("kind".to_owned(), kind.into());
    for (key, value) in said {
        node.insert(key.to_owned(), value);
    }
    node.insert("children".to_owned(), Value::Array(vec![first, second]));
    Value::Table(node)
}

/// Gives the pane at `index` of the split `sizes` half its room, and says what is the other half.
fn halve(sizes: &mut [Value], index: usize) -> Option<i64> {
    let mut whole: Vec<u32> = sizes
        .iter()
        .map(|size| size.as_integer().and_then(|size| u32::try_from(size).ok()))
        .collect::<Option<_>>()?;
    // A size has no halves, so an odd one is first doubled, with all the others.
    if whole.get(index)? % 2 == 1
        && let Some(doubled) = whole
            .iter()
            .map(|size| size.checked_mul(2))
            .collect::<Option<Vec<_>>>()
    {
        whole = doubled;
    }
    let size = *whole.get(index)?;
    let half = (size / 2).max(1);
    if let Some(kept) = whole.get_mut(index) {
        *kept = size.saturating_sub(half).max(1);
    }
    for (held, size) in sizes.iter_mut().zip(whole) {
        *held = Value::Integer(size.into());
    }
    Some(half.into())
}

/// Puts `new` into the split that holds the node at `place`, when that split runs along `axis`,
/// and says where.
fn join(file: &mut Table, place: &[usize], side: Side, new: &Table) -> Option<Vec<usize>> {
    let (&index, parent) = place.split_last()?;
    let split = node_mut(file, parent)?;
    let along = split.get("axis").and_then(Value::as_str) == Some(axis_name(side.axis()));
    let count = children(split).len();
    if kind(split) != Some("split") || !along || index >= count {
        return None;
    }
    let sizes = array(split, "sizes").filter(|sizes| sizes.len() == count)?;
    let half = halve(sizes, index)?;
    let at = index + side.new_at();
    sizes.insert(at, Value::Integer(half));
    array(split, "children")?.insert(at, Value::Table(new.clone()));
    Some([parent, &[at]].concat())
}

/// Puts the node `new` on the `side` of the node at `place`, with half its room: into the split
/// that holds it where that runs the right way, and else in a split of the two.
pub fn split(file: &mut Table, place: &[usize], side: Side, new: Table) -> Edit {
    let fresh = join(file, place, side, &new).or_else(|| {
        let node = node_mut(file, place)?;
        let old = std::mem::replace(node, Value::Boolean(false));
        let new = Value::Table(new);
        let (first, second) = if side.new_at() == 0 {
            (new, old)
        } else {
            (old, new)
        };
        let sizes = Value::Array(vec![1.into(), 1.into()]);
        let said = [("axis", axis_name(side.axis()).into()), ("sizes", sizes)];
        *node = pair("split", said, first, second);
        Some([place, &[side.new_at()]].concat())
    });
    Edit {
        fresh,
        ..Edit::default()
    }
}

/// Puts the node `new` in place of the widget at `place`.
pub fn replace(file: &mut Table, place: &[usize], new: Table) -> Edit {
    match node_mut(file, place) {
        Some(node) if kind(node) == Some("widget") => {
            *node = Value::Table(new);
            Edit {
                gone: Some(place.to_vec()),
                fresh: Some(place.to_vec()),
                ..Edit::default()
            }
        }
        _ => Edit::default(),
    }
}

/// Gives the widget `id` at `place` the settings `settings`. Nothing changes when another widget
/// is there, or when it has these settings already.
pub fn configure(file: &mut Table, place: &[usize], id: &str, settings: Table) -> Edit {
    let Some(node) = node_mut(file, place)
        .and_then(Value::as_table_mut)
        .filter(|node| node.get("widget").and_then(Value::as_str) == Some(id))
    else {
        return Edit::default();
    };
    let same = node.get("settings").map_or(settings.is_empty(), |held| {
        held.as_table() == Some(&settings)
    });
    if same {
        return Edit::default();
    }
    if settings.is_empty() {
        node.remove("settings");
    } else {
        node.insert("settings".to_owned(), settings.into());
    }
    Edit {
        gone: Some(place.to_vec()),
        fresh: Some(place.to_vec()),
        ..Edit::default()
    }
}

/// Adds the node `new` as a page called `title`: to the tab stack at `place`, or, when the node
/// there is no stack, to one made of it, its page called `first`, and `new`.
pub fn add_tab(file: &mut Table, place: &[usize], new: Table, first: &str, title: &str) -> Edit {
    let Some(node) = node_mut(file, place) else {
        return Edit::default();
    };
    let page = if kind(node) == Some("tabs") {
        let count = children(node).len();
        match array(node, "titles") {
            Some(titles) if titles.len() == count => titles.push(title.into()),
            _ => return Edit::default(),
        }
        match array(node, "children") {
            Some(pages) => pages.push(Value::Table(new)),
            None => return Edit::default(),
        }
        count
    } else {
        let old = std::mem::replace(node, Value::Boolean(false));
        let titles = strings(&[first, title]);
        *node = pair("tabs", [("titles", titles)], old, Value::Table(new));
        1
    };
    Edit {
        fresh: Some([place, &[page]].concat()),
        reveal: Some((place.to_vec(), page)),
        ..Edit::default()
    }
}

/// Calls page `page` of the tab stack at `place` `title`.
pub fn rename_tab(file: &mut Table, place: &[usize], page: usize, title: &str) {
    if let Some(held) = node_mut(file, place)
        .filter(|node| kind(node) == Some("tabs"))
        .and_then(|node| array(node, "titles"))
        .and_then(|titles| titles.get_mut(page))
    {
        *held = title.into();
    }
}

/// Whether the node at `place` can be removed: it is there, and widgets are left without it.
#[must_use]
pub fn removable(file: &Table, place: &[usize]) -> bool {
    node(file, place)
        .zip(node(file, &[]))
        .is_some_and(|(node, root)| widgets(node) < widgets(root))
}

/// The place of what goes when the node at `place` does: what holds nothing else goes with it.
fn going<'a>(file: &Table, place: &'a [usize]) -> &'a [usize] {
    let mut gone = place;
    while let Some((_, parent)) = gone.split_last() {
        if node(file, parent).is_some_and(|parent| children(parent).len() == 1) {
            gone = parent;
        } else {
            break;
        }
    }
    gone
}

/// Removes the node at `place`. A split left with one pane becomes that pane, and a split or a
/// tab stack left with none goes. The last widget is not removed.
pub fn remove(file: &mut Table, place: &[usize]) -> Edit {
    if !removable(file, place) {
        return Edit::default();
    }
    let gone = going(file, place);
    let Some((&index, parent)) = gone.split_last() else {
        return Edit::default();
    };
    let Some(holder) = node_mut(file, parent) else {
        return Edit::default();
    };
    let count = children(holder).len();
    let of_each = if kind(holder) == Some("split") {
        "sizes"
    } else {
        "titles"
    };
    match array(holder, of_each) {
        Some(held) if held.len() == count => {
            held.remove(index);
        }
        _ => return Edit::default(),
    }
    let Some(held) = array(holder, "children") else {
        return Edit::default();
    };
    held.remove(index);
    if held.len() == 1
        && of_each == "sizes"
        && let Some(last) = held.pop()
    {
        *holder = last;
    }
    Edit {
        gone: Some(gone.to_vec()),
        ..Edit::default()
    }
}

/// Where the node at `place` is once the node at `gone` is removed. `lifted` says that this left
/// a split with one pane, which then became that pane.
fn without(mut place: Vec<usize>, gone: &[usize], lifted: bool) -> Vec<usize> {
    if let Some((&index, parent)) = gone.split_last()
        && place.starts_with(parent)
        && let Some(at) = place.get_mut(parent.len())
    {
        // A place that stays is not in what went, so `at` is never `index` itself.
        if lifted {
            place.remove(parent.len());
        } else if *at >= index {
            *at -= 1;
        }
    }
    place
}

/// Moves the widget at `from` to `onto` of the node at `to`, and removes where it was as
/// [`remove`] does. Nothing changes when it is moved beside itself, or into the stack whose page
/// it is.
pub fn move_widget(file: &mut Table, from: &[usize], to: &[usize], onto: Onto<'_>) -> Edit {
    let Some((moved, target)) = node(file, from)
        .filter(|moved| kind(moved) == Some("widget"))
        .and_then(Value::as_table)
        .zip(node(file, to))
    else {
        return Edit::default();
    };
    let moved = moved.clone();
    // Added first, and removed after: a split of two that the widget moves within stays.
    let added = match onto {
        Onto::Beside(side) if from != to && kind(target) == Some("widget") => {
            split(file, to, side, moved)
        }
        Onto::Stack { name }
            if kind(target) == Some("tabs")
                && from.split_last().map(|(_, holder)| holder) != Some(to) =>
        {
            let title = from
                .split_last()
                .and_then(|(&page, holder)| node(file, holder)?.get("titles")?.get(page)?.as_str())
                .unwrap_or(name)
                .to_owned();
            // The stack is there, so no name is needed for a first page.
            add_tab(file, to, moved, "", &title)
        }
        Onto::Beside(_) | Onto::Stack { .. } => return Edit::default(),
    };
    let Some(new) = added.fresh else {
        return Edit::default();
    };
    // Where the widget to remove is now: one further on when the new one joined its split, at
    // or before it.
    let mut old = from.to_vec();
    if new.len() == to.len()
        && let Some((&at, holder)) = new.split_last()
        && from.starts_with(holder)
        && let Some(index) = old.get_mut(holder.len())
        && *index >= at
    {
        *index += 1;
    }
    let gone = going(file, &old).to_vec();
    let lifted = gone.split_last().is_some_and(|(_, holder)| {
        node(file, holder)
            .is_some_and(|holder| kind(holder) == Some("split") && children(holder).len() == 2)
    });
    remove(file, &old);
    let new = without(new, &gone, lifted);
    let reveal = added.reveal.and_then(|_| {
        let (&page, stack) = new.split_last()?;
        Some((stack.to_vec(), page))
    });
    Edit {
        moved: Some((from.to_vec(), new)),
        reveal,
        ..Edit::default()
    }
}

/// Makes `sizes` the sizes of the split at `place` of the layout in `file`. Nothing changes when
/// no split with that many panes is there.
pub fn resize(file: &mut Table, place: &[usize], sizes: &[NonZeroU32]) {
    let held = node_mut(file, place).and_then(|node| node.get_mut("sizes"));
    if let Some(Value::Array(held)) = held
        && held.len() == sizes.len()
    {
        *held = sizes
            .iter()
            .map(|size| Value::Integer(size.get().into()))
            .collect();
    }
}

#[cfg(test)]
mod tests;
