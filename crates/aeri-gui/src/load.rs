//! A layout read against the registry: every widget's settings read, none of its views built.

use std::num::NonZeroU32;

use aeri_layout::{Axis, Layout, LayoutName, Node, Window};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::{AnyView, App, AppContext as _, Entity, EntityId, Pixels};

use crate::models::Models;
use crate::presentation::DEFAULT_TITLE;
use crate::widget::{Built, WidgetEntry};

/// What is wrong with a layout, and where.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{line}:{column}: {message}")]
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
    /// What the layout is called.
    pub(crate) name: LayoutName,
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
    Widget {
        spec: Spec,
        build: Built,
        view: Wanted,
    },
}

/// Which view a widget of a [`Loaded`] layout gets when it is built.
pub(crate) enum Wanted {
    /// One on screen of a widget that is the same, where there is one.
    Alike,
    /// A new one, also where a view on screen is of the same widget.
    New,
    /// This one, which the widget had at the place it moved from.
    Held(AnyView),
}

/// What a widget of the layout is: two that are the same can share a view.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Spec {
    pub(crate) id: &'static str,
    pub(crate) settings: toml::Table,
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
    let Layout { name, window, root } = layout;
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
        name,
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
                .map(|build| LoadedNode::Widget {
                    view: Wanted::Alike,
                    spec: Spec {
                        id: entry.id,
                        settings: widget.settings.table.clone(),
                    },
                    build,
                })
                .map_err(|error| here(format!("{}: {error}", widget.id)))
        }
    }
}

/// A [`LoadedNode`] with its views built.
pub(crate) enum BuiltNode {
    Split {
        axis: Axis,
        panes: Vec<(NonZeroU32, Self)>,
        /// Where the dividers are.
        dividers: Entity<ResizableState>,
    },
    Tabs {
        pages: Vec<(String, Self)>,
    },
    View(Placed),
}

/// A widget's view, and what it was built from.
#[derive(Clone)]
pub(crate) struct Placed {
    pub(crate) spec: Spec,
    pub(crate) view: AnyView,
}

/// A split that was on screen, which one with the same panes takes its dividers from.
struct Divided {
    axis: Axis,
    panes: Vec<Vec<EntityId>>,
    weights: Vec<NonZeroU32>,
    dividers: Entity<ResizableState>,
}

/// What a tree on screen has for the next one to keep.
#[derive(Default)]
pub(crate) struct Reuse {
    views: Vec<Placed>,
    /// Views of widgets that went, which no other takes.
    gone: Vec<Placed>,
    splits: Vec<Divided>,
}

impl Reuse {
    /// Everything that `tree` holds, but for the views of the widgets at the place `gone`: of two
    /// widgets that are the same, the one that stays must not get the other's view.
    pub(crate) fn of(tree: &BuiltNode, gone: Option<&[usize]>) -> Self {
        let mut reuse = Self::default();
        reuse.take_from(tree);
        let lost = gone
            .and_then(|place| tree.at(place))
            .map_or_else(Vec::new, BuiltNode::views);
        (reuse.gone, reuse.views) = std::mem::take(&mut reuse.views)
            .into_iter()
            .partition(|placed| lost.contains(&placed.view.entity_id()));
        reuse
    }

    fn take_from(&mut self, node: &BuiltNode) {
        match node {
            BuiltNode::View(placed) => self.views.push(placed.clone()),
            BuiltNode::Tabs { pages } => {
                for (_, page) in pages {
                    self.take_from(page);
                }
            }
            BuiltNode::Split {
                axis,
                panes,
                dividers,
            } => {
                self.splits.push(Divided {
                    axis: *axis,
                    panes: panes.iter().map(|(_, pane)| pane.views()).collect(),
                    weights: panes.iter().map(|(weight, _)| *weight).collect(),
                    dividers: dividers.clone(),
                });
                for (_, pane) in panes {
                    self.take_from(pane);
                }
            }
        }
    }

    /// The views that nothing took: those of the widgets that went.
    pub(crate) fn left(self) -> Vec<EntityId> {
        self.views
            .iter()
            .chain(&self.gone)
            .map(|placed| placed.view.entity_id())
            .collect()
    }

    /// Takes out the view `id`, so that no widget gets it for being the same.
    pub(crate) fn claim(&mut self, id: EntityId) -> Option<AnyView> {
        let at = self
            .views
            .iter()
            .position(|placed| placed.view.entity_id() == id)?;
        Some(self.views.remove(at).view)
    }

    fn view(&mut self, spec: &Spec) -> Option<AnyView> {
        let at = self.views.iter().position(|placed| placed.spec == *spec)?;
        Some(self.views.remove(at).view)
    }

