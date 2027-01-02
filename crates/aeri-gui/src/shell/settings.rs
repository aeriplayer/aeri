//! The settings form: one dialog that draws any widget's [`Field`]s. The widget's own check reads
//! what it holds before anything is saved, and what is wrong is said beside its box.

use aeri_layout::configure;
use aeri_script::Fallbacks;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, WeakEntity, Window, div, px,
};

use super::Shell;
use crate::tokens;
use crate::widget::{Field, Kind, Place, WidgetEntry};
use crate::widgets::control;
use crate::widgets::track_rows::Align;

mod draft;

#[cfg(test)]
mod tests;

use draft::{Column, Mistake, Value, apply, value_of};

const WIDTH: Pixels = px(760.0);
const TITLE_WIDTH: Pixels = px(130.0);
const NUMBER_WIDTH: Pixels = px(64.0);
const ALIGN_WIDTH: Pixels = px(72.0);
const SORT_WIDTH: Pixels = px(140.0);
/// What a dialog takes of the window's height around the form.
const DIALOG_CHROME: Pixels = px(220.0);

/// How wide the dialog is in a window `window` wide: never up to its edges.
fn dialog_width(window: Pixels) -> Pixels {
    WIDTH.min(window - tokens::SPACE_4 * 2.)
}

/// How tall the form may be in a window `window` tall, before it scrolls.
fn form_height(window: Pixels) -> Pixels {
    (window - DIALOG_CHROME).max(tokens::ROW_HEIGHT * 4.)
}

/// The boxes of one column.
struct ColumnBoxes {
    from: toml::Table,
    title: Entity<InputState>,
    format: Entity<InputState>,
    width: Entity<InputState>,
    align: Align,
    sort: Entity<InputState>,
}

enum Boxes {
    One(Entity<InputState>),
    Column(Box<ColumnBoxes>),
}

/// One line of the form that holds boxes.
struct Line {
    /// Held by the line, so that the form can tell which one the focus is in.
    focus: FocusHandle,
    /// What its elements are named by, which stays with it when it moves.
    serial: usize,
    boxes: Boxes,
}

impl Line {
    fn first_box(&self) -> &Entity<InputState> {
        match &self.boxes {
            Boxes::One(input) => input,
            Boxes::Column(column) => &column.title,
        }
    }

    /// The box of a column's `key`, or the one box there is.
    fn box_of(&self, key: Option<&str>) -> &Entity<InputState> {
        match (&self.boxes, key) {
            (Boxes::Column(column), Some("format")) => &column.format,
            (Boxes::Column(column), Some("width")) => &column.width,
            (Boxes::Column(column), Some("sort")) => &column.sort,
            _ => self.first_box(),
        }
    }
}

/// One setting's part of the form.
struct Control {
    field: &'static Field,
    lines: Vec<Line>,
    /// Held by the button that adds a line, for the same reason as [`Line::focus`].
    adding: FocusHandle,
}

impl Control {
    /// Whether lines can be added, moved and removed.
    const fn is_list(&self) -> bool {
        matches!(self.field.kind, Kind::Keys { .. } | Kind::Columns { .. })
    }
}

/// A line of the form: which setting's it is, and where among its lines.
#[derive(Clone, Copy)]
struct At {
    control: usize,
    line: usize,
}

/// The form of one widget's settings.
struct SettingsForm {
    shell: WeakEntity<Shell>,
    place: Vec<usize>,
    entry: &'static WidgetEntry,
    /// The settings as they were when the form opened.
    base: toml::Table,
    fallbacks: Fallbacks,
    controls: Vec<Control>,
    mistake: Option<Mistake>,
    /// Holds the focus when the line that had it is removed and no other is left.
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The part of the form last scrolled into view.
    followed: Option<usize>,
    lines_made: usize,
}

/// A box holding `text`, in which Enter saves.
fn input(text: &str, window: &mut Window, cx: &mut Context<SettingsForm>) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(text.to_owned()));
    cx.subscribe_in(&input, window, |form, _, event: &InputEvent, window, cx| {
        if matches!(event, InputEvent::PressEnter { .. }) {
            form.save(window, cx);
        }
    })
    .detach();
    input
}

