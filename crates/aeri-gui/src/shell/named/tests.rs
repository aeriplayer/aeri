use std::os::unix::fs::PermissionsExt as _;

use std::cell::RefCell;
use std::rc::Rc;

use aeri_layout::{BUILT_IN, LayoutName};
use aeri_script::Fallbacks;
use gpui_kit::component::GlobalState;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{OwnedMenuItem, TestAppContext, px};

use super::Layouts;
use crate::actions::{
    AddFolder, EditLayout, OpenSettings, ResetLayout, SaveLayoutAs, SwitchLayout,
};
use crate::load::load;
use crate::shell::tests::{Open, ROW, open};
use crate::testing::{click, names, redraw, reported_focus, settle, tab_to, tap, tree, walk};
use crate::widgets::REGISTRY;

const DEFAULT: &str = BUILT_IN[0].text;
const COLUMNS: &str = BUILT_IN[1].text;
const COMPACT: &str = BUILT_IN[2].text;

fn named(name: &str) -> LayoutName {
    LayoutName::new(name).expect("a name")
}

fn settled(open: &mut Open) {
    redraw(open.cx);
    redraw(open.cx);
}

fn switch(open: &mut Open, name: &str) {
    open.cx.dispatch_action(SwitchLayout(named(name)));
    settled(open);
}

/// What the shelf holds for `name`.
fn stored(open: &Open, name: &str) -> Option<String> {
    let path = open.path.with_file_name("layouts");
    fs_err::read_to_string(path.join(format!("{name}.toml"))).ok()
}

/// Puts `text` on the shelf as `name`.
fn put(open: &Open, name: &str, text: &str) {
    let path = open.path.with_file_name("layouts");
    fs_err::create_dir_all(&path).expect("the shelf");
    fs_err::write(path.join(format!("{name}.toml")), text).expect("it is written");
}

/// The name in the layout file.
fn current(open: &Open) -> String {
    load(&open.text(), REGISTRY, &Fallbacks::default())
        .expect("the layout loads")
        .name
        .to_string()
}

/// The items of the Layout menu: what each says, and whether it is checked and disabled.
fn menu(open: &mut Open) -> Vec<(String, bool, bool)> {
    open.cx.update(|_, cx| {
        let menus = GlobalState::global(cx).app_menus();
        let layout = menus
            .iter()
            .find(|menu| menu.name == "Layout")
            .expect("the menu");
        layout
            .items
            .iter()
            .filter_map(|item| match item {
                OwnedMenuItem::Action {
                    name,
                    checked,
                    disabled,
                    ..
                } => Some((name.clone(), *checked, *disabled)),
                _ => None,
            })
            .collect()
    })
}

fn checked(open: &mut Open) -> Vec<String> {
    menu(open)
        .into_iter()
        .filter_map(|(name, checked, _)| checked.then_some(name))
        .collect()
}

fn is_drawn(open: &mut Open, id: &'static str) -> bool {
    // A dialog that is closing is drawn until it has slid away.
    settle(open.cx);
    open.cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

fn press_button(open: &mut Open, id: &'static str) {
    settle(open.cx);
    let at = open.cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    });
    click(open.cx, at);
    settled(open);
}

/// Saves the layout in use as `name`, through the dialog.
fn save_as(open: &mut Open, name: &str) {
    open.cx.dispatch_action(SaveLayoutAs);
    settled(open);
    settle(open.cx);
    open.cx.simulate_input(name);
    open.cx.simulate_keystrokes("enter");
    settled(open);
}

fn format_of_first(open: &mut Open, format: &'static str) {
    open.change(move |file| {
        file["root"]["children"][0]["settings"]["format"] = format.into();
    });
}

#[gpui_kit::test]
fn every_built_in_layout_loads_and_can_be_switched_to(app: &TestAppContext) {
    let mut open = open(app, ROW);

    for built_in in BUILT_IN {
        switch(&mut open, built_in.name);

        assert_eq!(open.error(), None, "{}", built_in.name);
        assert_eq!(open.text(), built_in.text);
    }
}

#[gpui_kit::test]
fn a_layout_with_no_name_is_kept_as_my_layout(app: &TestAppContext) {
    let mut open = open(app, ROW);

    switch(&mut open, "Compact");

    assert_eq!(stored(&open, "My layout").as_deref(), Some(ROW));
    switch(&mut open, "My layout");
    assert_eq!(open.text(), ROW);
}

