use aeri_script::Fallbacks;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::Search;
use crate::testing::{Rig, browse_rig, redraw};
use crate::widget::Widget as _;

fn harness(app: &mut TestAppContext) -> (Rig, Entity<Search>, &mut VisualTestContext) {
    let rig = browse_rig(app);
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| Search::new((), &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn type_text(cx: &mut VisualTestContext, view: &Entity<Search>, text: &str) {
    let input = cx.read_entity(view, |view, _| view.input.clone());
    cx.update(|window, app| {
        input.update(app, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    });
    cx.simulate_input(text);
}

fn chosen(cx: &VisualTestContext, rig: &Rig) -> usize {
    cx.read_entity(&rig.browse, |browse, _| {
        browse.chosen().map_or(0, |tracks| tracks.len())
    })
}

#[gpui_kit::test]
fn typing_a_query_chooses_what_it_matches(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    type_text(cx, &view, "title:love");

    assert_eq!(chosen(cx, &rig), 2);
    assert!(cx.read_entity(&view, |view, _| view.failure.is_none()));
}

#[gpui_kit::test]
fn a_query_that_does_not_parse_changes_nothing_and_says_where(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "title:love");

    view.update(cx, |view, cx| view.typed("title:\"love", cx));
    cx.run_until_parked();

    assert_eq!(
        chosen(cx, &rig),
        2,
        "the last query that parsed still holds"
    );
    cx.read_entity(&view, |view, _| {
        let failure = view.failure.as_ref().expect("it says what is wrong");
        assert!(failure.bad.starts_with('"'), "{:?}", failure.bad);
        assert!(!failure.message.is_empty());
    });
}

#[gpui_kit::test]
fn a_query_that_parses_again_clears_the_failure(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);
    view.update(cx, |view, cx| view.typed("title:\"love", cx));

    view.update(cx, |view, cx| view.typed("title:love", cx));

    assert!(cx.read_entity(&view, |view, _| view.failure.is_none()));
}

#[gpui_kit::test]
fn an_empty_box_is_no_search(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "love");
    assert_eq!(chosen(cx, &rig), 2);

    type_text(cx, &view, "   ");

    assert_eq!(chosen(cx, &rig), 0);
}

#[test]
fn search_takes_no_settings() {
    let table: toml::Table = "size = 1".parse().expect("TOML");

    assert!(Search::settings(&table, &Fallbacks::default()).is_err());
}