/// The widget whose settings a form is of.
pub(super) struct Target {
    pub(super) shell: WeakEntity<Shell>,
    pub(super) place: Vec<usize>,
    pub(super) entry: &'static WidgetEntry,
    /// Its settings as they are now.
    pub(super) settings: toml::Table,
    /// What its formats and keys are parsed against.
    pub(super) fallbacks: Fallbacks,
}

/// Opens the dialog on the settings of `target`.
pub(super) fn open(target: Target, window: &mut Window, cx: &mut App) {
    let Target {
        shell,
        place,
        entry,
        settings,
        fallbacks,
    } = target;
    let form = cx.new(|cx| {
        let mut form = SettingsForm {
            shell,
            place,
            entry,
            base: settings,
            fallbacks,
            controls: Vec::new(),
            mistake: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            followed: None,
            lines_made: 0,
        };
        form.controls = entry
            .fields
            .iter()
            .map(|field| {
                let lines = match value_of(&form.base, field) {
                    Value::Text(text) => {
                        vec![form.line(Boxes::One(input(&text, window, cx)), cx)]
                    }
                    Value::List(keys) => keys
                        .iter()
                        .map(|key| {
                            let boxes = Boxes::One(input(key, window, cx));
                            form.line(boxes, cx)
                        })
                        .collect(),
                    Value::Columns(columns) => columns
                        .iter()
                        .map(|column| {
                            let boxes = column_boxes(column, window, cx);
                            form.line(boxes, cx)
                        })
                        .collect(),
                };
                Control {
                    field,
                    lines,
                    adding: cx.focus_handle(),
                }
            })
            .collect();
        form
    });
    let title = SharedString::from(format!("{} settings", entry.name));
    let shown = form.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let (form, save) = (shown.clone(), shown.clone());
        dialog
            .w(dialog_width(window.viewport_size().width))
            .title(title.clone())
            .child(form)
            // Enter in a box is what saves, and the dialog stays while there is a mistake.
            .on_ok(|_, _, _| false)
            .overlay_closable(false)
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-settings")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("save-settings")
                            .label("Save")
                            .primary()
                            .on_click(move |_, window, cx| {
                                save.update(cx, |form, cx| form.save(window, cx));
                            }),
                    ),
            )
    });
    // After the dialog has taken the focus for itself.
    form.update(cx, |form, cx| {
        let first = form
            .controls
            .iter()
            .find_map(|control| control.lines.first());
        match first {
            Some(line) => line
                .first_box()
                .clone()
                .update(cx, |input, cx| input.focus(window, cx)),
            None => window.focus(&form.focus, cx),
        }
    });
}

fn column_boxes(column: &Column, window: &mut Window, cx: &mut Context<SettingsForm>) -> Boxes {
    Boxes::Column(Box::new(ColumnBoxes {
        from: column.from.clone(),
        title: input(&column.title, window, cx),
        format: input(&column.format, window, cx),
        width: input(&column.width, window, cx),
        align: column.align,
        sort: input(&column.sort, window, cx),
    }))
}

impl SettingsForm {
    fn line(&mut self, boxes: Boxes, cx: &App) -> Line {
        let serial = self.lines_made;
        self.lines_made += 1;
        Line {
            focus: cx.focus_handle(),
            serial,
            boxes,
        }
    }

    /// What the boxes of `control` hold.
    fn value(control: &Control, cx: &App) -> Value {
        let read = |input: &Entity<InputState>| input.read(cx).value().to_string();
        match control.field.kind {
            Kind::Format | Kind::OptionalFormat | Kind::Key => Value::Text(
                control
                    .lines
                    .first()
                    .map_or_else(String::new, |line| read(line.first_box())),
            ),
            Kind::Keys { .. } => Value::List(
                control
                    .lines
                    .iter()
                    .map(|line| read(line.first_box()))
                    .collect(),
            ),
            Kind::Columns { .. } => Value::Columns(
                control
                    .lines
                    .iter()
                    .filter_map(|line| match &line.boxes {
                        Boxes::Column(column) => Some(Column {
                            from: column.from.clone(),
                            title: read(&column.title),
                            format: read(&column.format),
                            width: read(&column.width),
                            align: column.align,
                            sort: read(&column.sort),
                        }),
                        Boxes::One(_) => None,
                    })
                    .collect(),
            ),
        }
    }

