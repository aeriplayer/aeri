//! The window's content: the layout tree drawn as resizable splits, tab stacks and widgets.

use std::collections::HashMap;

use aeri_layout::{Axis, shares};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, SharedString, Styled as _, Window, div, px,
};

use crate::load::BuiltNode;
use crate::tokens;

/// A size in whole pixels, which the first sizes of the panes are cut from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    pub(crate) width: u16,
    pub(crate) height: u16,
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
        }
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
                let row = *axis == Axis::Row;
                let weights: Vec<_> = panes.iter().map(|(weight, _)| *weight).collect();
                let along = shares(if row { extent.width } else { extent.height }, &weights);
                let mut group = if row {
                    h_resizable(SharedString::from(path.to_owned()))
                } else {
                    v_resizable(SharedString::from(path.to_owned()))
                };
                for (index, ((_, child), share)) in panes.iter().zip(along).enumerate() {
                    let inner_extent = if row {
                        Extent {
                            width: share,
                            ..extent
                        }
                    } else {
                        Extent {
                            height: share,
                            ..extent
                        }
                    };
                    let inner = self.element(child, &format!("{path}/{index}"), inner_extent, cx);
                    group = group.child(
                        resizable_panel()
                            .size(px(f32::from(share)))
                            .size_range(tokens::ROW_HEIGHT..Pixels::MAX)
                            .child(div().size_full().overflow_hidden().child(inner)),
                    );
                }
                div().size_full().child(group).into_any_element()
            }
            BuiltNode::Tabs { pages } => {
                let shown = self
                    .pages
                    .get(path)
                    .copied()
                    .filter(|shown| *shown < pages.len())
                    .unwrap_or(0);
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
                    .child(bar)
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
            .child(self.element(&self.root, "root", extent, cx))
    }
}
