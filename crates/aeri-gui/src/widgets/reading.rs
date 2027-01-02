//! Text longer than its place, read by key: it takes the focus, and the arrows, Page Up, Page
//! Down, Home and End scroll it.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::label::Label;
use gpui_kit::{
    Action, App, Div, FocusHandle, InteractiveElement as _, KeyBinding, ParentElement as _, Pixels,
    Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};

const CONTEXT: &str = "Reading";

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_reading, no_json)]
struct LineUp;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_reading, no_json)]
struct LineDown;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_reading, no_json)]
struct PageUp;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_reading, no_json)]
struct PageDown;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_reading, no_json)]
struct Top;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_reading, no_json)]
struct Bottom;

pub(crate) fn bindings() -> [KeyBinding; 6] {
    [
        KeyBinding::new("up", LineUp, Some(CONTEXT)),
        KeyBinding::new("down", LineDown, Some(CONTEXT)),
        KeyBinding::new("pageup", PageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", PageDown, Some(CONTEXT)),
        KeyBinding::new("home", Top, Some(CONTEXT)),
        KeyBinding::new("end", Bottom, Some(CONTEXT)),
    ]
}

/// The focus and the scroll of one such text. A clone is of the same one.
#[derive(Clone)]
pub(crate) struct Reading {
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl Reading {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    /// `element` scrolling what it holds, under the wheel and under the keys while it has the
    /// focus.
    pub(crate) fn keyed(&self, element: Stateful<Div>) -> Stateful<Div> {
        let on = |scrolled: fn(&ScrollHandle, &Window) -> Pixels| {
            let scroll = self.scroll.clone();
            move |window: &mut Window| {
                scroll_to(&scroll, scrolled(&scroll, window));
                window.refresh();
            }
        };
        let line_up = on(|scroll, window| scroll.offset().y + window.line_height());
        let line_down = on(|scroll, window| scroll.offset().y - window.line_height());
        let page_up = on(|scroll, window| scroll.offset().y + page_of(scroll, window));
        let page_down = on(|scroll, window| scroll.offset().y - page_of(scroll, window));
        let top = on(|_, _| px(0.0));
        let bottom = on(|scroll, _| -scroll.max_offset().y);
        element
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_action(move |_: &LineUp, window, _| line_up(window))
            .on_action(move |_: &LineDown, window, _| line_down(window))
            .on_action(move |_: &PageUp, window, _| page_up(window))
            .on_action(move |_: &PageDown, window, _| page_down(window))
            .on_action(move |_: &Top, window, _| top(window))
            .on_action(move |_: &Bottom, window, _| bottom(window))
    }
}

/// A page of what `scroll` scrolls: what is in view, less a line that stays to read on from.
pub(crate) fn page_of(scroll: &ScrollHandle, window: &Window) -> Pixels {
    let line = window.line_height();
    (scroll.bounds().size.height - line).max(line)
}

/// Scrolls `scroll` to the offset `y`, or as near to it as the text goes.
pub(crate) fn scroll_to(scroll: &ScrollHandle, y: Pixels) {
    let mut offset = scroll.offset();
    offset.y = y.clamp(-scroll.max_offset().y, px(0.0));
    scroll.set_offset(offset);
}

/// Opens a dialog called `title` over the whole of `text`, which has the focus.
pub(crate) fn open(title: &'static str, text: SharedString, window: &mut Window, cx: &mut App) {
    let reading = Reading::new(cx);
    let shown = reading.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let (shown, text) = (shown.clone(), text.clone());
        dialog
            // A plain string: the dialog takes its accessible name from one, not from a label.
            .title(title)
            // The button in the corner is called Close too, and two alike cannot be told apart.
            .close_button(false)
            // Not a child: those go in the dialog's own scroll, which no key reaches. This
            // shrinks to what the dialog has room for, and so does the area in it.
            .content(move |content, _, _| {
                let area = div()
                    .id("reading")
                    .role(Role::Document)
                    .aria_label(title)
                    .min_h_0()
                    .child(Label::new(text.clone()).id("reading-text"));
                content.min_h_0().child(shown.keyed(area).test_support())
            })
            .footer(
                DialogFooter::new().child(
                    Button::new("close-reading")
                        .label("Close")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
    // After the dialog has taken the focus for itself.
    reading.focus(window, cx);
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use crate::testing::{settle, walk, window_showing_nothing};

    #[gpui_kit::test]
    fn the_dialog_over_a_whole_text_is_walked_by_tab(app: &TestAppContext) {
        app.update(|cx| {
            gpui_kit::init(cx);
            crate::tokens::install(cx);
        });
        let cx = window_showing_nothing(app);
        cx.update(|window, cx| super::open("Error", "no such file".into(), window, cx));
        settle(cx);

        let stops = walk(cx);

        let names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["Close", "Error"]);
    }
}