#[gpui_kit::test]
fn a_change_made_in_one_layout_is_there_after_switching_away_and_back(app: &TestAppContext) {
    let mut open = open(app, ROW);
    format_of_first(&mut open, "{album}");
    let changed = open.text();

    switch(&mut open, "Columns");
    assert_eq!(open.text(), COLUMNS);
    open.change(|file| {
        file["root"]["children"][0]["children"][0]["settings"]["key"] = "{date}".into();
    });
    let columns = open.text();
    switch(&mut open, "My layout");
    assert_eq!(open.text(), changed);
    switch(&mut open, "columns");

    assert_eq!(open.text(), columns);
}

#[gpui_kit::test]
fn switching_gives_the_window_the_layouts_title_and_size_at_once(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(
        &open,
        "Small",
        "[window]\nwidth = 700\nheight = 500\ntitle = \"x\"\n[root]\nkind = \"widget\"\nwidget = \"cover\"\n",
    );

    switch(&mut open, "Small");

    let size = open.cx.update(|window, _| window.bounds().size);
    assert_eq!((size.width, size.height), (px(700.0), px(500.0)));
    assert_eq!(open.views().len(), 1);
}

#[gpui_kit::test]
fn an_unchanged_built_in_layout_writes_no_file(app: &TestAppContext) {
    let mut open = open(app, COMPACT);

    switch(&mut open, "Columns");
    switch(&mut open, "Default");
    switch(&mut open, "Compact");

    assert!(!open.path.with_file_name("layouts").exists());
}

#[gpui_kit::test]
fn a_file_put_there_for_the_built_in_layout_in_use_is_left(app: &TestAppContext) {
    let mut open = open(app, DEFAULT);
    let mine = DEFAULT.replace("1400", "1200");
    put(&open, "Default", &mine);

    switch(&mut open, "Compact");
    assert_eq!(stored(&open, "Default").as_ref(), Some(&mine));
    switch(&mut open, "Default");

    assert_eq!(open.text(), mine);
}

#[gpui_kit::test]
fn the_layout_taken_into_use_leaves_the_shelf(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Jazz", COMPACT);

    switch(&mut open, "Jazz");

    assert_eq!(stored(&open, "Jazz"), None);
    assert_eq!(current(&open), "Jazz");
}

#[gpui_kit::test]
fn a_symbolic_link_on_the_shelf_stays_and_is_kept_up_to_date(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "elsewhere", DEFAULT);
    let shelf = open.path.with_file_name("layouts");
    std::os::unix::fs::symlink(shelf.join("elsewhere.toml"), shelf.join("Compact.toml"))
        .expect("a link");
    put(&open, "elsewhere", &COMPACT.replace("640", "660"));

    switch(&mut open, "Compact");
    open.change(|file| {
        file["window"]["width"] = 640.into();
    });
    switch(&mut open, "My layout");

    assert!(shelf.join("Compact.toml").is_symlink());
    let width = |text: Option<String>| text.map(|text| text.contains("640"));
    assert_eq!(width(stored(&open, "elsewhere")), Some(true));
}

#[gpui_kit::test]
fn a_file_with_a_built_in_name_is_used_in_its_place(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let mine = COMPACT.replace("640", "660");
    put(&open, "Compact", &mine);

    switch(&mut open, "Compact");

    assert_eq!(open.text(), mine);
}

#[gpui_kit::test]
fn a_renamed_file_is_the_layout_of_its_new_name(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Jazz", &format!("name = \"Old\"\n{ROW}"));

    switch(&mut open, "Jazz");

    assert_eq!(current(&open), "Jazz");
    assert_eq!(open.error(), None);
}

#[gpui_kit::test]
fn a_failed_first_write_leaves_both_files_as_they_were(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Jazz", COMPACT);
    let shelf = open.path.with_file_name("layouts");
    let mode = |mode| fs_err::set_permissions(&shelf, std::fs::Permissions::from_mode(mode));
    mode(0o500).expect("read-only");

    switch(&mut open, "Jazz");

    mode(0o700).expect("writable again");
    assert_eq!(open.text(), ROW);
    assert_eq!(stored(&open, "Jazz").as_deref(), Some(COMPACT));
    assert_eq!(stored(&open, "My layout"), None);
    let error = open.error().expect("it says so");
    assert!(error.contains("not switched"), "{error}");
}

#[gpui_kit::test]
fn a_layout_that_cannot_be_used_is_refused_with_its_line(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Broken", "[root]\nkind = \"nothing\"\n");
    let views = open.views();

    switch(&mut open, "Broken");

    assert_eq!(open.text(), ROW);
    assert_eq!(open.views(), views);
    assert_eq!(stored(&open, "My layout"), None);
    let error = open.error().expect("it says so");
    assert!(
        error.contains("Broken.toml cannot be used: line 2"),
        "{error}"
    );
}

