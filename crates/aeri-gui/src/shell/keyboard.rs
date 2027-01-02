//! Edit mode by key. Each pane and tab stack is one Tab stop, the button of its menu, and Tab
//! passes over the widgets under the frames, so that no key reaches them. A pane is moved by
//! picking it up, which leaves Tab only what it can go to.

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{Action, Context, FocusHandle, KeyBinding, Window};

use super::drag::{At, Target};
use super::{Shell, shown_page};
use crate::keys::MENU_CONTEXT;
use crate::load::BuiltNode;
use aeri_layout::Edit;

/// The key context of the window while edit mode is on.
pub(super) const EDITING_CONTEXT: &str = "Editing";

/// The key context of the window while a pane is held.
pub(super) const HELD_CONTEXT: &str = "Held";

/// The key context around the button of a pane or tab stack, which the menu keys open.
pub(super) const STOP_CONTEXT: &str = "PaneStop";

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_edit, no_json)]
pub(super) struct NextStop;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_edit, no_json)]
pub(super) struct PreviousStop;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_edit, no_json)]
pub(super) struct PutBack;

/// The keys of edit mode, which `keys.toml` does not name.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    use gpui_kit::component::dialog::Confirm;
    let tab = format!("{EDITING_CONTEXT} && !{MENU_CONTEXT}");
    let held = format!("{HELD_CONTEXT} && !{MENU_CONTEXT}");
    // A popover takes Escape for itself, also while its menu is closed.
    let on_a_button = format!("{HELD_CONTEXT} > Popover");
    let stop = format!("{STOP_CONTEXT} && !{MENU_CONTEXT}");
    let open = Confirm { secondary: false };
    let mut bindings = vec![
        KeyBinding::new("tab", NextStop, Some(&tab)),
        KeyBinding::new("shift-tab", PreviousStop, Some(&tab)),
        KeyBinding::new("escape", PutBack, Some(&held)),
        KeyBinding::new("escape", PutBack, Some(&on_a_button)),
        KeyBinding::new("shift-f10", open.clone(), Some(&stop)),
        KeyBinding::new("menu", open.clone(), Some(&stop)),
    ];
    if cfg!(target_os = "macos") {
        bindings.push(KeyBinding::new("ctrl-enter", open, Some(&stop)));
    }
    bindings
}

/// The focus handles of the pane or tab stack at one place.
#[derive(Clone)]
pub(super) struct TabStop {
    /// Of the button of its menu, which is the Tab stop.
    pub(super) button: FocusHandle,
    /// Of what holds the button and, while it is open, the menu.
    pub(super) around: FocusHandle,
    /// Of what holds the widget under a pane's frame.
    pub(super) widget: FocusHandle,
}

/// The pane picked up to be moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    pub(super) place: Vec<usize>,
    /// What its widget is called.
    pub(super) name: &'static str,
}

impl Shell {
    /// Gives each pane and tab stack on the layout its focus handles, if it has none.
    pub(super) fn make_stops(&mut self, cx: &Context<Self>) {
        fn walk(node: &BuiltNode, place: &mut Vec<usize>, found: &mut impl FnMut(&[usize])) {
            let children: Vec<&BuiltNode> = match node {
                BuiltNode::View(_) => Vec::new(),
                BuiltNode::Split { panes, .. } => panes.iter().map(|(_, pane)| pane).collect(),
                BuiltNode::Tabs { pages } => pages.iter().map(|(_, page)| page).collect(),
            };
            if !matches!(node, BuiltNode::Split { .. }) {
                found(place);
            }
            for (index, child) in children.into_iter().enumerate() {
                place.push(index);
                walk(child, place, found);
                place.pop();
            }
        }
        let stops = &mut self.stops;
        walk(&self.root, &mut Vec::new(), &mut |place| {
            stops.entry(place.to_vec()).or_insert_with(|| TabStop {
                button: cx.focus_handle().tab_stop(true),
                around: cx.focus_handle(),
                widget: cx.focus_handle(),
            });
        });
    }

    /// Whether the held pane, if any, can go to what is at `place`.
    pub(super) fn can_take(&self, place: &[usize]) -> bool {
        self.held
            .as_ref()
            .is_some_and(|held| self.takes(&held.place, place))
    }

    /// Whether the pane at `from` can go to what is at `place`.
    pub(super) fn takes(&self, from: &[usize], place: &[usize]) -> bool {
        match self.root.at(place) {
            Some(BuiltNode::View(_)) => Target::Pane.accepts(from, place),
            Some(BuiltNode::Tabs { .. }) => Target::Tabs.accepts(from, place),
            Some(BuiltNode::Split { .. }) | None => false,
        }
    }

    /// Whether Tab stops at `focused` in edit mode.
    fn stops_at(&self, focused: &FocusHandle, window: &Window) -> bool {
        if self.held.is_some() {
            self.stops
                .iter()
                .any(|(place, stop)| stop.button == *focused && self.can_take(place))
        } else {
            !self
                .stops
                .values()
                .any(|stop| stop.widget.contains(focused, window))
        }
    }

    /// Moves the focus to the next stop of edit mode, or the one before.
    pub(super) fn step(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let start = window.focused(cx);
        let mut passed = Vec::new();
        loop {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            let Some(focused) = window.focused(cx) else {
                return;
            };
            if self.stops_at(&focused, window) {
                return;
            }
            // Round the window with nowhere to stop.
            if passed.contains(&focused) {
                break;
            }
            passed.push(focused);
        }
        if let Some(start) = start {
            window.focus(&start, cx);
        }
    }

