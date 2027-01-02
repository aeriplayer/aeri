//! Edit mode: a frame and a menu on each pane and tab stack, which clicks do not get through to
//! a widget, and the bar that undoes and ends it. Dragging a frame is in [`super::drag`].

use aeri_layout::{Edit, Side, add_tab, remove, rename_tab, replace, split};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Stateful, Styled as _, WeakEntity, Window, div,
};

use super::change::{Request, Step};
use super::drag::Target;
use super::keyboard::{STOP_CONTEXT, TabStop};
use super::{Shell, element_id, settings, shown_page};
use crate::load::{BuiltNode, Placed};
use crate::tokens;
use crate::widget::WidgetEntry;
use crate::widgets::{REGISTRY, control};

/// What choosing a widget in a pane's menu does with it.
#[derive(Debug, Clone, Copy)]
enum Pick {
    Split(Side),
    Replace,
    /// `first` is what the pane's own tab is called, when it gets a stack of tabs.
    AddTab {
        first: &'static str,
    },
}

impl Pick {
    /// What the submenu of widgets that do this is called.
    const fn label(self) -> &'static str {
        match self {
            Self::Split(Side::Left) => "Split left",
            Self::Split(Side::Right) => "Split right",
            Self::Split(Side::Above) => "Split above",
            Self::Split(Side::Below) => "Split below",
            Self::Replace => "Replace with",
            Self::AddTab { .. } => "Add a tab",
        }
    }
}

/// The menu of a pane or of a tab stack.
#[derive(Clone)]
struct PaneMenu {
    shell: WeakEntity<Shell>,
    place: Vec<usize>,
    /// Whether widgets are left without this pane.
    removable: bool,
}

/// What the button of a pane or stack does while a pane is held: nothing of its own.
#[derive(Clone, Copy)]
enum Holding {
    /// Nothing is held.
    Nothing,
    /// This is what is held, and its button puts it back.
    This,
    /// The held pane can go here, and the menu says where.
    Target(Target),
}

impl PaneMenu {
    /// A submenu of every widget, each doing `pick`.
    fn widgets(
        &self,
        menu: PopupMenu,
        pick: Pick,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let held = self.clone();
        menu.submenu(pick.label(), window, cx, move |menu, _, _| {
            REGISTRY.iter().fold(menu, |menu, entry| {
                let held = held.clone();
                menu.item(PopupMenuItem::new(entry.name).on_click(move |_, _, cx| {
                    // Nothing is left to change once the window is gone.
                    let _ = held
                        .shell
                        .update(cx, |shell, cx| shell.pick(&held.place, pick, entry, cx));
                }))
            })
        })
    }

    fn splits(
        &self,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        [Side::Left, Side::Right, Side::Above, Side::Below]
            .into_iter()
            .fold(menu, |menu, side| {
                self.widgets(menu, Pick::Split(side), window, cx)
            })
    }

    /// `Settings…`, which cannot be picked of a widget that has none.
    fn settings(&self, menu: PopupMenu, placed: &Placed) -> PopupMenu {
        let held = self.clone();
        let entry = REGISTRY.iter().find(|entry| entry.id == placed.spec.id);
        let has_any = entry.is_some_and(|entry| !entry.fields.is_empty());
        let settings = placed.spec.settings.clone();
        menu.item(PopupMenuItem::new("Settings…").disabled(!has_any).on_click(
            move |_, window, cx| {
                let (held, settings) = (held.clone(), settings.clone());
                // Once the menu is gone, which gives the focus back as it goes.
                window.defer(cx, move |window, cx| {
                    let Some(entry) = entry else { return };
                    let Some(shell) = held.shell.upgrade() else {
                        return;
                    };
                    let fallbacks = shell.read(cx).models.fallbacks.clone();
                    let target = settings::Target {
                        shell: held.shell,
                        place: held.place,
                        entry,
                        settings,
                        fallbacks,
                    };
                    settings::open(target, window, cx);
                });
            },
        ))
    }