#[gpui_kit::test]
fn switching_after_an_outside_change_is_refused_and_writes_nothing(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let outside = ROW.replace("{artist}", "{album}");
    open.write(&outside);

    switch(&mut open, "Compact");

    assert_eq!(open.text(), outside);
    assert!(!open.path.with_file_name("layouts").exists());
    let error = open.error().expect("it says so");
    assert!(error.contains("changed outside aeri"), "{error}");
}

#[gpui_kit::test]
fn a_layout_whose_file_has_gone_is_not_switched_to(app: &TestAppContext) {
    let mut open = open(app, ROW);

    switch(&mut open, "Gone");

    assert_eq!(open.text(), ROW);
    let error = open.error().expect("it says so");
    assert!(error.contains("no layout named Gone"), "{error}");
}

#[gpui_kit::test]
fn the_menu_lists_each_layout_with_the_one_in_use_checked(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Jazz", ROW);

    // The shelf is read again after each step.
    switch(&mut open, "Compact");

    let labels: Vec<String> = menu(&mut open).into_iter().map(|item| item.0).collect();
    assert_eq!(
        labels,
        [
            "Default",
            "Columns",
            "Compact",
            "Jazz",
            "My layout",
            "Save as new…",
            "Reset to built-in",
            "Edit layout",
        ]
    );
    assert_eq!(checked(&mut open), ["Compact"]);
}

#[gpui_kit::test]
fn the_row_of_menus_lists_the_layouts_as_they_now_are(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let shell = open.shell.clone();
    open.cx.update(|_, cx| {
        let row = AppMenuBar::new(cx);
        shell.update(cx, |shell, _| shell.menu_row = Some(row));
    });
    put(&open, "Jazz", ROW);
    switch(&mut open, "Compact");

    // Tab goes to the first menu, then to Layout.
    for key in ["tab", "tab"] {
        open.cx.simulate_keystrokes(key);
        settled(&mut open);
    }
    tap(open.cx, "space");
    settled(&mut open);

    let items = names(&tree(open.cx), "MenuItem");
    assert!(items.contains(&"Jazz".to_owned()), "{items:?}");
}

#[gpui_kit::test]
fn save_as_new_makes_the_layout_in_use_another_one(app: &TestAppContext) {
    let mut open = open(app, ROW);

    save_as(&mut open, "Mine");

    assert!(!is_drawn(&mut open, "save-layout"));
    assert_eq!(current(&open), "Mine");
    assert_eq!(stored(&open, "My layout").as_deref(), Some(ROW));
    assert_eq!(checked(&mut open), ["Mine"]);
}

#[gpui_kit::test]
fn save_as_new_refuses_a_name_in_use_or_one_no_file_can_have(app: &TestAppContext) {
    for name in ["default", "my LAYOUT", "a/b"] {
        let mut open = open(app, ROW);

        save_as(&mut open, name);

        assert!(is_drawn(&mut open, "layout-name-problem"), "{name}");
        assert!(is_drawn(&mut open, "save-layout"), "{name}");
        assert_eq!(open.text(), ROW);
        press_button(&mut open, "cancel-save-layout");
        assert!(!is_drawn(&mut open, "save-layout"));
    }
}

#[gpui_kit::test]
fn save_as_new_refuses_a_name_taken_since_the_menu_was_listed(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Jazz", COMPACT);

    save_as(&mut open, "jazz");

    assert_eq!(open.text(), ROW);
    assert_eq!(stored(&open, "Jazz").as_deref(), Some(COMPACT));
    let error = open.error().expect("it says so");
    assert!(error.contains("already a layout named Jazz"), "{error}");
}

#[gpui_kit::test]
fn reset_asks_and_then_brings_back_the_built_in_layout(app: &TestAppContext) {
    let mine = COMPACT.replace("640", "660");
    let mut open = open(app, &mine);
    put(&open, "Compact", &mine);

    open.cx.dispatch_action(ResetLayout);
    settled(&mut open);
    press_button(&mut open, "cancel-reset");
    assert_eq!(open.text(), mine);

    open.cx.dispatch_action(ResetLayout);
    settled(&mut open);
    press_button(&mut open, "reset-layout");

    assert_eq!(open.text(), COMPACT);
    assert_eq!(stored(&open, "Compact"), None);
    assert_eq!(
        open.cx.update(|window, _| window.bounds().size.width),
        px(640.0)
    );
}

