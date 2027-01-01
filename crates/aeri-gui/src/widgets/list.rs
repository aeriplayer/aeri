//! What every list of rows shares: one Tab stop that holds the keyboard focus, a current row,
//! the keys that move it, the menu of the current row, and the roles a screen reader goes by.
//!
//! A view keeps its own GPUI list, drawing and dragging. It implements [`ListView`], puts
//! [`keyed`] around its list and passes each row through [`row`]. The arrows along its
//! [`Layout`] and Enter are the actions `select-previous`, `select-next` and `activate`, which
//! the view handles itself. A list that holds controls of its own must leave these alone, by
//! propagating them, while the list itself does not have the focus.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::{PopupMenu, ShowContextMenu};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, App, Bounds, Context, DismissEvent, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, Orientation, ParentElement as _, Pixels,
    Point, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, UniformListScrollHandle, Window, anchored, canvas, deferred,
    div, point, px,
};

use crate::actions::{Activate, SelectNext, SelectPrevious};
use crate::keys::MENU_CONTEXT;
use crate::tokens;

/// The keymap context of a list, which the built-in keys apply in.
const CONTEXT: &str = "List";

/// The further context of a list laid out sideways.
const ACROSS: &str = "Across";

/// How a list is laid out, which says the arrows that step through it and what a screen reader
/// calls it and its rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// A grid of rows, one under another.
    Rows,
    /// Tabs, side by side.
    Tabs,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_list, no_json)]
pub(crate) struct First;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_list, no_json)]
pub(crate) struct Last;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_list, no_json)]
pub(crate) struct PageUp;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_list, no_json)]
pub(crate) struct PageDown;

/// The keys every list has, whether or not `keys.toml` names them. Bind them after the keys of
/// the `global` context and before those of a list's own, so that they win over the first and
/// lose to the second.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    // An open menu is drawn inside its list, and keeps its keys to itself.
    let context = format!("{CONTEXT} && !{MENU_CONTEXT}");
    let down = format!("{context} && !{ACROSS}");
    let across = format!("{context} && {ACROSS}");
    let context = Some(context.as_str());
    let mut bindings = vec![
        KeyBinding::new("up", SelectPrevious, Some(down.as_str())),
        KeyBinding::new("down", SelectNext, Some(down.as_str())),
        KeyBinding::new("left", SelectPrevious, Some(across.as_str())),
        KeyBinding::new("right", SelectNext, Some(across.as_str())),
        KeyBinding::new("enter", Activate, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("shift-f10", ShowContextMenu, context),
        KeyBinding::new("menu", ShowContextMenu, context),
    ];
    if cfg!(target_os = "macos") {
        bindings.push(KeyBinding::new("ctrl-enter", ShowContextMenu, context));
    }
    bindings
}

/// What builds a row's menu, for a right click and for the keys alike.
pub(crate) type RowMenu =
    Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static>;

/// A menu opened by a key, drawn at its row until it is dismissed.
struct OpenMenu {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    _dismissed: Subscription,
}

/// What a list holds of its own.
pub(crate) struct ListState {
    focus: FocusHandle,
    /// Whether the list, or something in it such as a menu, had the focus when it was last drawn.
    focused: Cell<bool>,
    menu: Option<OpenMenu>,
    /// Whether the menu of the current row is to open once that row is drawn, which it may only
    /// be after the list has scrolled to it. The request does not outlast that frame.
    opening: bool,
}

impl ListState {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            focused: Cell::new(false),
            menu: None,
            opening: false,
        }
    }

    /// What has the keyboard focus while the list does.
    pub(crate) const fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }
}