    /// `Move…`, which picks up the pane of the widget called `name`.
    fn moving(&self, menu: PopupMenu, name: &'static str, movable: bool) -> PopupMenu {
        let held = self.clone();
        menu.item(
            PopupMenuItem::new("Move…")
                .disabled(!movable)
                .on_click(move |_, window, cx| {
                    let place = held.place.clone();
                    // Nothing is left to change once the window is gone.
                    let _ = held
                        .shell
                        .update(cx, |shell, cx| shell.pick_up(place, name, window, cx));
                }),
        )
    }

    /// Where on this `target` the held pane can go.
    fn put(&self, menu: PopupMenu, target: Target) -> PopupMenu {
        let held = self.clone();
        Shell::places(menu, target, move |at, window, cx| {
            let place = held.place.clone();
            // Nothing is left to change once the window is gone.
            let _ = held
                .shell
                .update(cx, |shell, cx| shell.put_down(place, at, window, cx));
        })
    }

    fn removal(&self, menu: PopupMenu) -> PopupMenu {
        let held = self.clone();
        menu.separator().item(
            PopupMenuItem::new("Remove")
                .disabled(!self.removable)
                .on_click(move |_, _, cx| {
                    let place = held.place.clone();
                    // Nothing is left to change once the window is gone.
                    let _ = held.shell.update(cx, |shell, _| {
                        shell.change(Box::new(move |file| remove(file, &place)));
                    });
                }),
        )
    }

    /// Asks what the tab of page `page` of the stack at `place`, now `title`, is to be called.
    fn rename(&self, page: usize, title: &str, window: &mut Window, cx: &mut App) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title.to_owned()));
        let (shell, place) = (self.shell.clone(), self.place.clone());
        let typed = input.clone();
        let save = move |window: &mut Window, cx: &mut App| {
            let title = typed.read(cx).value().trim().to_owned();
            // A tab with no name cannot be told from the next.
            if title.is_empty() {
                return;
            }
            let place = place.clone();
            // Nothing is left to change once the window is gone.
            let _ = shell.update(cx, |shell, _| {
                shell.change(Box::new(move |file| {
                    rename_tab(file, &place, page, &title);
                    Edit {
                        reveal: Some((place, page)),
                        ..Edit::default()
                    }
                }));
            });
            window.close_dialog(cx);
        };
        let entered = save.clone();
        window
            .subscribe(&input, cx, move |_, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    entered(window, cx);
                }
            })
            .detach();
        let shown = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (shown, save) = (shown.clone(), save.clone());
            dialog
                .title("Rename tab")
                .content(move |content, _, _| {
                    content.child(Input::new(&shown).aria_label("Name of the tab"))
                })
                // Enter in the box is what saves, and the dialog stays while there is no name.
                .on_ok(|_, _, _| false)
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cancel-rename")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("rename-tab")
                                .label("Rename")
                                .primary()
                                .on_click(move |_, window, cx| save(window, cx)),
                        ),
                )
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }
}

/// A button that opens a pane's menu, called `name` by a screen reader.
fn menu_button(
    id: &str,
    place: &[usize],
    label: SharedString,
    name: String,
    stop: &TabStop,
) -> Button {
    let id = SharedString::from(format!("{id} {}", element_id(place)));
    Button::new(id)
        .label(label)
        .accessibility_label(name)
        .track_focus(&stop.button)
        .small()
        .primary()
}