#[gpui_kit::test]
fn reset_is_offered_only_for_a_changed_built_in_layout(app: &TestAppContext) {
    let reset = |open: &mut Open| {
        let item = menu(open)
            .into_iter()
            .find(|item| item.0 == "Reset to built-in");
        !item.expect("the item").2
    };
    for (source, offered) in [(ROW, false), (COMPACT, false)] {
        let mut open = open(app, source);
        settled(&mut open);

        assert_eq!(reset(&mut open), offered);
        open.cx.dispatch_action(ResetLayout);
        settled(&mut open);
        assert!(!is_drawn(&mut open, "reset-layout"));
    }
    let mut open = open(app, &COMPACT.replace("640", "660"));
    settled(&mut open);
    assert!(reset(&mut open));
}

#[gpui_kit::test]
fn reset_asked_of_one_layout_leaves_another_alone(app: &TestAppContext) {
    let mine = COMPACT.replace("640", "660");
    let other = DEFAULT.replace("1400", "1200");
    let mut open = open(app, &mine);
    put(&open, "Default", &other);
    open.cx.dispatch_action(ResetLayout);
    settled(&mut open);

    switch(&mut open, "Default");
    press_button(&mut open, "reset-layout");

    assert_eq!(open.text(), other);
}

#[gpui_kit::test]
fn reset_is_answered_by_keys_and_enter_alone_discards_nothing(app: &TestAppContext) {
    let mine = COMPACT.replace("640", "660");
    let mut open = open(app, &mine);
    open.cx.dispatch_action(ResetLayout);
    settled(&mut open);
    settle(open.cx);

    // Enter presses the button that has the focus, which is not Reset.
    tap(open.cx, "enter");
    settled(&mut open);
    assert_eq!(open.text(), mine);
    assert!(!is_drawn(&mut open, "reset-layout"));

    open.cx.dispatch_action(ResetLayout);
    settled(&mut open);
    settle(open.cx);
    for _ in 0..4 {
        open.cx.simulate_keystrokes("tab");
        settled(&mut open);
        let tree = tree(open.cx);
        if reported_focus(&tree)["label"] == "Reset" {
            break;
        }
    }
    tap(open.cx, "space");
    settled(&mut open);

    assert_eq!(open.text(), COMPACT);
}

fn edit_mode(open: &mut Open) {
    open.cx.dispatch_action(EditLayout);
    settled(open);
}

fn undo(open: &mut Open) {
    press_button(open, "undo-layout");
}

#[gpui_kit::test]
fn undo_steps_back_across_a_switch_and_each_layout_keeps_what_was_not_undone(app: &TestAppContext) {
    let mut open = open(app, ROW);
    put(&open, "Jazz", &format!("name = \"Jazz\"\n{ROW}"));
    let jazz = format!("name = \"Jazz\"\n{ROW}");
    edit_mode(&mut open);

    switch(&mut open, "Jazz");
    format_of_first(&mut open, "{album}");
    switch(&mut open, "My layout");
    assert_ne!(stored(&open, "Jazz").as_ref(), Some(&jazz));
    undo(&mut open);
    assert_eq!(current(&open), "Jazz");
    undo(&mut open);
    assert_eq!(open.text(), jazz);
    undo(&mut open);

    assert_eq!(open.text(), ROW);
    assert_eq!(stored(&open, "Jazz"), Some(jazz));
}

#[gpui_kit::test]
fn undoing_save_as_new_unmakes_the_new_layout(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    save_as(&mut open, "Mine");
    switch(&mut open, "Compact");
    assert!(stored(&open, "Mine").is_some());

    undo(&mut open);
    undo(&mut open);

    assert_eq!(open.text(), ROW);
    assert_eq!(stored(&open, "Mine"), None);
    let names: Vec<String> = menu(&mut open).into_iter().map(|item| item.0).collect();
    assert!(!names.contains(&"Mine".to_owned()), "{names:?}");
}

#[test]
fn a_new_name_is_one_no_layout_has_whatever_its_case() {
    let layouts = Layouts {
        names: vec![named("Default"), named("Jazz")],
        current: named("Jazz"),
        resettable: false,
    };

    assert_eq!(layouts.new_name("Rock"), Ok(named("Rock")));
    assert_eq!(
        layouts.new_name("JAZZ"),
        Err("there is already a layout named Jazz".to_owned())
    );
    assert_eq!(
        layouts.new_name(""),
        Err("a layout needs a name".to_owned())
    );
}

#[gpui_kit::test]
fn the_save_as_dialog_is_walked_by_tab(app: &TestAppContext) {
    let mut open = open(app, ROW);
    open.cx.dispatch_action(SaveLayoutAs);
    settled(&mut open);
    settle(open.cx);

    let stops = walk(open.cx);

    let names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
    assert_eq!(names, ["Cancel", "Save", "Close", "Name of the layout"]);
}

