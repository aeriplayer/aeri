//! The GUI's layout without the toolkit: the tree of splits, tabs and widgets that a layout file
//! describes.
//!
//! [`Layout::parse`] is a pure function from text and the ids of the widgets that exist to a
//! tree, or to a [`LayoutError`] with the line it is about. This crate does no I/O and names no
//! toolkit.

mod browse;
mod clock;
mod edit;
mod error;
mod keymap;
mod name;
mod parse;
mod rows;
mod selection;
mod shares;
mod tree;
mod tree_rows;

pub use browse::{combine, counts, path_query};
pub use clock::clock;
pub use edit::{
    Edit, Onto, Side, add_tab, configure, move_widget, removable, remove, rename_tab, replace,
    resize, split, widget,
};
pub use error::LayoutError;
pub use keymap::{Binding, DEFAULT_KEYS, Keymap};
pub use name::{BUILT_IN, BuiltIn, LayoutName, LayoutNameError, built_in, listed};
pub use rows::{Row, row_of, rows, ungrouped};
pub use selection::{Drop, Selection};
pub use shares::shares;
pub use tree::{Axis, Layout, Node, Page, Pane, Settings, Split, Tabs, Title, Widget, Window};
pub use tree_rows::{Node as TreeNode, Values, visible};

/// The layout aeri writes when there is no layout file.
pub const DEFAULT_LAYOUT: &str = include_str!("default-layout.toml");