    /// The settings the form holds, when the widget can use them.
    fn settings(&self, cx: &App) -> Result<toml::Table, Mistake> {
        let mut table = self.base.clone();
        for control in &self.controls {
            apply(&mut table, control.field, &Self::value(control, cx))?;
        }
        match self.entry.load(&table, &self.fallbacks) {
            Ok(_) => Ok(table),
            Err(error) => Err(Mistake {
                at: error.place(),
                message: error.to_string(),
            }),
        }
    }

    /// Saves what the form holds and closes the dialog, or says what is wrong beside its box.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings(cx) {
            Ok(settings) => {
                let (place, id) = (self.place.clone(), self.entry.id);
                // Nothing is left to change once the window is gone.
                let _ = self.shell.update(cx, |shell, _| {
                    shell.change(Box::new(move |file| configure(file, &place, id, settings)));
                });
                window.close_dialog(cx);
            }
            Err(mistake) => {
                if let Some(input) = self.box_at(mistake.at) {
                    input.update(cx, |input, cx| input.focus(window, cx));
                }
                self.mistake = Some(mistake);
                // Brought into view also when it had the focus already.
                self.followed = None;
                cx.notify();
            }
        }
    }

    /// The box the setting at `place` is typed in.
    fn box_at(&self, place: Place) -> Option<Entity<InputState>> {
        let control = self
            .controls
            .iter()
            .find(|control| Some(control.field.key) == place.key)?;
        let (index, key) = place.entry.unwrap_or((0, None));
        control
            .lines
            .get(index)
            .map(|line| line.box_of(key).clone())
    }

    fn add(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(control) = self.controls.get(at) else {
            return;
        };
        let boxes = match control.field.kind {
            Kind::Columns { .. } => {
                let column = Column {
                    from: toml::Table::new(),
                    title: String::new(),
                    format: String::new(),
                    width: String::new(),
                    align: Align::default(),
                    sort: String::new(),
                };
                column_boxes(&column, window, cx)
            }
            _ => Boxes::One(input("", window, cx)),
        };
        let line = self.line(boxes, cx);
        line.first_box()
            .update(cx, |input, cx| input.focus(window, cx));
        if let Some(control) = self.controls.get_mut(at) {
            control.lines.push(line);
        }
        self.mistake = None;
        cx.notify();
    }

    fn remove(&mut self, at: At, window: &mut Window, cx: &mut Context<Self>) {
        let index = at.line;
        let Some(control) = self.controls.get_mut(at.control) else {
            return;
        };
        if index >= control.lines.len() {
            return;
        }
        control.lines.remove(index);
        // The button that was pressed went with the line.
        let next = control
            .lines
            .get(index)
            .or_else(|| control.lines.last())
            .map(Line::first_box);
        match next {
            Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
            None => window.focus(&self.focus, cx),
        }
        self.mistake = None;
        cx.notify();
    }

    /// Moves the line at `at` one up, or one down when `down`.
    fn shift(&mut self, at: At, down: bool, cx: &mut Context<Self>) {
        let index = at.line;
        let Some(control) = self.controls.get_mut(at.control) else {
            return;
        };
        let other = if down {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        if let Some(other) = other
            && control.lines.get(other).is_some()
        {
            control.lines.swap(index, other);
            self.mistake = None;
            cx.notify();
        }
    }

    fn turn_align(&mut self, at: At, cx: &mut Context<Self>) {
        let column = self
            .controls
            .get_mut(at.control)
            .and_then(|control| control.lines.get_mut(at.line))
            .and_then(|line| match &mut line.boxes {
                Boxes::Column(column) => Some(column),
                Boxes::One(_) => None,
            });
        if let Some(column) = column {
            let now = Align::ALL.iter().position(|align| *align == column.align);
            let next = now.map_or(0, |now| (now + 1) % Align::ALL.len());
            column.align = Align::ALL.get(next).copied().unwrap_or_default();
            cx.notify();
        }
    }

    /// What is wrong in line `index` of the list of `field`, or in the field itself when `index`
    /// is `None`.
    fn mistake_at(&self, field: &Field, index: Option<usize>) -> Option<&Mistake> {
        self.mistake.as_ref().filter(|mistake| {
            mistake.at.key == Some(field.key) && mistake.at.entry.map(|(at, _)| at) == index
        })
    }

    /// A box called `name`, which says what is wrong in it.
    fn boxed(
        id: String,
        input: &Entity<InputState>,
        name: String,
        mistake: Option<&Mistake>,
    ) -> gpui_kit::Stateful<Div> {
        // A box has no description a screen reader would read, so its name carries the error.
        let name = match mistake {
            Some(mistake) => format!("{name}: {}", mistake.message),
            None => name,
        };
        div()
            .id(SharedString::from(id))
            .child(Input::new(input).small().aria_label(name))
    }

    /// The buttons that move and remove the line at `at`, called after `one`.
    fn line_buttons(
        at: At,
        serial: usize,
        count: usize,
        one: &str,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let number = at.line + 1;
        let lower = one.to_lowercase();
        let button = |what: &str, shown: &'static str, name: String| {
            Button::new(SharedString::from(format!("{what}-{serial}")))
                .label(shown)
                .accessibility_label(name)
                .small()
        };
        vec![
            button("up", "↑", format!("Move {lower} {number} up"))
                .disabled(at.line == 0)
                .on_click(cx.listener(move |form, _, _, cx| form.shift(at, false, cx))),
            button("down", "↓", format!("Move {lower} {number} down"))
                .disabled(number == count)
                .on_click(cx.listener(move |form, _, _, cx| form.shift(at, true, cx))),
            button("remove", "✕", format!("Remove {lower} {number}"))
                .on_click(cx.listener(move |form, _, window, cx| form.remove(at, window, cx))),
        ]
        .into_iter()
        .map(|button| control(button).into_any_element())
        .collect()
    }

    fn line_element(&self, at: At, shown: &Control, line: &Line, cx: &Context<Self>) -> AnyElement {
        let index = at.line;
        let field = shown.field;
        let list = shown.is_list();
        let mistake = self.mistake_at(field, list.then_some(index));
        let serial = line.serial;
        let number = index + 1;
        let row = div().flex().items_center().gap(tokens::SPACE_2);
        let (row, one) = match (&line.boxes, &field.kind) {
            (Boxes::One(input), Kind::Keys { one }) => (
                row.child(
                    Self::boxed(
                        format!("box-{serial}"),
                        input,
                        format!("{one} {number}"),
                        mistake,
                    )
                    .flex_1(),
                ),
                *one,
            ),
            (Boxes::One(input), _) => (
                row.child(
                    Self::boxed(
                        format!("box-{serial}"),
                        input,
                        field.name.to_owned(),
                        mistake,
                    )
                    .flex_1(),
                ),
                field.name,
            ),
            (Boxes::Column(column), kind) => {
                // Only the box that is wrong says so.
                let wrong = mistake.and_then(|mistake| mistake.at.entry.and_then(|(_, key)| key));
                let of = |key: &str| mistake.filter(|_| wrong.unwrap_or("title") == key);
                let named = |what: &str| format!("{what} of column {number}");
                let boxed = |key: &str, input, what: &str| {
                    Self::boxed(format!("{key}-{serial}"), input, named(what), of(key))
                };
                let align = Button::new(SharedString::from(format!("align-{serial}")))
                    .label(column.align.name())
                    .accessibility_label(format!("{}: {}", named("Alignment"), column.align.name()))
                    .small()
                    .w(ALIGN_WIDTH)
                    .on_click(cx.listener(move |form, _, _, cx| form.turn_align(at, cx)));
                let row = row
                    .child(boxed("title", &column.title, "Title").w(TITLE_WIDTH))
                    .child(boxed("format", &column.format, "Format").flex_1())
                    .child(boxed("width", &column.width, "Width").w(NUMBER_WIDTH))
                    .child(control(align));
                let sorts = matches!(kind, Kind::Columns { sorts: true, .. });
                let row = if sorts {
                    row.child(boxed("sort", &column.sort, "Sort").w(SORT_WIDTH))
                } else {
                    row
                };
                (row, "Column")
            }
        };
        let row = if list {
            row.children(Self::line_buttons(at, serial, shown.lines.len(), one, cx))
        } else {
            row
        };
        div()
            .id(SharedString::from(format!("line-{serial}")))
            .track_focus(&line.focus)
            .flex()
            .flex_col()
            .child(row)
            .children(mistake.map(|mistake| said(&mistake.message, cx)))
            .into_any_element()
    }

    /// The parts of the form from top to bottom, each with what holds the focus inside it.
    fn parts(&self, cx: &Context<Self>) -> Vec<(Option<FocusHandle>, AnyElement)> {
        let mut parts = Vec::new();
        for (at, shown) in self.controls.iter().enumerate() {
            let field = shown.field;
            parts.push((
                None,
                div()
                    .child(
                        Label::new(field.name)
                            .id(SharedString::from(format!("name-{}", field.key))),
                    )
                    .into_any_element(),
            ));
            if let Kind::Columns { sorts, .. } = field.kind {
                parts.push((None, column_names(sorts, cx)));
            }
            for (index, line) in shown.lines.iter().enumerate() {
                let place = At {
                    control: at,
                    line: index,
                };
                let element = self.line_element(place, shown, line, cx);
                parts.push((Some(line.focus.clone()), element));
            }
            if shown.is_list() {
                let one = match field.kind {
                    Kind::Keys { one } => one,
                    _ => "Column",
                };
                let add = Button::new(SharedString::from(format!("add-{}", field.key)))
                    .label(format!("Add {}", one.to_lowercase()))
                    .small()
                    .on_click(cx.listener(move |form, _, window, cx| form.add(at, window, cx)));
                parts.push((
                    Some(shown.adding.clone()),
                    div()
                        .id(SharedString::from(format!("adding-{}", field.key)))
                        .track_focus(&shown.adding)
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(control(add))
                        // What is wrong with the list and not with one line of it.
                        .children(
                            self.mistake_at(field, None)
                                .map(|mistake| said(&mistake.message, cx)),
                        )
                        .into_any_element(),
                ));
            }
        }
        // What no box is to blame for.
        if let Some(mistake) = self
            .mistake
            .as_ref()
            .filter(|mistake| mistake.at.key.is_none())
        {
            parts.push((None, said(&mistake.message, cx)));
        }
        parts
    }
}