/// A view whose rows are a list.
pub(crate) trait ListView: Sized + 'static {
    const LAYOUT: Layout = Layout::Rows;

    fn list(&self) -> &ListState;
    fn list_mut(&mut self) -> &mut ListState;
    /// Brings the rows up to what there is to show.
    fn sync(&mut self, cx: &App);
    /// How many rows can be current, which a header cannot.
    fn len(&self) -> usize;
    /// The current row, unless there are no rows.
    fn current(&self) -> Option<usize>;
    /// Does what a click on the row at `position` does, and scrolls to it.
    fn go_to(&mut self, position: usize, cx: &mut Context<Self>);
    /// Scrolls so that the row at `position` is in view.
    fn reveal(&self, position: usize);
    /// The row a page after `from`, or before it when `forward` is not set.
    fn page_from(&self, from: usize, forward: bool) -> usize;
    /// Does what a right click on the row at `position` does before its menu opens.
    fn context_row(&mut self, _position: usize) {}
    /// The menu of the current row, unless rows have none.
    fn menu(&self, _cx: &Context<Self>) -> Option<RowMenu> {
        None
    }
}

/// How many rows of one height `scroll`'s list shows at once, and at least one.
pub(crate) fn rows_per_page(scroll: &UniformListScrollHandle) -> usize {
    let height = scroll.0.borrow().base_handle.bounds().size.height;
    (1..=u16::MAX)
        .take_while(|&rows| tokens::ROW_HEIGHT * f32::from(rows) <= height)
        .count()
        .max(1)
}

