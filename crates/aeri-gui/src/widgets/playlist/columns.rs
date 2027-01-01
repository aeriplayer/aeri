//! The column titles of the playlist view: one Tab stop before the rows, with a current title
//! that Left and Right move and Enter sorts by, as a click does.

use aeri_script::Direction;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, App, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    MouseButton, ParentElement as _, Role, SharedString, StatefulInteractiveElement, Styled as _,
    TestSupportExt as _, Window, div,
};

use super::{PlaylistView, can_sort, header_title};
use crate::actions::Activate;
use crate::keys::MENU_CONTEXT;
use crate::widgets::list::{First, Last, PageDown, PageUp};
use crate::widgets::track_rows::{self, cell};

/// The keymap context of the column titles.
const CONTEXT: &str = "Columns";

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_columns, no_json)]
struct PreviousColumn;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_columns, no_json)]
struct NextColumn;

/// The keys of the column titles, whether or not `keys.toml` names them. Bind them where the
/// built-in keys of lists are bound.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let context = format!("{CONTEXT} && !{MENU_CONTEXT}");
    let context = Some(context.as_str());
    vec![
        KeyBinding::new("left", PreviousColumn, context),
        KeyBinding::new("right", NextColumn, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        // All the titles are in view, so a page is all of them.
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("enter", Activate, context),
    ]
}

/// What the column titles hold of their own.
pub(super) struct Titles {
    focus: FocusHandle,
    current: usize,
}

impl Titles {
    /// `count` titles, which are a Tab stop when there are any.
    pub(super) fn new(count: usize, cx: &App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(count > 0),
            current: 0,
        }
    }
}

impl PlaylistView {
    /// Makes the title `to` picks, given the current one and the last, the current one.
    fn go_to_title(&mut self, to: impl FnOnce(usize, usize) -> usize, cx: &mut Context<Self>) {
        if let Some(last) = self.settings.columns.len().checked_sub(1) {
            self.titles.current = to(self.titles.current, last).min(last);
            cx.notify();
        }
    }

    /// Makes the title at `index` the current one. A pointer press leaves the keys with the
    /// rows, unless the titles already have them.
    fn title_pressed(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.titles.focus.is_focused(window) {
            window.focus(self.list.focus_handle(), cx);
        }
        window.prevent_default();
        self.go_to_title(|_, _| index, cx);
    }

    pub(super) fn header(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let editable = self.is_editable();
        let focused = self.titles.focus.is_focused(window);
        let cells = self
            .settings
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let sorts = can_sort(editable, column.sort.is_some());
                let current = index == self.titles.current;
                let name = title_name(&column.title, index, sorts, self.sorted);
                let title = header_title(&column.title, index, self.sorted);
                cell(column)
                    .id(("column", index))
                    .relative()
                    .role(Role::ColumnHeader)
                    .aria_label(name)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(self.settings.columns.len())
                    .child(title)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.title_pressed(index, window, cx);
                        }),
                    )
                    .when(sorts, |cell| {
                        cell.on_click(cx.listener(move |this, _, _, cx| this.sort_by(index, cx)))
                    })
                    .when(current, StatefulInteractiveElement::aria_active_descendant)
                    .when(current && focused, |cell| {
                        cell.child(
                            div()
                                .id("current-column")
                                .absolute()
                                .inset_0()
                                .border_1()
                                .border_color(cx.theme().ring)
                                .test_support(),
                        )
                    })
            });
        track_rows::header(cells, cx)
            .id("columns")
            .key_context(CONTEXT)
            .track_focus(&self.titles.focus)
            .role(Role::Row)
            .aria_label("Column titles")
            .on_action(cx.listener(|this, _: &PreviousColumn, _, cx| {
                this.go_to_title(|from, _| from.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &NextColumn, _, cx| {
                this.go_to_title(|from, _| from + 1, cx);
            }))
            .on_action(cx.listener(|this, _: &First, _, cx| this.go_to_title(|_, _| 0, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.go_to_title(|_, _| 0, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.go_to_title(|_, last| last, cx)))
            .on_action(
                cx.listener(|this, _: &PageDown, _, cx| this.go_to_title(|_, last| last, cx)),
            )
            .on_action(cx.listener(|this, _: &Activate, _, cx| {
                this.sort_by(this.titles.current, cx);
            }))
    }
}

/// A title's name to a screen reader: the title, then which way the playlist is sorted by it,
/// or that it cannot sort.
fn title_name(
    title: &str,
    index: usize,
    sorts: bool,
    sorted: Option<(usize, Direction)>,
) -> SharedString {
    let title = if title.is_empty() {
        format!("Column {}", index + 1)
    } else {
        title.to_owned()
    };
    let state = match sorted {
        _ if !sorts => ", cannot sort",
        Some((column, Direction::Ascending)) if column == index => ", sorted ascending",
        Some((column, Direction::Descending)) if column == index => ", sorted descending",
        _ => "",
    };
    format!("{title}{state}").into()
}
