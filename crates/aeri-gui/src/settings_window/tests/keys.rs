//! Space and Enter with the keys of `keys.toml` bound, which act on what has the focus.

use std::cell::Cell;
use std::rc::Rc;

use aeri_layout::Keymap;
use gpui_kit::{TestAppContext, VisualTestContext};

use super::{Aeri, Key, shows};
use crate::actions::{Next, TogglePause};
use crate::testing::{redraw, reported_focus, tree};

/// How often `A` runs from here on.
fn runs<A: gpui_kit::Action>(app: &TestAppContext) -> Rc<Cell<usize>> {
    let runs = Rc::new(Cell::new(0));
    let counted = Rc::clone(&runs);
    app.update(|cx| {
        cx.on_action(move |_: &A, _| counted.set(counted.get() + 1));
    });
    runs
}

fn press(cx: &mut VisualTestContext, keys: &[&str]) {
    for key in keys {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
}

/// Opens the settings, puts the focus on the list of pages and moves to the second page.
fn at_the_second_page<'a>(aeri: &Aeri<'a>) -> &'a mut VisualTestContext {
    let cx = aeri.open();
    press(cx, &["tab", "tab"]);
    assert_eq!(reported_focus(&tree(cx))["role"], "TreeItem");
    press(cx, &["down"]);
    assert!(!shows(cx, Key::FilesFormat.title()));
    cx
}

#[gpui_kit::test]
fn space_chooses_a_page_and_does_not_pause(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let paused = runs::<TogglePause>(app);
    let cx = at_the_second_page(&aeri);

    press(cx, &["space"]);

    assert_eq!(paused.get(), 0);
    assert!(shows(cx, Key::FilesFormat.title()));
}

#[gpui_kit::test]
fn a_global_enter_chooses_a_page_too(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let keymap = Keymap::parse(
        "[[binding]]\nkey = \"enter\"\naction = \"next\"\ncontext = \"global\"\n",
        &crate::actions::ids(),
        &crate::keys::CONTEXTS,
    )
    .expect("it parses");
    app.update(|cx| cx.bind_keys(crate::keys::bindings(&keymap, cx).expect("spelled right")));
    let skipped = runs::<Next>(app);
    let cx = at_the_second_page(&aeri);

    press(cx, &["enter"]);

    assert_eq!(skipped.get(), 0);
    assert!(shows(cx, Key::FilesFormat.title()));
}

#[gpui_kit::test]
fn the_number_and_text_boxes_still_take_a_space(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let paused = runs::<TogglePause>(app);
    let cx = aeri.open();
    aeri.type_into(cx, Key::FilesFormat, "a");

    press(cx, &["space"]);
    cx.simulate_input("b");
    redraw(cx);

    assert_eq!(aeri.text(Key::FilesFormat), "a b");
    aeri.type_into(cx, Key::Fade, "9");
    press(cx, &["space"]);
    assert_eq!(paused.get(), 0);
}