/// Where a list is drawn: the window and the context of its view.
pub(crate) type Drawing<'a, 'b, V> = (&'a Window, &'a Context<'b, V>);

/// `element` as a list called `name`, with `context` as a further keymap context of its own.
pub(crate) fn keyed<V: ListView>(
    element: Stateful<gpui_kit::Div>,
    view: &V,
    context: &str,
    name: SharedString,
    (window, cx): Drawing<'_, '_, V>,
) -> Stateful<gpui_kit::Div> {
    let state = view.list();
    show_current_on_arrival(view, window, cx);
    let size = window.viewport_size();
    let menu = state.menu.as_ref().map(|open| (open.menu.clone(), open.at));
    // A pane too small to show a row draws no mark to open the menu. A deferred element is
    // painted after the rows, so the request ends with the frame that should have opened it.
    let unanswered = state.opening.then(|| {
        let view = cx.entity().downgrade();
        deferred(canvas(
            |_, _, _| (),
            move |_, (), _, cx| {
                view.update(cx, |this, _| this.list_mut().opening = false)
                    .ok();
            },
        ))
    });
    let element = match V::LAYOUT {
        Layout::Rows => element
            .key_context(format!("{CONTEXT} {context}").as_str())
            .role(Role::Grid)
            .aria_row_count(view.len()),
        Layout::Tabs => element
            .key_context(format!("{CONTEXT} {ACROSS} {context}").as_str())
            .role(Role::TabList)
            .aria_orientation(Orientation::Horizontal),
    };
    element
        .children(unanswered)
        .track_focus(&state.focus)
        .aria_label(name)
        .on_action(cx.listener(|this, _: &First, window, cx| {
            move_to(this, |_, _, _| 0, window, cx);
        }))
        .on_action(cx.listener(|this, _: &Last, window, cx| {
            move_to(this, |_, _, last| last, window, cx);
        }))
        .on_action(cx.listener(|this, _: &PageUp, window, cx| {
            move_to(
                this,
                |this, from, _| this.page_from(from, false),
                window,
                cx,
            );
        }))
        .on_action(cx.listener(|this, _: &PageDown, window, cx| {
            move_to(this, |this, from, _| this.page_from(from, true), window, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowContextMenu, window, cx| {
            if !this.list().focus.is_focused(window) {
                cx.propagate();
                return;
            }
            this.sync(cx);
            let Some(current) = this.current().filter(|_| this.menu(cx).is_some()) else {
                cx.propagate();
                return;
            };
            this.context_row(current);
            this.reveal(current);
            this.list_mut().opening = true;
            cx.notify();
        }))
        .when_some(menu, |element, (menu, at)| {
            // Over all of the window, as under a right click's menu: nothing behind scrolls.
            let blocker = div()
                .w(size.width)
                .h(size.height)
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    anchored()
                        .position(at)
                        .snap_to_window_with_margin(px(8.0))
                        .child(menu),
                );
            element.child(
                deferred(anchored().position(Point::default()).child(blocker)).with_priority(
                    gpui_kit::base::layer_priority(gpui_kit::base::POPUP_PRIORITY),
                ),
            )
        })
}

/// Scrolls to the current row when a key has brought the focus to the list. A click must not:
/// the rows would move from under the pointer.
///
/// This is seen while drawing because GPUI's focus listeners also fire when the window becomes
/// active again, which would scroll a list that never lost the focus.
fn show_current_on_arrival<V: ListView>(view: &V, window: &Window, cx: &App) {
    let state = view.list();
    let within = state.focus.contains_focused(window, cx);
    let arrived = !state.focused.replace(within) && state.focus.is_focused(window);
    if arrived
        && window.last_input_was_keyboard()
        && let Some(current) = view.current()
    {
        view.reveal(current);
    }
}

/// Goes to the row `to` picks, given the current row and the last.
fn move_to<V: ListView>(
    view: &mut V,
    to: impl FnOnce(&V, usize, usize) -> usize,
    window: &Window,
    cx: &mut Context<V>,
) {
    if !view.list().focus.is_focused(window) {
        cx.propagate();
        return;
    }
    view.sync(cx);
    let (Some(from), Some(last)) = (view.current(), view.len().checked_sub(1)) else {
        return;
    };
    let to = to(view, from, last).min(last);
    view.go_to(to, cx);
}

/// What a screen reader is told of a row, besides what the list knows of it.
pub(crate) struct RowFacts {
    pub(crate) name: SharedString,
    pub(crate) position: usize,
    pub(crate) selected: bool,
}

/// `element` as a row of `view`'s list. The current one is reported as having the focus while
/// the list has it, and is marked.
pub(crate) fn row<V: ListView>(
    element: Stateful<gpui_kit::Div>,
    view: &V,
    facts: RowFacts,
    window: &Window,
    cx: &Context<V>,
) -> Stateful<gpui_kit::Div> {
    let RowFacts {
        name,
        position,
        selected,
    } = facts;
    let element = element
        .relative()
        .role(match V::LAYOUT {
            Layout::Rows => Role::Row,
            Layout::Tabs => Role::Tab,
        })
        .aria_label(name)
        .aria_selected(selected)
        .aria_position_in_set(position + 1)
        .aria_size_of_set(view.len());
    if view.current() != Some(position) {
        return element;
    }
    let element = element.aria_active_descendant();
    if !view.list().focus.contains_focused(window, cx) {
        return element;
    }
    element.child(current_mark(cx))
}

/// The frame around the current row, which also opens that row's menu when one is asked for.
fn current_mark<V: ListView>(cx: &Context<V>) -> impl IntoElement + use<V> {
    let view = cx.entity().downgrade();
    let place = canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, cx| {
            let opening = view
                .update(cx, |this, _| std::mem::take(&mut this.list_mut().opening))
                .unwrap_or(false);
            if opening {
                window.defer(cx, move |window, cx| {
                    let at = point(bounds.left(), bounds.bottom());
                    view.update(cx, |this, cx| open_menu(this, at, window, cx))
                        .ok();
                });
            }
        },
    )
    .size_full();
    div()
        .id("current-row")
        .absolute()
        .inset_0()
        .border_1()
        .border_color(cx.theme().ring)
        .child(place)
        .test_support()
}

/// Opens the current row's menu at `at`. What it picks is done by the list, which takes the
/// focus back when the menu is gone.
fn open_menu<V: ListView>(
    view: &mut V,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let Some(build) = view.menu(cx) else {
        return;
    };
    let focus = view.list().focus.clone();
    let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
        build(menu.action_context(focus), window, cx)
    });
    let dismissed = cx.subscribe_in(&menu, window, |view, _, _: &DismissEvent, _, cx| {
        view.list_mut().menu = None;
        cx.notify();
    });
    menu.focus_handle(cx).focus(window, cx);
    view.list_mut().menu = Some(OpenMenu {
        menu,
        at,
        _dismissed: dismissed,
    });
    cx.notify();
}

#[cfg(test)]
pub(super) mod tests;