    /// The dividers of the split with these panes, when they are where `weights` would put them:
    /// as the weights were, or dragged to what `weights` now says.
    fn dividers(
        &mut self,
        axis: Axis,
        panes: &[(NonZeroU32, BuiltNode)],
        cx: &App,
    ) -> Option<Entity<ResizableState>> {
        let views: Vec<_> = panes.iter().map(|(_, pane)| pane.views()).collect();
        let weights: Vec<_> = panes.iter().map(|(weight, _)| *weight).collect();
        let at = self.splits.iter().position(|split| {
            split.axis == axis
                && split.panes == views
                && (split.weights == weights
                    || weights_of(split.dividers.read(cx).sizes()) == weights)
        })?;
        Some(self.splits.remove(at).dividers)
    }
}

/// The weights that say panes are `sizes` large: their whole pixels.
pub(crate) fn weights_of(sizes: &[Pixels]) -> Vec<NonZeroU32> {
    sizes
        .iter()
        .map(|size| NonZeroU32::new(u32::from(size.round())).unwrap_or(NonZeroU32::MIN))
        .collect()
}

impl BuiltNode {
    /// The node at `place`, the indices to take from this one.
    pub(crate) fn at(&self, place: &[usize]) -> Option<&Self> {
        let Some((&index, rest)) = place.split_first() else {
            return Some(self);
        };
        match self {
            Self::View(_) => None,
            Self::Tabs { pages } => pages.get(index)?.1.at(rest),
            Self::Split { panes, .. } => panes.get(index)?.1.at(rest),
        }
    }

    /// The views it holds, in the order the layout has them.
    pub(crate) fn views(&self) -> Vec<EntityId> {
        match self {
            Self::View(placed) => vec![placed.view.entity_id()],
            Self::Tabs { pages } => pages.iter().flat_map(|(_, page)| page.views()).collect(),
            Self::Split { panes, .. } => panes.iter().flat_map(|(_, pane)| pane.views()).collect(),
        }
    }
}

impl LoadedNode {
    /// Has the widgets at `place` built anew.
    pub(crate) fn renew(&mut self, place: &[usize]) {
        let first = place.split_first();
        match self {
            Self::Widget { view, .. } => {
                if first.is_none() {
                    *view = Wanted::New;
                }
            }
            Self::Split { panes, .. } => match first {
                Some((&index, rest)) => {
                    if let Some((_, pane)) = panes.get_mut(index) {
                        pane.renew(rest);
                    }
                }
                None => panes.iter_mut().for_each(|(_, pane)| pane.renew(place)),
            },
            Self::Tabs { pages } => match first {
                Some((&index, rest)) => {
                    if let Some((_, page)) = pages.get_mut(index) {
                        page.renew(rest);
                    }
                }
                None => pages.iter_mut().for_each(|(_, page)| page.renew(place)),
            },
        }
    }

    /// Gives the widget at `place` the view `held`.
    pub(crate) fn hold(&mut self, place: &[usize], held: AnyView) {
        let Some((&index, rest)) = place.split_first() else {
            if let Self::Widget { view, .. } = self {
                *view = Wanted::Held(held);
            }
            return;
        };
        let child = match self {
            Self::Widget { .. } => None,
            Self::Split { panes, .. } => panes.get_mut(index).map(|(_, pane)| pane),
            Self::Tabs { pages } => pages.get_mut(index).map(|(_, page)| page),
        };
        if let Some(child) = child {
            child.hold(rest, held);
        }
    }

    /// Builds the views of every widget in the tree, taking from `reuse` those that have one.
    pub(crate) fn build(
        self,
        reuse: &mut Reuse,
        models: &Models,
        window: &mut gpui_kit::Window,
        cx: &mut App,
    ) -> BuiltNode {
        match self {
            Self::Split { axis, panes } => {
                let panes: Vec<_> = panes
                    .into_iter()
                    .map(|(weight, child)| (weight, child.build(reuse, models, window, cx)))
                    .collect();
                let dividers = reuse
                    .dividers(axis, &panes, cx)
                    .unwrap_or_else(|| cx.new(|_| ResizableState::default()));
                BuiltNode::Split {
                    axis,
                    panes,
                    dividers,
                }
            }
            Self::Tabs { pages } => BuiltNode::Tabs {
                pages: pages
                    .into_iter()
                    .map(|(title, child)| (title, child.build(reuse, models, window, cx)))
                    .collect(),
            },
            Self::Widget { spec, build, view } => {
                let view = match view {
                    Wanted::Alike => reuse.view(&spec),
                    Wanted::New => None,
                    Wanted::Held(held) => Some(held),
                }
                .unwrap_or_else(|| build(models, window, cx));
                BuiltNode::View(Placed { spec, view })
            }
        }
    }
}