#[gpui_kit::test]
fn the_reset_dialog_is_walked_by_tab(app: &TestAppContext) {
    let mut open = open(app, &COMPACT.replace("640", "660"));
    open.cx.dispatch_action(ResetLayout);
    settled(&mut open);
    settle(open.cx);

    let stops = walk(open.cx);

    let mut names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Cancel", "Close", "Reset"]);
}

/// A window of `source` with the row of menus Linux has.
fn with_menu_row(app: &TestAppContext, source: &str) -> Open {
    let mut open = open(app, source);
    let shell = open.shell.clone();
    open.cx.update(|_, cx| {
        let row = AppMenuBar::new(cx);
        shell.update(cx, |shell, cx| {
            shell.menu_row = Some(row);
            cx.notify();
        });
    });
    settled(&mut open);
    open
}

fn keys(open: &mut Open, keys: &[&'static str]) {
    for key in keys {
        tap(open.cx, key);
        settled(open);
    }
}

/// Opens the menu `menu` of the row and chooses `item` in it, by keys.
fn choose_item(open: &mut Open, menu: &str, item: &str) {
    // The arrows pass over what stands between the items. A screen reader is not told which
    // item they are on: the component library's menus report none.
    let items: Vec<String> = open.cx.update(|_, cx| {
        let menus = GlobalState::global(cx).app_menus();
        let menu = menus
            .iter()
            .find(|held| held.name == menu)
            .expect("the menu");
        let named = menu.items.iter().filter_map(|item| match item {
            OwnedMenuItem::Action { name, .. } => Some(name.clone()),
            _ => None,
        });
        named.collect()
    });
    let at = items
        .iter()
        .position(|name| name == item)
        .expect("the item");
    tab_to(open.cx, "Button", menu);
    keys(open, &["space"]);
    for _ in 0..=at {
        keys(open, &["down"]);
    }
    keys(open, &["enter"]);
    settle(open.cx);
}

#[gpui_kit::test]
fn every_item_of_the_menu_row_is_chosen_with_keys(app: &TestAppContext) {
    let chosen = Rc::new(RefCell::new(Vec::new()));
    let (added, settings, quit) = (Rc::clone(&chosen), Rc::clone(&chosen), Rc::clone(&chosen));
    let mine = COMPACT.replace("640", "660");
    app.update(|cx| {
        // Before the menus are set, which the component library holds a copy of.
        gpui_kit::init(cx);
        cx.on_action(move |_: &AddFolder, _| added.borrow_mut().push("add"));
        cx.on_action(move |_: &OpenSettings, _| settings.borrow_mut().push("settings"));
        crate::menu::install(move |_| quit.borrow_mut().push("quit"), cx);
    });

    let mut open = with_menu_row(app, &mine);
    for item in ["Add folder…", "Settings…", "Quit aeri"] {
        choose_item(&mut open, "aeri", item);
    }
    assert_eq!(*chosen.borrow(), ["add", "settings", "quit"]);

    for built_in in BUILT_IN
        .iter()
        .filter(|built_in| built_in.name != "Compact")
    {
        let mut open = with_menu_row(app, &mine);
        choose_item(&mut open, "Layout", built_in.name);
        assert_eq!(current(&open), built_in.name);
    }
    for (item, button) in [
        ("Save as new…", "save-layout"),
        ("Reset to built-in", "reset-layout"),
        ("Edit layout", "undo-layout"),
    ] {
        let mut open = with_menu_row(app, &mine);
        choose_item(&mut open, "Layout", item);
        assert!(is_drawn(&mut open, button), "{item}");
    }
}

#[gpui_kit::test]
fn escape_in_the_menu_row_gives_the_focus_back(app: &TestAppContext) {
    app.update(|cx| {
        gpui_kit::init(cx);
        crate::menu::install(|_| {}, cx);
    });
    let mut open = with_menu_row(app, ROW);
    tab_to(open.cx, "Button", "aeri");

    keys(&mut open, &["enter", "right"]);
    let items = names(&tree(open.cx), "MenuItem");
    assert!(items.contains(&"Edit layout".to_owned()), "{items:?}");
    keys(&mut open, &["left"]);
    let items = names(&tree(open.cx), "MenuItem");
    assert!(items.contains(&"Quit aeri".to_owned()), "{items:?}");
    keys(&mut open, &["escape"]);

    assert_eq!(names(&tree(open.cx), "MenuItem"), [""; 0]);
    assert_eq!(reported_focus(&tree(open.cx))["label"], "aeri");
}
