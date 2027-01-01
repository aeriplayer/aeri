use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use aeri_layout::Axis;
use gpui_kit::{AppContext as _, Empty, Entity, TestAppContext, VisualTestContext, WindowOptions};

use super::{Extent, Shell, shown_page};
use crate::load::BuiltNode;
use crate::testing::{bind_default_keys, browse_rig, opened, redraw, tap};

fn weights(values: &[u32]) -> Vec<NonZeroU32> {
    values
        .iter()
        .map(|value| NonZeroU32::new(*value).expect("non-zero"))
        .collect()
}

const WINDOW: Extent = Extent {
    width: 900,
    height: 600,
};

#[test]
fn a_row_is_measured_by_its_width_and_a_column_by_its_height() {
    assert_eq!(WINDOW.along(Axis::Row), 900);
    assert_eq!(WINDOW.along(Axis::Column), 600);
}

#[test]
fn a_row_divides_the_width_and_keeps_the_height() {
    assert_eq!(
        WINDOW.divided(Axis::Row, &weights(&[1, 2])),
        [
            Extent {
                width: 300,
                height: 600
            },
            Extent {
                width: 600,
                height: 600
            },
        ]
    );
}

#[test]
fn a_column_divides_the_height_and_keeps_the_width() {
    assert_eq!(
        WINDOW.divided(Axis::Column, &weights(&[1, 1])),
        [
            Extent {
                width: 900,
                height: 300
            },
            Extent {
                width: 900,
                height: 300
            },
        ]
    );
}

#[test]
fn a_stack_shows_the_page_chosen_while_it_is_there_and_the_first_otherwise() {
    assert_eq!(shown_page(None, 3), 0);
    assert_eq!(shown_page(Some(2), 3), 2);
    assert_eq!(shown_page(Some(3), 3), 0);
    assert_eq!(shown_page(Some(7), 3), 0);
    assert_eq!(shown_page(Some(0), 0), 0);
}

#[gpui_kit::test]
fn space_picks_the_focused_tab_and_does_not_pause(app: &TestAppContext) {
    let rig = browse_rig(app);
    bind_default_keys(app);
    let models = rig.models.clone();
    app.update(|cx| crate::keys::handle(&models, cx));
    let held = Rc::new(RefCell::new(None));
    let built = Rc::clone(&held);
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let page = cx.new(|_| Empty);
        let root = BuiltNode::Tabs {
            pages: ["One", "Two"]
                .map(|title| (title.to_owned(), BuiltNode::View(page.clone().into())))
                .into(),
        };
        let shell = cx.new(|cx| Shell::new(root, WINDOW, window, cx));
        *built.borrow_mut() = Some(shell.clone());
        shell
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    let shell: Entity<Shell> = held.borrow().clone().expect("the shell was built");

    // Tab reaches the tab shown, and an arrow the one beside it.
    for key in ["tab", "right"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
    tap(cx, "space");

    assert_eq!(
        cx.read_entity(&shell, |shell, _| shell.pages.get("root").copied()),
        Some(1)
    );
    assert_eq!(rig.sent(), []);
}
