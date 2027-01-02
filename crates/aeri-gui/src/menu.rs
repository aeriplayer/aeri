//! The menu bar: the system's on macOS, and elsewhere a row above the layout.

use gpui_kit::component::GlobalState;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::{App, Entity, Menu, MenuItem};

use crate::actions::{
    AddFolder, EditLayout, OpenSettings, Quit, ResetLayout, SaveLayoutAs, SwitchLayout,
};
use crate::preview;
use crate::shell::Layouts;

/// The Layout menu: each layout there is, the one in use checked, and what can be done with them.
fn layout_items(layouts: Option<&Layouts>) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if let Some(layouts) = layouts {
        items.extend(layouts.names.iter().map(|name| {
            MenuItem::action(name.as_str().to_owned(), SwitchLayout(name.clone()))
                .checked(name.matches(layouts.current.as_str()))
        }));
        items.extend([
            MenuItem::separator(),
            MenuItem::action("Save as new…", SaveLayoutAs),
            MenuItem::action("Reset to built-in", ResetLayout).disabled(!layouts.resettable),
            MenuItem::separator(),
        ]);
    }
    items.push(MenuItem::action("Edit layout", EditLayout));
    items
}

/// Every menu, in the order they stand.
fn menus(layouts: Option<&Layouts>) -> Vec<Menu> {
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
            items: layout_items(layouts),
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
    set(None, cx);
}

/// Sets the menus, which list `layouts`. A row of menus that is there has to be reloaded.
pub(crate) fn set(layouts: Option<&Layouts>, cx: &mut App) {
    cx.set_menus(menus(layouts));
    // The row drawn by the component library reads its own copy.
    let owned = menus(layouts).into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
}

/// The row of menus for a window, where the system draws none.
pub(crate) fn row(cx: &mut App) -> Option<Entity<AppMenuBar>> {
    (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx))
}
