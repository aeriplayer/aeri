//! The tag editor: a dialog over the chosen tracks, which edits each field's values.
//!
//! Save hands the edits to the [`preview`], which is what writes them.

mod text;

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::FieldName;
use aeri_player::{FieldState, Job, Snapshot, TagEdits, TagSelection};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{
    IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::{
    Action as _, App, AppContext as _, Context, Div, ElementId, Entity, FocusHandle,
    Focusable as _, Hsla, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _,
    Pixels, Render, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Subscription, Unbind, Window, div, px,
};

use crate::commands::{Commands, LastError};
use crate::preview::{self, one_line};
use crate::tokens;
use text::{text_of, values_of};

const WIDTH: Pixels = px(640.0);
const NAME_WIDTH: Pixels = px(160.0);
const BUTTON_WIDTH: Pixels = px(80.0);

/// The keymap context of the editor.
const CONTEXT: &str = "TagEditor";

/// Has Tab and Shift-Tab leave a text area, which would indent and outdent with them, so that
/// they go on to the dialog's next stop.
pub(crate) fn bindings() -> [KeyBinding; 2] {
    let context = format!("{CONTEXT} > Input");
    let context = Some(context.as_str());
    [
        KeyBinding::new("tab", Unbind(IndentInline.name().into()), context),
        KeyBinding::new("shift-tab", Unbind(OutdentInline.name().into()), context),
    ]
}

/// What the editor takes from the widget that opens it.
pub(crate) struct Host<'a> {
    pub(crate) library: &'a Entity<Arc<Snapshot>>,
    pub(crate) error: &'a Entity<LastError>,
    pub(crate) commands: &'a Commands,
    pub(crate) jobs: &'a Entity<Arc<[Job]>>,
}

/// Opens the editor on the files at `paths`, or says in the host's error why it cannot.
pub(crate) fn open(paths: Vec<PathBuf>, host: &Host<'_>, window: &mut Window, cx: &mut App) {
    let Host {
        library,
        error,
        commands,
        jobs,
    } = *host;
    let selection = TagSelection::new(library.read(cx), paths);
    error.update(cx, |error, cx| {
        *error = selection
            .as_ref()
            .err()
            .map(|unplannable| unplannable.to_string().into());
        cx.notify();
    });
    let Ok(selection) = selection else {
        return;
    };
    let editor = cx.new(|cx| TagEditor::new(selection, window, cx));
    let (commands, jobs) = (commands.clone(), jobs.clone());
    // The builder runs again on every rebuild, and would take the focus back each time.
    let focused = Cell::new(false);
    window.open_dialog(cx, move |dialog, window, cx| {
        if !focused.replace(true) {
            editor.update(cx, |editor, cx| editor.focus_first(window, cx));
        }
        let edited = editor.read(cx).edited().map(|edited| {
            Label::new(edited)
                .flex_1()
                .min_w_0()
                .text_color(cx.theme().muted_foreground)
        });
        dialog
            .w(WIDTH)
            // Plain text, which is what names the dialog to a screen reader.
            .title(title(editor.read(cx).selection.len()))
            .child(editor.clone())
            .footer(
                DialogFooter::new()
                    .children(edited)
                    .child(
                        Button::new("close-tag-editor")
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(save_button(&editor, &commands, &jobs)),
            )
            .overlay_closable(false)
            .on_ok(|_, _, _| false)
    });
}

/// Opens the preview of the edits, or closes the editor when they change no file.
fn save_button(
    editor: &Entity<TagEditor>,
    commands: &Commands,
    jobs: &Entity<Arc<[Job]>>,
) -> Button {
    let (editor, commands, jobs) = (editor.clone(), commands.clone(), jobs.clone());
    Button::new("save-tags")
        .label("Save")
        .on_click(move |_, window, cx| {
            let editor = editor.read(cx);
            let changes = editor.selection.plan(&editor.edits);
            if changes.is_empty() {
                window.close_dialog(cx);
            } else {
                preview::open(changes, &commands, &jobs, window, cx);
            }
        })
}

/// The fields of a selection, and what the user has done to them.
struct TagEditor {
    selection: TagSelection,
    edits: TagEdits,
    /// Rows are only ever added at the end, so a row's index stays its own.
    rows: Vec<Row>,
    /// Holds the focus when the focused text area goes away, so the dialog's keys still work.
    focus: FocusHandle,
    new_field: Entity<InputState>,
    _new_field_events: Subscription,
}

/// One field of the dialog.
struct Row {
    name: FieldName,
    state: FieldState,
    /// `None` when a value holds a line break.
    area: Option<Area>,
    /// The field was removed with its button, not merely emptied.
    removed: bool,
}

struct Area {
    state: Entity<TextareaState>,
    _events: Subscription,
}

impl Row {
    fn new(
        index: usize,
        name: FieldName,
        state: FieldState,
        window: &mut Window,
        cx: &mut Context<TagEditor>,
    ) -> Self {
        let area = first_text(&state).map(|text| {
            let placeholder = match state {
                FieldState::Mixed => "mixed",
                FieldState::Same(_) => "",
            };
            let area = cx.new(|cx| {
                let mut area = TextareaState::new(window, cx)
                    .auto_grow(1, 6)
                    .placeholder(placeholder)
                    .default_value(text);
                // A wrapped value would look like two.
                area.set_soft_wrap(false, window, cx);
                area
            });
            let events = cx.subscribe_in(
                &area,
                window,
                move |editor: &mut TagEditor, area, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = area.read(cx).value();
                        editor.typed(index, &text, cx);
                    }
                },
            );
            Area {
                state: area,
                _events: events,
            }
        });
        Self {
            name,
            state,
            area,
            removed: false,
        }
    }

    /// Whether any file has the field.
    fn is_present(&self) -> bool {
        match &self.state {
            FieldState::Mixed => true,
            FieldState::Same(values) => !values.is_empty(),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(area) = &self.area {
            area.state.update(cx, |area, cx| area.focus(window, cx));
        }
    }
}

