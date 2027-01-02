//! The layouts by name: what the menu lists of them, and the dialogs that save the one in use
//! under a new name and put a built-in one back.

use aeri_layout::LayoutName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::{App, AppContext as _, Context, ParentElement as _, SharedString, Window};

use super::Shell;
use super::change::Step;
use crate::menu;

/// The layouts there are, as the menu lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layouts {
    /// Each one, in the menu's order.
    pub(crate) names: Vec<LayoutName>,
    /// The one in use.
    pub(crate) current: LayoutName,
    /// Whether the one in use is a built-in one that has been changed.
    pub(crate) resettable: bool,
}

impl Layouts {
    /// `typed` as the name of a new layout, or why it cannot be one.
    pub(super) fn new_name(&self, typed: &str) -> Result<LayoutName, String> {
        let name = LayoutName::new(typed).map_err(|error| error.to_string())?;
        self.names
            .iter()
            .find(|taken| taken.matches(typed))
            .map_or(Ok(name), |taken| {
                Err(format!("there is already a layout named {taken}"))
            })
    }
}

impl Shell {
    /// Takes what the layouts are now, and has the menus list them.
    pub(super) fn list(&mut self, layouts: Layouts, cx: &mut Context<Self>) {
        if self.layouts.as_ref() == Some(&layouts) {
            return;
        }
        menu::set(Some(&layouts), cx);
        if let Some(row) = &self.menu_row {
            row.update(cx, AppMenuBar::reload);
        }
        self.layouts = Some(layouts);
    }

    /// Asks what the layout in use is to be saved as.
    pub(super) fn save_layout_as(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layouts) = self.layouts.clone() else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let problem = cx.new(|_| None::<SharedString>);
        let shell = cx.weak_entity();
        let (typed, said) = (input.clone(), problem.clone());
        let save = move |window: &mut Window, cx: &mut App| {
            let name = match layouts.new_name(typed.read(cx).value().trim()) {
                Ok(name) => name,
                Err(why) => {
                    said.update(cx, |said, _| *said = Some(why.into()));
                    window.refresh();
                    return;
                }
            };
            // Nothing is left to save once the window is gone.
            let _ = shell.update(cx, |shell, _| shell.ask(Step::SaveAs(name)));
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
            let (shown, save, problem) = (shown.clone(), save.clone(), problem.clone());
            dialog
                .title("Save layout as new")
                .content(move |content, _, cx| {
                    let content =
                        content.child(Input::new(&shown).aria_label("Name of the layout"));
                    match problem.read(cx).clone() {
                        Some(why) => content.child(Label::new(why).id("layout-name-problem")),
                        None => content,
                    }
                })
                // Enter in the box is what saves, and the dialog stays while the name is refused.
                .on_ok(|_, _, _| false)
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cancel-save-layout")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("save-layout")
                                .label("Save")
                                .primary()
                                .on_click(move |_, window, cx| save(window, cx)),
                        ),
                )
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Asks whether the built-in layout of the name in use is to be put back.
    pub(super) fn reset_layout(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layouts) = self.layouts.as_ref().filter(|layouts| layouts.resettable) else {
            return;
        };
        let name = layouts.current.clone();
        let title = SharedString::from(format!("Reset {name} to built-in?"));
        let shell = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (shell, name) = (shell.clone(), name.clone());
            dialog
                .title(title.clone())
                .content(|content, _, _| {
                    content.child(
                        Label::new("Your changes to this layout are discarded.")
                            .id("reset-warning"),
                    )
                })
                // No key discards them but on the button that says so.
                .on_ok(|_, _, _| false)
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cancel-reset")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("reset-layout")
                                .label("Reset")
                                .primary()
                                .on_click(move |_, window, cx| {
                                    // Nothing is left to reset once the window is gone.
                                    let _ = shell.update(cx, |shell, _| {
                                        shell.ask(Step::Reset(name.clone()));
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }
}

#[cfg(test)]
mod tests;
