//! Reading a layout file in two passes: the text into plain structs, then those into
//! the tree, which is where every rule is checked.

use std::num::NonZeroU32;
use std::ops::Range;

use serde::Deserialize;
use toml::Spanned;

use crate::error::{LayoutError, position};
use crate::name::LayoutName;
use crate::tree::{Axis, Layout, Node, Page, Pane, Settings, Split, Tabs, Title, Widget, Window};

#[cfg(test)]
mod tests;

/// How deeply nodes may nest. The limit keeps the tree, and everything that walks it, shallow
/// whatever the file says.
pub(crate) const MAX_DEPTH: usize = 32;

const DEFAULT_WIDTH: NonZeroU32 = NonZeroU32::new(1400).unwrap();
const DEFAULT_HEIGHT: NonZeroU32 = NonZeroU32::new(900).unwrap();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    name: Option<Spanned<String>>,
    window: Option<Spanned<RawWindow>>,
    root: Spanned<RawNode>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWindow {
    width: Spanned<i64>,
    height: Spanned<i64>,
    title: Option<Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNode {
    kind: Spanned<String>,
    axis: Option<Spanned<String>>,
    sizes: Option<Spanned<Vec<i64>>>,
    titles: Option<Spanned<Vec<String>>>,
    children: Option<Spanned<Vec<Spanned<Self>>>>,
    widget: Option<Spanned<String>>,
    settings: Option<Spanned<toml::Table>>,
}

impl Layout {
    /// Reads `source` as a layout whose widgets are among `widgets`.
    ///
    /// A missing `name` is `My layout`. A missing `[window]` is 1400 by 900, with no title format. Every table rejects keys it does not know, a split
    /// needs one size per child, tabs one title per child, and a widget an id from `widgets`, so
    /// nothing the file says is ignored.
    ///
    /// # Errors
    ///
    /// [`LayoutError`], naming the line and column of the first thing wrong and how to fix it.
    pub fn parse(source: &str, widgets: &[&str]) -> Result<Self, LayoutError> {
        let raw: RawFile = toml::from_str(source).map_err(|error| {
            LayoutError::new(
                source,
                error.span().unwrap_or(0..0),
                error.message().to_owned(),
            )
        })?;
        let reader = Reader { source, widgets };
        let name = match &raw.name {
            None => LayoutName::default(),
            Some(name) => LayoutName::new(name.as_ref())
                .map_err(|error| reader.error(name.span(), error.to_string()))?,
        };
        let window = match &raw.window {
            None => Window {
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                title: None,
            },
            Some(window) => Window {
                width: reader.pixels(&window.as_ref().width, "width")?,
                height: reader.pixels(&window.as_ref().height, "height")?,
                title: window.as_ref().title.as_ref().map(|title| {
                    let (line, column) = position(source, title.span().start);
                    Title {
                        format: title.as_ref().clone(),
                        line,
                        column,
                    }
                }),
            },
        };
        let root = reader.node(&raw.root, 1)?;
        Ok(Self { name, window, root })
    }
}

struct Reader<'a> {
    source: &'a str,
    widgets: &'a [&'a str],
}

