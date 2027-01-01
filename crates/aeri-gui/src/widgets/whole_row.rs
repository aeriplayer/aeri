//! The whole text of a list's current row, shown below the rows: what a tooltip shows the
//! pointer, for the keyboard. Text too long for its place scrolls, under the wheel and under
//! keys that leave the focus on the rows.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::label::Label;
use gpui_kit::{
    Action, App, Context, Div, InteractiveElement as _, KeyBinding, ParentElement as _, Pixels,
    Point, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use crate::keys::MENU_CONTEXT;
use crate::tokens;

/// The width the text wraps at.
pub(crate) const WIDTH: Pixels = px(680.0);

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_whole_row, no_json)]
struct ScrollUp;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_whole_row, no_json)]
struct ScrollDown;

/// The keys of the lists that show a [`WholeRow`], named by their keymap contexts.
pub(crate) fn bindings() -> [KeyBinding; 2] {
    let context = format!("(Preview || Health) && !{MENU_CONTEXT}");
    [
        KeyBinding::new("shift-pageup", ScrollUp, Some(&context)),
        KeyBinding::new("shift-pagedown", ScrollDown, Some(&context)),
    ]
}

/// Where the text of the current row has been scrolled to.
#[derive(Default)]
pub(crate) struct WholeRow {
    scroll: ScrollHandle,
    /// The row last shown, by its place, and its text.
    shown: Option<(usize, SharedString)>,
}

impl WholeRow {
    /// The text `whole` of the row at `position`, from its start unless it was already shown.
    /// It takes no more room than its parent leaves it.
    pub(crate) fn show(&mut self, position: usize, whole: SharedString, cx: &App) -> Div {
        let shown = Some((position, whole.clone()));
        if self.shown != shown {
            self.scroll.set_offset(Point::default());
            self.shown = shown;
        }
        // The rule above stays out of what scrolls: GPUI does not count a scrolling element's
        // own border, and would stop that much short of the end.
        let text = div()
            .id("whole-row-view")
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .max_w(WIDTH)
                    .min_w_0()
                    .child(Label::new(whole).id("whole-row")),
            );
        div()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(cx.theme().border)
            .pt(tokens::SPACE_2)
            .child(text)
    }

    /// Scrolls by what is in view, less a line that stays to read on from.
    fn page(&self, down: bool, window: &Window) {
        let line = window.line_height();
        let page = (self.scroll.bounds().size.height - line).max(line);
        let mut offset = self.scroll.offset();
        let y = if down {
            offset.y - page
        } else {
            offset.y + page
        };
        offset.y = y.clamp(-self.scroll.max_offset().y, px(0.0));
        self.scroll.set_offset(offset);
    }
}

/// `element`, which is or holds a list, with the keys that scroll the text `whole` finds.
pub(crate) fn keyed<V: 'static>(
    element: Stateful<Div>,
    whole: fn(&V) -> &WholeRow,
    cx: &Context<V>,
) -> Stateful<Div> {
    element
        .on_action(cx.listener(move |view, _: &ScrollUp, window, cx| {
            whole(view).page(false, window);
            cx.notify();
        }))
        .on_action(cx.listener(move |view, _: &ScrollDown, window, cx| {
            whole(view).page(true, window);
            cx.notify();
        }))
}