/// What a field's text area starts with, if it can have one.
fn first_text(state: &FieldState) -> Option<String> {
    match state {
        FieldState::Mixed => Some(String::new()),
        FieldState::Same(values) => text_of(values),
    }
}

impl TagEditor {
    fn new(selection: TagSelection, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = selection
            .fields()
            .iter()
            .enumerate()
            .map(|(index, (name, state))| Row::new(index, name.clone(), state.clone(), window, cx))
            .collect();
        let new_field = cx.new(|cx| InputState::new(window, cx));
        let events = cx.subscribe_in(
            &new_field,
            window,
            |editor, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    editor.add_field(window, cx);
                }
            },
        );
        Self {
            selection,
            edits: TagEdits::default(),
            rows,
            focus: cx.focus_handle(),
            new_field,
            _new_field_events: events,
        }
    }

    fn focus_first(&self, window: &mut Window, cx: &mut App) {
        if let Some(row) = self.rows.iter().find(|row| row.area.is_some()) {
            row.focus(window, cx);
        }
    }

    fn has_edit(&self, field: &FieldName) -> bool {
        self.edits.fields().any(|edited| edited == field)
    }

    /// Which fields have an edit, if any has.
    fn edited(&self) -> Option<String> {
        let names: Vec<String> = self
            .edits
            .fields()
            .map(|name| one_line(name.as_str()))
            .collect();
        (!names.is_empty()).then(|| format!("Edited: {}", names.join(", ")))
    }

    /// Takes the text of the row at `index` as the field's values. Its first values again, which
    /// for a mixed field are none, are no edit.
    fn typed(&mut self, index: usize, text: &str, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let values = values_of(text);
        if first_text(&row.state).is_some_and(|first| values_of(&first) == values) {
            self.edits.keep(&row.name);
        } else {
            self.edits.set(row.name.clone(), values);
        }
        cx.notify();
    }

    fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };
        if row
            .area
            .as_ref()
            .is_some_and(|area| area.state.focus_handle(cx).is_focused(window))
        {
            self.focus.focus(window, cx);
        }
        row.removed = true;
        self.edits.remove(row.name.clone());
        cx.notify();
    }

    fn undo(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };
        row.removed = false;
        self.edits.keep(&row.name);
        // The button may not be drawn again, so it must not keep the focus.
        if let (Some(area), Some(text)) = (&row.area, first_text(&row.state)) {
            area.state.update(cx, |area, cx| {
                area.set_value(text, window, cx);
                area.focus(window, cx);
            });
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Focuses the row of the field named in the box, adding one first if there is none.
    fn add_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.new_field.read(cx).value();
        let name = typed.trim();
        if name.is_empty() {
            return;
        }
        let name = FieldName::from(name);
        if let Some(row) = self.rows.iter().find(|row| row.name == name) {
            row.focus(window, cx);
            return;
        }
        let none = FieldState::Same(Box::default());
        let row = Row::new(self.rows.len(), name, none, window, cx);
        row.focus(window, cx);
        self.rows.push(row);
        self.new_field
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// One field: its name, its values, and the button that removes it or undoes its edit.
    fn row(&self, index: usize, row: &Row, cx: &Context<Self>) -> Stateful<Div> {
        let muted = cx.theme().muted_foreground;
        let name = one_line(row.name.as_str());
        let button = Button::new(("field-action", index));
        let button = if self.has_edit(&row.name) {
            Some(
                button
                    .label("Undo")
                    .accessibility_label(format!("Undo {name}"))
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        editor.undo(index, window, cx);
                    })),
            )
        } else {
            row.is_present().then(|| {
                button
                    .label("Remove")
                    .accessibility_label(format!("Remove {name}"))
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        editor.remove(index, window, cx);
                    }))
            })
        };
        div()
            .id(("field", index))
            .role(Role::Group)
            .aria_label(name.clone())
            .flex()
            .items_start()
            .gap(tokens::SPACE_2)
            .child(
                div()
                    .w(NAME_WIDTH)
                    .flex_none()
                    .child(line("name", name.clone())),
            )
            .child(values(row, name, muted))
            .child(div().w(BUTTON_WIDTH).flex_none().children(button))
    }
}

