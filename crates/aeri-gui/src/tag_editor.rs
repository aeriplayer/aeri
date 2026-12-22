//! The tag editor: a dialog over the chosen tracks, which shows each field's values.

use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::FieldName;
use aeri_player::{FieldState, Snapshot, TagSelection};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Div, ElementId, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, Stateful, Styled as _, Window,
    div, px,
};

use crate::commands::LastError;
use crate::tokens;

const WIDTH: Pixels = px(640.0);
const NAME_WIDTH: Pixels = px(160.0);

/// Opens the editor on the files at `paths`, or says in `error` why it cannot.
pub(crate) fn open(
    paths: Vec<PathBuf>,
    library: &Entity<Arc<Snapshot>>,
    error: &Entity<LastError>,
    window: &mut Window,
    cx: &mut App,
) {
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
    let editor = cx.new(|_| TagEditor { selection });
    window.open_dialog(cx, move |dialog, _, cx| {
        dialog
            .w(WIDTH)
            .title(Label::new(title(editor.read(cx).selection.len())))
            .child(editor.clone())
            .footer(
                DialogFooter::new().child(
                    Button::new("close-tag-editor")
                        .label("Close")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
            .overlay_closable(false)
            .on_ok(|_, _, _| false)
    });
}

struct TagEditor {
    selection: TagSelection,
}

impl Render for TagEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        div().flex().flex_col().gap(tokens::SPACE_2).children(
            self.selection
                .fields()
                .iter()
                .enumerate()
                .map(|(index, (name, state))| row(index, name, state, muted)),
        )
    }
}

fn title(count: usize) -> String {
    match count {
        1 => "Edit tags of 1 track".to_owned(),
        count => format!("Edit tags of {count} tracks"),
    }
}

/// One field: its name, then its values one to a line.
fn row(index: usize, name: &FieldName, state: &FieldState, muted: Hsla) -> Stateful<Div> {
    let values = div().id("values").flex_1().min_w_0().flex().flex_col();
    let values = match state {
        FieldState::Mixed => values.child(line("mixed", "mixed").text_color(muted)),
        FieldState::Same(same) => values.children(
            same.iter()
                .enumerate()
                .map(|(at, value)| line(("value", at), one_line(value))),
        ),
    };
    div()
        .id(("field", index))
        .flex()
        .gap(tokens::SPACE_2)
        .child(
            div()
                .w(NAME_WIDTH)
                .flex_none()
                .child(line("name", one_line(name.as_str()))),
        )
        .child(values)
}

fn line(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Label {
    Label::new(text)
        .id(id)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// `text` with each control character, and each line or paragraph separator, written as an escape.
fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') {
            line.extend(character.escape_debug());
        } else {
            line.push(character);
        }
    }
    line
}

#[cfg(test)]
mod tests;