/// What holds the button of a pane or stack and the menu that `menu` builds for it.
fn around_button(
    button: Button,
    stop: &TabStop,
    holding: Holding,
    shell: WeakEntity<Shell>,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> Stateful<Div> {
    let button = if matches!(holding, Holding::This) {
        control(button.on_click(move |_, window, cx| {
            // Nothing is left to change once the window is gone.
            let _ = shell.update(cx, |shell, cx| shell.put_back(window, cx));
        }))
    } else {
        control(button.dropdown_menu(menu))
    };
    div()
        .id("stop")
        .flex_none()
        .key_context(STOP_CONTEXT)
        .track_focus(&stop.around)
        .child(button)
}

/// What marks the held pane, and the target that has the focus.
fn mark(selector: &'static str, cx: &App) -> Div {
    gpui_kit::InteractiveElement::debug_selector(div(), move || selector.to_owned())
        .absolute()
        .inset_0()
        .bg(cx.theme().drop_target)
        .border_1()
        .border_color(cx.theme().drag_border)
}

impl Shell {
    /// Turns edit mode on.
    pub(super) fn edit_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        self.editing = Some(0);
        self.held = None;
        self.returns = window.focused(cx).map(|focused| focused.downgrade());
        self.send(Request::Record(true));
        // A widget must not go on taking the keys from under its frame.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Turns edit mode off, and forgets what could be undone.
    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send(Request::Record(false));
        self.end_editing(window, cx);
    }

    /// Leaves edit mode, and gives the focus back to what had it, if that is still there.
    pub(super) fn end_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_none() {
            return;
        }
        self.held = None;
        self.stops.clear();
        let returns = self.returns.take().and_then(|focus| focus.upgrade());
        window.focus(returns.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }

    fn pick(
        &mut self,
        place: &[usize],
        pick: Pick,
        entry: &'static WidgetEntry,
        cx: &mut Context<Self>,
    ) {
        let node = match entry.defaults() {
            Ok(settings) => aeri_layout::widget(entry.id, settings),
            Err(error) => {
                let problem = format!("{}: its default settings are not TOML: {error}", entry.id);
                return self.report(problem, cx);
            }
        };
        let place = place.to_vec();
        let name = entry.name;
        self.change(Box::new(move |file| match pick {
            Pick::Split(side) => split(file, &place, side, node),
            Pick::Replace => replace(file, &place, node),
            Pick::AddTab { first } => add_tab(file, &place, node, first, name),
        }));
    }

    fn pane_menu(&self, place: &[usize], held: &BuiltNode, cx: &Context<Self>) -> PaneMenu {
        PaneMenu {
            shell: cx.weak_entity(),
            place: place.to_vec(),
            removable: held.views().len() < self.root.views().len(),
        }
    }

    /// The widget of `placed`, under a frame with its menu. A page of a tab stack gets tabs added
    /// by the stack's own menu.
    pub(super) fn frame(&self, placed: &Placed, place: &[usize], cx: &Context<Self>) -> AnyElement {
        let name = REGISTRY
            .iter()
            .find(|entry| entry.id == placed.spec.id)
            .map_or(placed.spec.id, |entry| entry.name);
        let paged = place
            .split_last()
            .and_then(|(_, parent)| self.root.at(parent))
            .is_some_and(|parent| matches!(parent, BuiltNode::Tabs { .. }));
        let menu = PaneMenu {
            shell: cx.weak_entity(),
            place: place.to_vec(),
            removable: self.root.views().len() > 1,
        };
        let configured = placed.clone();
        let movable = self.stops.keys().any(|target| self.takes(place, target));
        let holding = self.holding(place, Target::Pane);
        let frame = div()
            .id(SharedString::from(format!("frame {}", element_id(place))))
            .absolute()
            .inset_0();
        let frame = self.draggable(frame, place, name, cx);
        let view = placed.view.clone();
        let Some(handles) = self.stops.get(place) else {
            return view.into_any_element();
        };
        let accessible = self.pane_name(name, place);
        let button = menu_button(
            "pane",
            place,
            format!("{name} pane").into(),
            accessible,
            handles,
        );
        let button = around_button(
            button,
            handles,
            holding,
            cx.weak_entity(),
            move |popup, window, cx| {
                if let Holding::Target(target) = holding {
                    return menu.put(popup, target);
                }
                let popup = menu.splits(popup, window, cx);
                let popup = menu.widgets(popup, Pick::Replace, window, cx);
                let popup = if paged {
                    popup
                } else {
                    let pick = Pick::AddTab { first: name };
                    menu.widgets(popup, pick, window, cx)
                };
                let popup = menu.settings(popup, &configured);
                let popup = menu.moving(popup, name, movable);
                menu.removal(popup)
            },
        );
        let marked = self.marked(place).map(|selector| mark(selector, cx));
        div()
            .relative()
            .size_full()
            .child(div().size_full().track_focus(&handles.widget).child(view))
            .child(
                frame
                    // Nothing under the frame is hovered or clicked.
                    .occlude()
                    .border_1()
                    .border_color(cx.theme().primary)
                    .flex()
                    .items_start()
                    .justify_start()
                    .p(tokens::SPACE_2)
                    .children(marked)
                    .child(button),
            )
            .into_any_element()
    }

    /// What the button at `place`, which takes a pane as `target`, does.
    fn holding(&self, place: &[usize], target: Target) -> Holding {
        match &self.held {
            Some(held) if held.place == place => Holding::This,
            Some(_) if self.can_take(place) => Holding::Target(target),
            Some(_) | None => Holding::Nothing,
        }
    }

    /// Which mark what is at `place` gets, by the name tests find it with.
    fn marked(&self, place: &[usize]) -> Option<&'static str> {
        if self.held.as_ref().is_some_and(|held| held.place == place) {
            Some("held")
        } else {
            (self.aimed.as_deref() == Some(place)).then_some("aimed")
        }
    }

    /// The tabs of the stack `node`, and beside them the menu of the stack.
    pub(super) fn stack_bar(
        &self,
        tabs: Div,
        node: &BuiltNode,
        place: &[usize],
        cx: &Context<Self>,
    ) -> AnyElement {
        let menu = self.pane_menu(place, node, cx);
        let page = match node {
            BuiltNode::Tabs { pages } => shown_page(self.pages.get(place).copied(), pages.len()),
            BuiltNode::View(_) | BuiltNode::Split { .. } => 0,
        };
        let title = match node {
            BuiltNode::Tabs { pages } => pages.get(page).map(|(title, _)| title.clone()),
            BuiltNode::View(_) | BuiltNode::Split { .. } => None,
        }
        .unwrap_or_default();
        let Some(handles) = self.stops.get(place) else {
            return tabs.into_any_element();
        };
        let holding = self.holding(place, Target::Tabs);
        let accessible = self.stack_name(&title, place);
        let button = menu_button("stack", place, "Tab stack".into(), accessible, handles);
        let button = around_button(
            button,
            handles,
            holding,
            cx.weak_entity(),
            move |popup, window, cx| {
                if let Holding::Target(target) = holding {
                    return menu.put(popup, target);
                }
                let popup = menu.splits(popup, window, cx);
                // The stack has its pages, so no name is needed for a first one.
                let pick = Pick::AddTab { first: "" };
                let popup = menu.widgets(popup, pick, window, cx);
                let held = menu.clone();
                let title = title.clone();
                let popup = popup.item(PopupMenuItem::new("Rename tab…").on_click(
                    move |_, window, cx| {
                        let (held, title) = (held.clone(), title.clone());
                        // Once the menu is gone, which gives the focus back as it goes.
                        window.defer(cx, move |window, cx| {
                            held.rename(page, &title, window, cx);
                        });
                    },
                ));
                menu.removal(popup)
            },
        );
        let bar = div()
            .id(SharedString::from(format!("bar {}", element_id(place))))
            .relative()
            .flex()
            .items_center()
            .children(self.marked(place).map(|selector| mark(selector, cx)))
            .child(div().flex_1().min_w_0().child(tabs))
            .child(button);
        self.page_target(bar, place, cx).into_any_element()
    }

    /// What says that edit mode is on, undoes and ends it.
    pub(super) fn edit_bar(steps: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("edit-bar")
            .flex()
            .flex_none()
            .items_center()
            .gap(tokens::SPACE_2)
            .px(tokens::SPACE_2)
            .py(tokens::SPACE_2)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .child(Label::new("Editing the layout").id("editing")),
            )
            .child(control(
                Button::new("undo-layout")
                    .label("Undo")
                    .small()
                    .disabled(steps == 0)
                    .on_click(cx.listener(|this, _, _, _| this.ask(Step::Undo))),
            ))
            .child(control(
                Button::new("done-layout")
                    .label("Done")
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.done(window, cx))),
            ))
    }
}

#[cfg(test)]
pub(super) mod tests;
