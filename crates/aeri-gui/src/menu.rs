//! The menu bar: the system's on macOS, and elsewhere a row above the layout.

use gpui_kit::component::GlobalState;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::{App, Entity, Menu, MenuItem};

use crate::actions::{AddFolder, EditLayout, OpenSettings, Quit};
use crate::preview;

/// Every menu, in the order they stand.
fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "aeri".into(),
            items: vec![
                MenuItem::action("Add folder…", AddFolder),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit aeri", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "Layout".into(),
            items: vec![MenuItem::action("Edit layout", EditLayout)],
            disabled: false,
        },
    ]
}

/// Sets the menus and makes `quit` what Quit does, once nothing would be lost by it. Call after
/// the keys are bound, so that the system's menu shows them.
pub(crate) fn install(quit: impl Fn(&App) + 'static, cx: &mut App) {
    // A write's report would be lost: as closing the window, quitting waits for it.
    cx.on_action(move |_: &Quit, cx| {
        if !preview::writing(cx) {
            quit(cx);
        }
    });
    cx.set_menus(menus());
    // The row drawn by the component library reads its own copy.
    let owned = menus().into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
}

/// The row of menus for a window, where the system draws none.
pub(crate) fn row(cx: &mut App) -> Option<Entity<AppMenuBar>> {
    (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx))
}
