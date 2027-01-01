//! The window's content: the layout tree drawn as resizable splits, tab stacks and widgets.

use std::collections::HashMap;
use std::num::NonZeroU32;

use aeri_layout::{Axis, shares};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, SharedString, Styled as _, Window, div, px,
};

use crate::load::BuiltNode;
use crate::tokens;
use crate::widgets::control;

/// A size in whole pixels, which the first sizes of the panes are cut from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    pub(crate) width: u16,
    pub(crate) height: u16,
}

impl Extent {
    /// The length of this extent along `axis`: the width of a row, the height of a column.
    const fn along(self, axis: Axis) -> u16 {
        match axis {
            Axis::Row => self.width,
            Axis::Column => self.height,
        }
    }

    /// The extents of the panes of a split of this extent, one per weight.
    fn divided(self, axis: Axis, weights: &[NonZeroU32]) -> Vec<Self> {
        shares(self.along(axis), weights)
            .into_iter()
            .map(|share| match axis {
                Axis::Row => Self {
                    width: share,
                    ..self
                },
                Axis::Column => Self {
                    height: share,
                    ..self
                },
            })
            .collect()
    }
}

/// The page a tab stack of `count` pages shows, when `chosen` was the one picked: the first, when
/// there was none or it is gone.
fn shown_page(chosen: Option<usize>, count: usize) -> usize {
    chosen.filter(|chosen| *chosen < count).unwrap_or(0)
}

/// The layout, built.
pub(crate) struct Shell {
    root: BuiltNode,
    /// The window's size when it opened.
    extent: Extent,
    /// The page each tab stack shows, by its place in the tree.
    pages: HashMap<String, usize>,
    /// Where focus rests when nothing in the window has it, so that the keys that belong to the
    /// window (`!Input` in `keys.toml`) have a context to be true of.
    focus: FocusHandle,
    /// The menus, where the system draws none.
    menu_row: Option<Entity<AppMenuBar>>,
}

impl Shell {
    pub(crate) fn new(
        root: BuiltNode,
        extent: Extent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            root,
            extent,
            pages: HashMap::new(),
            focus,
            menu_row: None,
        }
    }

    /// Draws `row` above the layout.
    pub(crate) fn with_menu_row(mut self, row: Option<Entity<AppMenuBar>>) -> Self {
        self.menu_row = row;
        self
    }

    fn element(
        &self,
        node: &BuiltNode,
        path: &str,
        extent: Extent,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            BuiltNode::View(view) => view.clone().into_any_element(),
            BuiltNode::Split { axis, panes } => {
                let weights: Vec<_> = panes.iter().map(|(weight, _)| *weight).collect();
                let id = SharedString::from(path.to_owned());
                let mut group = match axis {
                    Axis::Row => h_resizable(id),
                    Axis::Column => v_resizable(id),
                };
                let extents = extent.divided(*axis, &weights);
                for (index, ((_, child), inner_extent)) in panes.iter().zip(extents).enumerate() {
                    let inner = self.element(child, &format!("{path}/{index}"), inner_extent, cx);
                    group = group.child(
                        resizable_panel()
                            .size(px(f32::from(inner_extent.along(*axis))))
                            .size_range(tokens::ROW_HEIGHT..Pixels::MAX)
                            .child(div().size_full().overflow_hidden().child(inner)),
                    );
                }
                div().size_full().child(group).into_any_element()
            }
            BuiltNode::Tabs { pages } => {
                let shown = shown_page(self.pages.get(path).copied(), pages.len());
                let key = path.to_owned();
                let bar = TabBar::new(SharedString::from(path.to_owned()))
                    .selected_index(shown)
                    .on_click(cx.listener(move |this, index: &usize, _, cx| {
                        this.pages.insert(key.clone(), *index);
                        cx.notify();
                    }))
                    .children(
                        pages
                            .iter()
                            .map(|(title, _)| Tab::new().label(title.clone())),
                    );
                let page = pages.get(shown).map_or_else(
                    || div().into_any_element(),
                    |(_, child)| self.element(child, &format!("{path}/{shown}"), extent, cx),
                );
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(control(bar))
                    .child(div().flex_1().child(page))
                    .into_any_element()
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let extent = self.extent;
        let focus = self.focus.clone();
        div()
            .id("shell")
            .size_full()
            .key_context(crate::keys::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&focus, cx);
                }
            })
            .flex()
            .flex_col()
            .when_some(self.menu_row.clone(), |shell, row| {
                shell.child(
                    div()
                        .id("menu-row")
                        // Not in `control`: the bar fills the row, and would not fill a box in it.
                        .key_context(crate::keys::CONTROL_CONTEXT)
                        .flex_none()
                        .h(tokens::MENU_ROW_HEIGHT)
                        .px(tokens::SPACE_2)
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(row),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.element(&self.root, "root", extent, cx)),
            )
    }
}

#[cfg(test)]
mod tests;