/// A mistake, as it is drawn under what it is about.
fn said(message: &str, cx: &App) -> AnyElement {
    let message = SharedString::from(message.to_owned());
    div()
        .id("mistake")
        .role(Role::Alert)
        .aria_label(message.clone())
        .text_color(cx.theme().danger)
        .text_size(tokens::TEXT_SMALL)
        .child(message)
        .test_support()
        .into_any_element()
}

/// What is over each box of the columns.
fn column_names(sorts: bool, cx: &App) -> AnyElement {
    let name = |name: &'static str| {
        div()
            .text_color(cx.theme().muted_foreground)
            .text_size(tokens::TEXT_SMALL)
            .child(Label::new(name).id(name))
    };
    let row = div()
        .flex()
        .gap(tokens::SPACE_2)
        .child(name("Title").w(TITLE_WIDTH))
        .child(name("Format").flex_1())
        .child(name("Width").w(NUMBER_WIDTH))
        .child(name("Align").w(ALIGN_WIDTH));
    let row = if sorts {
        row.child(name("Sort by").w(SORT_WIDTH))
    } else {
        row
    };
    // Room for the three buttons of each line.
    row.child(div().w(px(96.0))).into_any_element()
}

impl Render for SettingsForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parts = self.parts(cx);
        let focused = parts.iter().position(|(focus, _)| {
            focus
                .as_ref()
                .is_some_and(|focus| focus.contains_focused(window, cx))
        });
        // Only on a move, so that the wheel can scroll away from where the focus is.
        if focused != self.followed
            && let Some(focused) = focused
        {
            self.scroll.scroll_to_item(focused);
        }
        self.followed = focused;
        let height = form_height(window.viewport_size().height);
        div()
            .id("settings-form")
            .track_focus(&self.focus)
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .max_h(height)
            .flex()
            .flex_col()
            .gap(tokens::SPACE_2)
            .children(parts.into_iter().map(|(_, element)| element))
    }
}
