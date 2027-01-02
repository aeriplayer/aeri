//! What a view says while there is no library folder, with the button that adds one.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::{App, Div, Entity, ParentElement as _, Styled as _, div};

use crate::folders::{self, Folders};
use crate::tokens;
use crate::widgets::control;

/// The offer, whose button is `id`; nothing once the library has a folder. A view that shows it
/// observes `folders`.
pub(super) fn offer(id: &'static str, folders: &Entity<Folders>, cx: &App) -> Option<Div> {
    if !folders.read(cx).rows().is_empty() {
        return None;
    }
    let folders = folders.clone();
    let button = Button::new(id)
        .label("Add folder…")
        .small()
        .on_click(move |_, _, cx| folders::add(&folders, cx));
    let offer = div()
        .flex()
        .flex_col()
        .items_start()
        .gap_2()
        .p(tokens::SPACE_2)
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(Label::new("No library folder yet.")),
        )
        .child(control(button));
    Some(offer)
}
