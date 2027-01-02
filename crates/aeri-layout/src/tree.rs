//! The layout as a tree a toolkit can draw.

use std::num::NonZeroU32;
use std::ops::Range;

use crate::name::LayoutName;

/// A layout file, read: the window and what is in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// What the layout is called.
    pub name: LayoutName,
    /// The window's size when it opens.
    pub window: Window,
    /// What the window holds.
    pub root: Node,
}

/// The window's size when it opens, in logical pixels, and what its title says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// How wide.
    pub width: NonZeroU32,
    /// How tall.
    pub height: NonZeroU32,
    /// The format the title is made from while a track plays, if the file gives one.
    pub title: Option<Title>,
}

/// A format in the layout file, and where the file has it, for an error about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    /// The format's text.
    pub format: String,
    /// The line it is on, counting from 1.
    pub line: usize,
    /// The column, counting characters from 1.
    pub column: usize,
}

/// One place in the tree. A toolkit matches it exhaustively, so a new kind of node breaks it
/// where it must be drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// Panes side by side or one above another, with draggable dividers.
    Split(Split),
    /// Pages, one shown at a time.
    Tabs(Tabs),
    /// A panel from the widget registry.
    Widget(Widget),
}

/// Which way a split lays its panes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Side by side, left to right.
    Row,
    /// One above another, top to bottom.
    Column,
}

/// Panes laid out along an axis.
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    /// Which way they run.
    pub axis: Axis,
    /// The panes, at least one, in order.
    pub panes: Vec<Pane>,
}

/// One child of a split, with its share of the room.
#[derive(Debug, Clone, PartialEq)]
pub struct Pane {
    /// Its share relative to the other panes: weights 1 and 3 give a quarter and three quarters.
    pub weight: NonZeroU32,
    /// What it holds.
    pub node: Node,
}

/// A stack of pages.
#[derive(Debug, Clone, PartialEq)]
pub struct Tabs {
    /// The pages, at least one, in order. The first is shown first.
    pub pages: Vec<Page>,
}

/// One page of a tab stack.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// What its tab says.
    pub title: String,
    /// What it holds.
    pub node: Node,
}

/// A widget the layout asks for, and what it says about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Widget {
    /// Its id in the widget registry, one of the ids the file was read against.
    pub id: String,
    /// Its own settings, as the file spells them; the widget reads them.
    pub settings: Settings,
}

/// A widget's settings table, and where in the file it is, so an error about it can say.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The table. Empty when the file gives none.
    pub table: toml::Table,
    /// The bytes of the file that spell it, or of the widget's node when it has none.
    pub span: Range<usize>,
    /// The line that holds the start of `span`, counting from 1.
    pub line: usize,
    /// The column of the start of `span`, counting characters from 1.
    pub column: usize,
}
