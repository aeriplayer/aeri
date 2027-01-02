//! The window's content: the layout tree drawn as resizable splits, tab stacks and widgets.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;

use aeri_layout::{Axis, Edit, resize, shares};
use aeri_player::ConfigFile;
use aeri_script::Format;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, Entity, EntityId, FocusHandle, InteractiveElement as _, IntoElement,
    KeyContext, MouseButton, ParentElement as _, Pixels, Render, SharedString, Styled as _,
    WeakFocusHandle, Window, div, px, size,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::actions::{FocusSearch, NewPlaylist};
use crate::load::{BuiltNode, Loaded, Reuse, weights_of};
use crate::models::{Models, Request};
use crate::presentation::window_title;
use crate::tokens;
use crate::widgets::control;
use keyboard::{NextStop, PreviousStop, PutBack};

mod change;
mod drag;
mod edit;
mod keyboard;
mod named;
mod settings;
mod shelf;

pub(crate) use named::Layouts;

pub(crate) use change::Change;
pub(crate) use keyboard::bindings;

/// A size in whole pixels, which the first sizes of the panes are cut from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    pub(crate) width: u16,
    pub(crate) height: u16,
}

impl Extent {
    /// The size a layout gives its window.
    pub(crate) fn of(window: &aeri_layout::Window) -> Self {
        let pixels = |value: NonZeroU32| u16::try_from(value.get()).unwrap_or(u16::MAX);
        Self {
            width: pixels(window.width),
            height: pixels(window.height),
        }
    }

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

/// The place of the child at `index` of the node at `place`: the indices to take from the root.
fn within(place: &[usize], index: usize) -> Vec<usize> {
    [place, &[index]].concat()
}

/// What the element drawing the node at `place` is named.
fn element_id(place: &[usize]) -> SharedString {
    let mut id = "root".to_owned();
    for index in place {
        id.push('/');
        id.push_str(&index.to_string());
    }
    id.into()
}

/// The page each tab stack shows, by its place in the tree.
pub(crate) type Pages = HashMap<Vec<usize>, usize>;

/// The page a tab stack of `count` pages shows, when `chosen` was the one picked: the first, when
/// there was none or it is gone.
fn shown_page(chosen: Option<usize>, count: usize) -> usize {
    chosen.filter(|chosen| *chosen < count).unwrap_or(0)
}

/// The views of `node`, which is at `place`, that are on screen when each tab stack shows what
/// `pages` says.
fn on_screen(node: &BuiltNode, place: &[usize], pages: &Pages, views: &mut HashSet<EntityId>) {
    match node {
        BuiltNode::View(placed) => {
            views.insert(placed.view.entity_id());
        }
        BuiltNode::Split { panes, .. } => {
            for (index, (_, pane)) in panes.iter().enumerate() {
                on_screen(pane, &within(place, index), pages, views);
            }
        }
        BuiltNode::Tabs { pages: held } => {
            let shown = shown_page(pages.get(place).copied(), held.len());
            if let Some((_, page)) = held.get(shown) {
                on_screen(page, &within(place, shown), pages, views);
            }
        }
    }
}

/// Makes each tab stack in `node` show the first of its pages that holds one of `views`, and
/// else the page that the stack at its place showed, which `before` says.
fn keep_pages(
    node: &BuiltNode,
    place: &[usize],
    views: &HashSet<EntityId>,
    before: &Pages,
    pages: &mut Pages,
) {
    match node {
        BuiltNode::View(_) => {}
        BuiltNode::Split { panes, .. } => {
            for (index, (_, pane)) in panes.iter().enumerate() {
                keep_pages(pane, &within(place, index), views, before, pages);
            }
        }
        BuiltNode::Tabs { pages: held } => {
            let kept = held
                .iter()
                .position(|(_, page)| page.views().iter().any(|view| views.contains(view)))
                .or_else(|| before.get(place).copied());
            if let Some(kept) = kept {
                pages.insert(place.to_vec(), kept);
            }
            for (index, (_, page)) in held.iter().enumerate() {
                keep_pages(page, &within(place, index), views, before, pages);
            }
        }
    }
}

/// The views of each tab stack in `node`, in the order its pages have them.
fn stacks(node: &BuiltNode, views: &mut HashSet<Vec<EntityId>>) {
    match node {
        BuiltNode::View(_) => {}
        BuiltNode::Split { panes, .. } => {
            for (_, pane) in panes {
                stacks(pane, views);
            }
        }
        BuiltNode::Tabs { pages: held } => {
            views.insert(node.views());
            for (_, page) in held {
                stacks(page, views);
            }
        }
    }
}

/// Makes each tab stack in `node` that is not one of `stood`, the [`stacks`] from before an undo,
/// show what `earlier` says the stack at its place showed before the change now undone.
fn show_again(
    node: &BuiltNode,
    place: &[usize],
    stood: &HashSet<Vec<EntityId>>,
    earlier: &Pages,
    pages: &mut Pages,
) {
    match node {
        BuiltNode::View(_) => {}
        BuiltNode::Split { panes, .. } => {
            for (index, (_, pane)) in panes.iter().enumerate() {
                show_again(pane, &within(place, index), stood, earlier, pages);
            }
        }
        BuiltNode::Tabs { pages: held } => {
            if !stood.contains(&node.views()) {
                let shown = shown_page(earlier.get(place).copied(), held.len());
                pages.insert(place.to_vec(), shown);
            }
            for (index, (_, page)) in held.iter().enumerate() {
                show_again(page, &within(place, index), stood, earlier, pages);
            }
        }
    }
}

/// The layout, built.
pub(crate) struct Shell {
    root: BuiltNode,
    /// The size the layout gives the window.
    extent: Extent,
    /// What the window's title is made from while a track plays.
    title: Format,
    models: Models,
    pages: Pages,
    /// Where focus rests when nothing in the window has it, so that the keys that belong to the
    /// window (`!Input` in `keys.toml`) have a context to be true of.
    focus: FocusHandle,
    /// The menus, where the system draws none.
    menu_row: Option<Entity<AppMenuBar>>,
    /// To the task that writes the layout file.
    changes: UnboundedSender<change::Request>,
    /// How often the file was found written by something else, and read again.
    reread: u64,
    /// What was said of the last change that was not saved, until one is.
    unsaved: Option<SharedString>,
    /// While edit mode is on, how many changes can be undone.
    editing: Option<usize>,
    /// The layouts there are, once they have been read.
    layouts: Option<Layouts>,
    /// Where the pane being dragged would go if it were let go.
    landing: Option<drag::Landing>,
    /// The focus handles of the panes and tab stacks of edit mode, by place.
    stops: HashMap<Vec<usize>, keyboard::TabStop>,
    /// The pane picked up by key, to be moved.
    held: Option<keyboard::Held>,
    /// The target that has the focus while a pane is held, which is marked.
    aimed: Option<Vec<usize>>,
    /// What had the focus when edit mode began, which gets it back when it ends.
    returns: Option<WeakFocusHandle>,
}

impl Shell {
    /// The shell showing `loaded`, which `file` holds.
    pub(crate) fn new(
        loaded: Loaded,
        file: ConfigFile,
        models: &Models,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // What had focus can go with a layout, or with a tab's page.
        cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx))
            .detach();
        cx.observe_in(&models.playback, window, |this, _, window, cx| {
            this.retitle(window, cx);
        })
        .detach();
        cx.observe_in(&models.error, window, |this, _, window, cx| {
            this.retitle(window, cx);
        })
        .detach();
        cx.observe_in(
            &models.requests,
            window,
            |this, requests, window, cx| match requests.read(cx).0.clone() {
                Some(Request::EditLayout) => this.edit_layout(window, cx),
                Some(Request::SwitchLayout(name)) => this.ask(change::Step::Switch(name)),
                Some(Request::SaveLayoutAs) => this.save_layout_as(window, cx),
                Some(Request::ResetLayout) => this.reset_layout(window, cx),
                Some(Request::FocusSearch | Request::NewPlaylist) | None => {}
            },
        )
        .detach();
        let changes = change::writer(file, models.fallbacks.clone(), window, cx);
        let Loaded {
            name: _,
            window: given,
            title,
            root,
        } = loaded;
        let shell = Self {
            root: root.build(&mut Reuse::default(), models, window, cx),
            extent: Extent::of(&given),
            title,
            models: models.clone(),
            pages: HashMap::new(),
            focus,
            menu_row: None,
            changes,
            reread: 0,
            unsaved: None,
            editing: None,
            layouts: None,
            landing: None,
            stops: HashMap::new(),
            held: None,
            aimed: None,
            returns: None,
        };
        // The models notify only when they change, and nothing has yet.
        shell.retitle(window, cx);
        shell
    }

    /// Draws `row` above the layout.
    pub(crate) fn with_menu_row(mut self, row: Option<Entity<AppMenuBar>>) -> Self {
        self.menu_row = row;
        self
    }

    /// Writes `change` to the layout file, then shows what the file says.
    pub(crate) fn change(&self, change: Change) {
        self.ask(change::Step::Change(change));
    }

    fn ask(&self, change: change::Step) {
        self.send(change::Request::Step(change::Asked {
            on: self.reread,
            shown: self.pages.clone(),
            change,
        }));
    }

    fn send(&self, request: change::Request) {
        // The writer ends only when aeri quits.
        let _ = self.changes.send(request);
    }

    /// Shows `loaded` in place of the layout on screen, which `step` made it from. A widget that
    /// is in both keeps its view, and one that goes takes back what it chose.
    fn show(
        &mut self,
        loaded: Loaded,
        step: change::Made,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let change::Made { edit, earlier } = step;
        let undone = earlier.is_some();
        let Loaded {
            name: _,
            window: given,
            title,
            mut root,
        } = loaded;
        let extent = Extent::of(&given);
        if extent != self.extent {
            self.extent = extent;
            window.resize(size(
                px(f32::from(extent.width)),
                px(f32::from(extent.height)),
            ));
        }
        let mut seen = HashSet::new();
        on_screen(&self.root, &[], &self.pages, &mut seen);
        let mut stood = HashSet::new();
        stacks(&self.root, &mut stood);
        let mut reuse = Reuse::of(&self.root, edit.gone.as_deref());
        if let Some(fresh) = &edit.fresh {
            root.renew(fresh);
        }
        if let Some((was, is)) = &edit.moved
            && let Some(BuiltNode::View(placed)) = self.root.at(was)
            && let Some(view) = reuse.claim(placed.view.entity_id())
        {
            root.hold(is, view);
        }
        self.root = root.build(&mut reuse, &self.models, window, cx);
        let before = std::mem::take(&mut self.pages);
        keep_pages(&self.root, &[], &seen, &before, &mut self.pages);
        if let Some(earlier) = earlier {
            show_again(&self.root, &[], &stood, &earlier, &mut self.pages);
        }
        if let Some((stack, page)) = &edit.reveal {
            self.pages.insert(stack.clone(), *page);
        }
        self.held = None;
        if self.editing.is_some() {
            self.make_stops(cx);
            self.focus_changed(&edit, undone, window, cx);
        }
        let gone = reuse.left();
        self.models
            .browse
            .update(cx, |browse, cx| browse.forget(&gone, cx));
        self.title = title;
        self.retitle(window, cx);
        cx.notify();
    }

    fn retitle(&self, window: &mut Window, cx: &gpui_kit::App) {
        window.set_window_title(&window_title(
            &self.title,
            self.models.playback.read(cx),
            self.models.error.read(cx).as_deref(),
        ));
    }

    /// Logs why a change was not saved, and says it.
    fn report(&mut self, problem: String, cx: &mut Context<Self>) {
        tracing::warn!("{problem}");
        self.say(problem, cx);
    }

    /// Says why a change was not saved, where a command's error is said.
    fn say(&mut self, problem: String, cx: &mut Context<Self>) {
        let problem = SharedString::from(problem);
        self.unsaved = Some(problem.clone());
        self.models.error.update(cx, |error, cx| {
            *error = Some(problem);
            cx.notify();
        });
    }

    /// Takes back what [`Shell::say`] said, unless something else has been said since.
    fn retract(&mut self, cx: &mut Context<Self>) {
        let Some(unsaved) = self.unsaved.take() else {
            return;
        };
        self.models.error.update(cx, |error, cx| {
            if error.take_if(|said| *said == unsaved).is_some() {
                cx.notify();
            }
        });
    }

    /// Saves where a divider of the split at `place` was let go.
    fn dragged(&self, place: &[usize], dividers: &Entity<ResizableState>, cx: &Context<Self>) {
        let sizes = weights_of(dividers.read(cx).sizes());
        let place = place.to_vec();
        self.change(Box::new(move |file| {
            resize(file, &place, &sizes);
            Edit::default()
        }));
    }

    fn element(
        &self,
        node: &BuiltNode,
        place: &[usize],
        extent: Extent,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            BuiltNode::View(placed) if self.editing.is_none() => {
                placed.view.clone().into_any_element()
            }
            BuiltNode::View(placed) => self.frame(placed, place, cx),
            BuiltNode::Split {
                axis,
                panes,
                dividers,
            } => {
                let weights: Vec<_> = panes.iter().map(|(weight, _)| *weight).collect();
                let id = element_id(place);
                let shell = cx.weak_entity();
                let at = place.to_vec();
                let mut group = match axis {
                    Axis::Row => h_resizable(id),
                    Axis::Column => v_resizable(id),
                }
                .with_state(dividers)
                .on_resize(move |dividers, _, cx| {
                    // Nothing is left to save once the window is gone.
                    let _ = shell.update(cx, |shell, cx| shell.dragged(&at, dividers, cx));
                });
                let extents = extent.divided(*axis, &weights);
                for (index, ((_, child), inner_extent)) in panes.iter().zip(extents).enumerate() {
                    let inner = self.element(child, &within(place, index), inner_extent, cx);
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
                let shown = shown_page(self.pages.get(place).copied(), pages.len());
                let key = place.to_vec();
                let bar = TabBar::new(element_id(place))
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
                    |(_, child)| self.element(child, &within(place, shown), extent, cx),
                );
                let bar = control(bar);
                let bar = if self.editing.is_none() {
                    bar.into_any_element()
                } else {
                    self.stack_bar(bar, node, place, cx)
                };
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let extent = self.extent;
        let mut keys = KeyContext::default();
        keys.add(crate::keys::ROOT_CONTEXT);
        if self.editing.is_some() {
            self.make_stops(cx);
            keys.add(keyboard::EDITING_CONTEXT);
        }
        if self.held.is_some() {
            keys.add(keyboard::HELD_CONTEXT);
        }
        self.aimed = self
            .stops
            .iter()
            .find(|(place, stop)| self.can_take(place) && stop.around.contains_focused(window, cx))
            .map(|(place, _)| place.clone());
        let focus = self.focus.clone();
        div()
            .id("shell")
            .size_full()
            .key_context(keys)
            .track_focus(&self.focus)
            .when(self.editing.is_some(), |shell| {
                shell
                    .on_action(cx.listener(|this, _: &NextStop, window, cx| {
                        this.step(true, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &PreviousStop, window, cx| {
                        this.step(false, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &PutBack, window, cx| {
                        this.put_back(window, cx);
                    }))
                    // What these ask of a widget would take the focus into it.
                    .on_action(|_: &FocusSearch, _, _| {})
                    .on_action(|_: &NewPlaylist, _, _| {})
            })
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
            .when_some(self.editing, |shell, steps| {
                shell.child(Self::edit_bar(steps, cx))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.element(&self.root, &[], extent, cx))
                    // Last, so that it is above the dividers.
                    .when(self.editing.is_some(), |layout| {
                        layout.child(Self::drop_zone(cx))
                    }),
            )
    }
}

#[cfg(test)]
mod tests;