impl Reader<'_> {
    fn error(&self, span: Range<usize>, message: impl Into<String>) -> LayoutError {
        LayoutError::new(self.source, span, message)
    }

    fn pixels(&self, value: &Spanned<i64>, name: &str) -> Result<NonZeroU32, LayoutError> {
        u32::try_from(*value.as_ref())
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| {
                self.error(
                    value.span(),
                    format!("the window's {name} is a whole number of pixels, at least 1"),
                )
            })
    }

    fn node(&self, raw: &Spanned<RawNode>, depth: usize) -> Result<Node, LayoutError> {
        if depth > MAX_DEPTH {
            return Err(self.error(
                raw.span(),
                format!("nodes are nested more than {MAX_DEPTH} deep; flatten the layout"),
            ));
        }
        let node = raw.as_ref();
        match node.kind.as_ref().as_str() {
            "split" => {
                self.only(raw, &["kind", "axis", "sizes", "children"], "a split")?;
                self.split(raw, depth)
            }
            "tabs" => {
                self.only(raw, &["kind", "titles", "children"], "tabs")?;
                self.tabs(raw, depth)
            }
            "widget" => {
                self.only(raw, &["kind", "widget", "settings"], "a widget")?;
                self.widget(raw)
            }
            other => Err(self.error(
                node.kind.span(),
                format!("unknown node kind `{other}`; a node is a `split`, `tabs` or `widget`"),
            )),
        }
    }

    /// Refuses a key that `what` does not take.
    fn only(
        &self,
        raw: &Spanned<RawNode>,
        allowed: &[&str],
        what: &str,
    ) -> Result<(), LayoutError> {
        let node = raw.as_ref();
        let present = [
            ("axis", node.axis.as_ref().map(Spanned::span)),
            ("sizes", node.sizes.as_ref().map(Spanned::span)),
            ("titles", node.titles.as_ref().map(Spanned::span)),
            ("children", node.children.as_ref().map(Spanned::span)),
            ("widget", node.widget.as_ref().map(Spanned::span)),
            ("settings", node.settings.as_ref().map(Spanned::span)),
        ];
        for (key, span) in present {
            if let Some(span) = span
                && !allowed.contains(&key)
            {
                return Err(self.error(span, format!("{what} has no `{key}`; remove it")));
            }
        }
        Ok(())
    }

    fn missing<T>(
        &self,
        raw: &Spanned<RawNode>,
        value: Option<T>,
        key: &str,
        what: &str,
    ) -> Result<T, LayoutError> {
        value.ok_or_else(|| self.error(raw.span(), format!("{what} needs `{key}`; add it")))
    }

    fn split(&self, raw: &Spanned<RawNode>, depth: usize) -> Result<Node, LayoutError> {
        let node = raw.as_ref();
        let axis = self.missing(raw, node.axis.as_ref(), "axis", "a split")?;
        let axis_value = match axis.as_ref().as_str() {
            "row" => Axis::Row,
            "column" => Axis::Column,
            other => {
                return Err(self.error(
                    axis.span(),
                    format!("unknown axis `{other}`; it is `row` or `column`"),
                ));
            }
        };
        let sizes = self.missing(raw, node.sizes.as_ref(), "sizes", "a split")?;
        let children = self.missing(raw, node.children.as_ref(), "children", "a split")?;
        if children.as_ref().is_empty() {
            return Err(self.error(children.span(), "a split needs at least one child"));
        }
        if sizes.as_ref().len() != children.as_ref().len() {
            return Err(self.error(
                sizes.span(),
                format!(
                    "a split needs one size per child: {} children but {} sizes",
                    children.as_ref().len(),
                    sizes.as_ref().len()
                ),
            ));
        }
        let mut panes = Vec::with_capacity(children.as_ref().len());
        for (size, child) in sizes.as_ref().iter().zip(children.as_ref()) {
            let weight = u32::try_from(*size)
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or_else(|| {
                    self.error(
                        sizes.span(),
                        format!("a size is a whole number, at least 1, not {size}"),
                    )
                })?;
            panes.push(Pane {
                weight,
                node: self.node(child, depth + 1)?,
            });
        }
        Ok(Node::Split(Split {
            axis: axis_value,
            panes,
        }))
    }

    fn tabs(&self, raw: &Spanned<RawNode>, depth: usize) -> Result<Node, LayoutError> {
        let node = raw.as_ref();
        let titles = self.missing(raw, node.titles.as_ref(), "titles", "tabs")?;
        let children = self.missing(raw, node.children.as_ref(), "children", "tabs")?;
        if children.as_ref().is_empty() {
            return Err(self.error(children.span(), "tabs need at least one child"));
        }
        if titles.as_ref().len() != children.as_ref().len() {
            return Err(self.error(
                titles.span(),
                format!(
                    "tabs need one title per child: {} children but {} titles",
                    children.as_ref().len(),
                    titles.as_ref().len()
                ),
            ));
        }
        let mut pages = Vec::with_capacity(children.as_ref().len());
        for (title, child) in titles.as_ref().iter().zip(children.as_ref()) {
            pages.push(Page {
                title: title.clone(),
                node: self.node(child, depth + 1)?,
            });
        }
        Ok(Node::Tabs(Tabs { pages }))
    }

    fn widget(&self, raw: &Spanned<RawNode>) -> Result<Node, LayoutError> {
        let node = raw.as_ref();
        let id = self.missing(raw, node.widget.as_ref(), "widget", "a widget")?;
        if !self.widgets.contains(&id.as_ref().as_str()) {
            let known: Vec<String> = self.widgets.iter().map(|id| format!("`{id}`")).collect();
            return Err(self.error(
                id.span(),
                format!(
                    "unknown widget `{}`; the widgets are {}",
                    id.as_ref(),
                    known.join(", ")
                ),
            ));
        }
        let (table, span) = node.settings.as_ref().map_or_else(
            || (toml::Table::new(), raw.span()),
            |settings| (settings.as_ref().clone(), settings.span()),
        );
        let (line, column) = position(self.source, span.start);
        Ok(Node::Widget(Widget {
            id: id.as_ref().clone(),
            settings: Settings {
                table,
                span,
                line,
                column,
            },
        }))
    }
}