    /// Picks up the pane at `place`, whose widget is called `name`.
    pub(super) fn pick_up(
        &mut self,
        place: Vec<usize>,
        name: &'static str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(stop) = self.stops.get(&place) {
            let button = stop.button.clone();
            // Once the menu is gone, which gives the focus back as it goes.
            window.defer(cx, move |window, cx| window.focus(&button, cx));
        }
        self.held = Some(Held { place, name });
        cx.notify();
    }

    /// Puts the held pane back where it is.
    pub(super) fn put_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = self.held.take() else {
            return;
        };
        self.focus_stop(&held.place, window, cx);
        cx.notify();
    }

    /// Moves the held pane to `at` of what is at `to`.
    pub(super) fn put_down(
        &mut self,
        to: Vec<usize>,
        at: At,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Held { place, name }) = self.held.take() else {
            return;
        };
        // On the pane that was moved, also when the move changes nothing. One that does takes
        // the focus with it once it is written.
        if let Some(stop) = self.stops.get(&place) {
            let button = stop.button.clone();
            // Once the menu is gone, which gives the focus back as it goes.
            window.defer(cx, move |window, cx| window.focus(&button, cx));
        }
        self.move_pane(place, to, at, name);
        cx.notify();
    }

    /// The items of a target's menu: where on it the held pane can go.
    pub(super) fn places(
        menu: PopupMenu,
        target: Target,
        put: impl Fn(At, &mut Window, &mut gpui_kit::App) + Clone + 'static,
    ) -> PopupMenu {
        target.places().iter().fold(menu, |menu, &(label, at)| {
            let put = put.clone();
            menu.item(
                gpui_kit::component::menu::PopupMenuItem::new(label)
                    .on_click(move |_, window, cx| put(at, window, cx)),
            )
        })
    }

    fn focus_stop(&self, place: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        if let Some(stop) = self.stops.get(place) {
            window.focus(&stop.button, cx);
        }
    }

    /// The pane or tab stack on screen where `gone` was: what is at its place now, else what is
    /// before it, else what held it.
    fn in_place_of(&self, gone: &[usize]) -> Vec<usize> {
        let mut place = gone.to_vec();
        while self.root.at(&place).is_none() {
            match place.last_mut() {
                Some(index) if *index > 0 => *index -= 1,
                _ => {
                    place.pop();
                }
            }
        }
        // A page that is not shown has no stop.
        for depth in 0..place.len() {
            let stack = place.get(..depth).unwrap_or_default();
            if let Some(BuiltNode::Tabs { pages }) = self.root.at(stack) {
                let shown = shown_page(self.pages.get(stack).copied(), pages.len());
                if let Some(page) = place.get_mut(depth) {
                    *page = shown;
                }
            }
        }
        while self.root.at(&place).is_none() {
            place.pop();
        }
        while let Some(BuiltNode::Split { .. }) = self.root.at(&place) {
            place.push(0);
        }
        place
    }

    /// Gives the focus to what `edit` changed. An undo leaves it on `Undo`, where it was pressed,
    /// while there is more to undo.
    pub(super) fn focus_changed(
        &self,
        edit: &Edit,
        undone: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing.is_none() || (undone && self.editing != Some(0)) {
            return;
        }
        let place = if let Some((_, is)) = &edit.moved {
            is.clone()
        } else if let Some(fresh) = &edit.fresh {
            fresh.clone()
        } else if let Some(gone) = &edit.gone {
            self.in_place_of(gone)
        } else if let Some((stack, _)) = &edit.reveal {
            stack.clone()
        } else if undone {
            self.in_place_of(&[])
        } else {
            return;
        };
        self.focus_stop(&place, window, cx);
    }

    /// The title of the tab that the pane at `place` is on, if it is on one.
    fn tab_of(&self, place: &[usize]) -> Option<&str> {
        (0..place.len())
            .rev()
            .find_map(|depth| match self.root.at(place.get(..depth)?)? {
                BuiltNode::Tabs { pages } => pages
                    .get(*place.get(depth)?)
                    .map(|(title, _)| title.as_str()),
                BuiltNode::View(_) | BuiltNode::Split { .. } => None,
            })
    }

    /// What a screen reader calls the button of `what`, of the pane or stack at `place`, on the
    /// tab called `tab`.
    fn stop_name(&self, what: String, tab: Option<&str>, place: &[usize]) -> String {
        let mut name = what;
        if let Some(tab) = tab {
            name = format!("{name}, {tab} tab");
        }
        match &self.held {
            Some(held) if held.place == place => format!("{name}, held"),
            Some(held) if self.can_take(place) => format!("{name}, move {} here", held.name),
            Some(_) | None => name,
        }
    }

    /// What a screen reader calls the pane at `place` of the widget called `widget`.
    pub(super) fn pane_name(&self, widget: &str, place: &[usize]) -> String {
        self.stop_name(format!("{widget} pane"), self.tab_of(place), place)
    }

    /// What a screen reader calls the tab stack at `place`, which shows the tab called `shown`.
    pub(super) fn stack_name(&self, shown: &str, place: &[usize]) -> String {
        self.stop_name("Tab stack".to_owned(), Some(shown), place)
    }
}

#[cfg(test)]
mod tests;