/// What stands between a row's name and its button.
fn values(row: &Row, name: String, muted: Hsla) -> Stateful<Div> {
    let column = div().id("values").flex_1().min_w_0().flex().flex_col();
    if row.removed {
        return column.child(line("removed", "removed").text_color(muted));
    }
    if let Some(area) = &row.area {
        return column.child(Textarea::new(&area.state).aria_label(name));
    }
    let FieldState::Same(same) = &row.state else {
        return column;
    };
    column
        .children(
            same.iter()
                .enumerate()
                .map(|(at, value)| line(("value", at), one_line(value))),
        )
        .child(
            Label::new("has line breaks: change it with aeri tag")
                .id("note")
                .text_color(muted),
        )
}

impl Render for TagEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(tokens::SPACE_2)
            .children(
                self.rows
                    .iter()
                    .enumerate()
                    .map(|(index, row)| self.row(index, row, cx)),
            )
            .child(
                div()
                    .flex()
                    .gap(tokens::SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.new_field).aria_label("New field name")),
                    )
                    .child(
                        Button::new("add-field")
                            .label("Add field")
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.add_field(window, cx);
                            })),
                    ),
            )
    }
}

fn title(count: usize) -> String {
    match count {
        1 => "Edit tags of 1 track".to_owned(),
        count => format!("Edit tags of {count} tracks"),
    }
}

fn line(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Label {
    Label::new(text)
        .id(id)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

#[cfg(test)]
mod tests;
