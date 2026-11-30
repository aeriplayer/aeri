//! A layout read against the registry: every widget's settings read, none of its views built.

use std::num::NonZeroU32;

use aeri_layout::{Axis, Layout, Node, Window};
use aeri_script::{Fallbacks, Format};
use gpui_kit::App;

use crate::models::Models;
use crate::presentation::DEFAULT_TITLE;
use crate::widget::{Built, WidgetEntry};

/// What is wrong with a layout, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoadError {
    /// The line, counting from 1.
    pub(crate) line: usize,
    /// The column, counting characters from 1.
    pub(crate) column: usize,
    /// What is wrong, and how to fix it.
    pub(crate) message: String,
}

/// A layout whose widgets are all read.
pub(crate) struct Loaded {
    /// The window's size.
    pub(crate) window: Window,
    /// What the window's title is made from while a track plays.
    pub(crate) title: Format,
    /// The tree.
    pub(crate) root: LoadedNode,
}

/// One place in a [`Loaded`] tree.
pub(crate) enum LoadedNode {
    Split {
        axis: Axis,
        panes: Vec<(NonZeroU32, Self)>,
    },
    Tabs {
        pages: Vec<(String, Self)>,
    },
    Widget(Built),
}

/// Reads `source` as a layout of the widgets in `registry`, with each widget's settings read by
/// the widget, formats and queries parsed against `fallbacks`.
pub(crate) fn load(
    source: &str,
    registry: &[WidgetEntry],
    fallbacks: &Fallbacks,
) -> Result<Loaded, LoadError> {
    let ids: Vec<&str> = registry.iter().map(|entry| entry.id).collect();
    let layout = Layout::parse(source, &ids).map_err(|error| LoadError {
        line: error.line,
        column: error.column,
        message: error.message,
    })?;
    let Layout { window, root } = layout;
    let title = match &window.title {
        Some(title) => Format::parse(&title.format, fallbacks).map_err(|error| LoadError {
            line: title.line,
            column: title.column,
            message: format!("window title: {error}"),
        })?,
        None => Format::parse(DEFAULT_TITLE, fallbacks).map_err(|error| LoadError {
            line: 1,
            column: 1,
            message: format!("the default window title does not parse: {error}"),
        })?,
    };
    Ok(Loaded {
        title,
        window,
        root: node(root, registry, fallbacks)?,
    })
}

fn node(
    node: Node,
    registry: &[WidgetEntry],
    fallbacks: &Fallbacks,
) -> Result<LoadedNode, LoadError> {
    match node {
        Node::Split(split) => Ok(LoadedNode::Split {
            axis: split.axis,
            panes: split
                .panes
                .into_iter()
                .map(|pane| Ok((pane.weight, self::node(pane.node, registry, fallbacks)?)))
                .collect::<Result<_, LoadError>>()?,
        }),
        Node::Tabs(tabs) => Ok(LoadedNode::Tabs {
            pages: tabs
                .pages
                .into_iter()
                .map(|page| Ok((page.title, self::node(page.node, registry, fallbacks)?)))
                .collect::<Result<_, LoadError>>()?,
        }),
        Node::Widget(widget) => {
            let here = |message: String| LoadError {
                line: widget.settings.line,
                column: widget.settings.column,
                message,
            };
            let entry = registry
                .iter()
                .find(|entry| entry.id == widget.id)
                .ok_or_else(|| here(format!("unknown widget `{}`", widget.id)))?;
            entry
                .load(&widget.settings.table, fallbacks)
                .map(LoadedNode::Widget)
                .map_err(|error| here(format!("{}: {error}", widget.id)))
        }
    }
}

/// A [`LoadedNode`] with its views built.
pub(crate) enum BuiltNode {
    Split {
        axis: Axis,
        panes: Vec<(NonZeroU32, Self)>,
    },
    Tabs {
        pages: Vec<(String, Self)>,
    },
    View(gpui_kit::AnyView),
}

impl LoadedNode {
    /// Builds the views of every widget in the tree.
    pub(crate) fn build(
        self,
        models: &Models,
        window: &mut gpui_kit::Window,
        cx: &mut App,
    ) -> BuiltNode {
        match self {
            Self::Split { axis, panes } => BuiltNode::Split {
                axis,
                panes: panes
                    .into_iter()
                    .map(|(weight, child)| (weight, child.build(models, window, cx)))
                    .collect(),
            },
            Self::Tabs { pages } => BuiltNode::Tabs {
                pages: pages
                    .into_iter()
                    .map(|(title, child)| (title, child.build(models, window, cx)))
                    .collect(),
            },
            Self::Widget(build) => BuiltNode::View(build(models, window, cx)),
        }
    }
}
