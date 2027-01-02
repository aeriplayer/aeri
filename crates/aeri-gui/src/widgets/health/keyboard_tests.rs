//! The findings as a keyboard list, in a headless window between two buttons: keys in, and out
//! come the chosen tracks, the focus and the accessibility tree.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::PlaybackState;
use aeri_player::{Job, JobKind, Stopper};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Entity, Pixels, TestAppContext, VisualTestContext, WindowOptions, px,
};
use serde_json::Value;

use super::Health;
use super::tests::{FIXTURE, chosen, publish};
use crate::commands::Commands;
use crate::testing::{
    Library, Rig, click_id, labels, of_role, opened, redraw, reported_focus, rig, seed, tap, tree,
    wait_until,
};
use crate::widget::Widget as _;
use crate::widgets::list::ListView as _;
use crate::widgets::list::tests::{Between, SPARSE_KEYS, button_focused, keys, marked_row};

/// What the rows of [`three_findings`] are called.
const ABOVE: &str = "y/d.flac: TRACKNUMBER 3 of 2, Number above its total";
const X: &str = "x: “1999”, “2000”, One album, several dates";
const Y: &str = "y: “2001”, “2002”, One album, several dates";

/// One finding under a heading, then two under another.
fn three_findings() -> Library {
    let files = ["x/a.flac", "x/b.flac", "y/c.flac", "y/d.flac"];
    let library = Library::new(&files.map(|name| (name, FIXTURE)));
    for (name, album, number, date) in [
        (files[0], "Album", "1", "1999"),
        (files[1], "Album", "2", "2000"),
        (files[2], "Other", "1", "2001"),
        (files[3], "Other", "3", "2002"),
    ] {
        let fields = [
            ("TITLE", name),
            ("ARTIST", "Artist"),
            ("ALBUM", album),
            ("TRACKNUMBER", number),
            ("DATE", date),
        ];
        library.apply(&library.edit(&[name], &fields));
    }
    library.apply(&library.edit(&[files[3]], &[("TOTALTRACKS", "2")]));
    library
}

struct Harness {
    rig: Rig,
    view: Entity<Health>,
}

impl Harness {
    fn has_focus(&self, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| self.view.read(cx).list().focus_handle().is_focused(window))
    }
}

fn open<'a>(
    app: &'a mut TestAppContext,
    library: &Library,
    commands: impl FnOnce(Commands) -> Commands,
) -> (Harness, &'a mut VisualTestContext) {
    open_in(app, library, 12.0, commands)
}

/// [`open`] with the tab `height` rows high.
fn open_in<'a>(
    app: &'a mut TestAppContext,
    library: &Library,
    height: f32,
    commands: impl FnOnce(Commands) -> Commands,
) -> (Harness, &'a mut VisualTestContext) {
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    publish(app, &rig, library);
    rig.models.commands = commands(rig.models.commands.clone());
    let keymap =
        aeri_layout::Keymap::parse(SPARSE_KEYS, &crate::actions::ids(), &crate::keys::CONTEXTS)
            .expect("the keys parse");
    app.update(|cx| crate::keys::bind(&keymap, cx).expect("they are spelled right"));
    let view = Rc::new(RefCell::new(None));
    let (held, models) = (Rc::clone(&view), rig.models.clone());
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| Health::new((), &models, window, cx));
        *held.borrow_mut() = Some(view.clone());
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Between {
                view,
                focus,
                height: Rc::new(Cell::new(height)),
            }
        })
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    let view = view.borrow().clone().expect("built");
    (Harness { rig, view }, cx)
}

fn current_name(cx: &mut VisualTestContext) -> String {
    let tree = tree(cx);
    let focused = reported_focus(&tree);
    focused["label"].as_str().unwrap_or_default().to_owned()
}

fn names(tree: &Value, role: &str) -> Vec<String> {
    let mut names: Vec<String> = of_role(tree, role)
        .into_iter()
        .filter_map(|aria| aria["label"].as_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

fn of_x(harness: &Harness, cx: &VisualTestContext) -> bool {
    chosen(cx, &harness.rig) == Some(vec!["a.flac".to_owned(), "b.flac".to_owned()])
}

fn of_y(harness: &Harness, cx: &VisualTestContext) -> bool {
    chosen(cx, &harness.rig) == Some(vec!["c.flac".to_owned(), "d.flac".to_owned()])
}

#[gpui_kit::test]
fn tab_reaches_the_findings_once_and_chooses_nothing(app: &mut TestAppContext) {
    let library = three_findings();
    let (harness, cx) = open(app, &library, |commands| commands);

    keys(cx, "tab tab tab");
    assert!(harness.has_focus(cx));
    assert_eq!(current_name(cx), ABOVE);
    keys(cx, "tab");
    assert!(button_focused(cx, "after"), "one stop for all its rows");
    keys(cx, "shift-tab");

    assert!(harness.has_focus(cx));
    assert_eq!(chosen(cx, &harness.rig), None);
}

#[gpui_kit::test]
fn the_arrows_choose_across_a_heading_and_never_take_the_choice_back(app: &mut TestAppContext) {
    let library = three_findings();
    let (harness, cx) = open(app, &library, |commands| commands);
    keys(cx, "tab tab tab");

    keys(cx, "down");
    assert_eq!(current_name(cx), X);
    assert!(of_x(&harness, cx));
    keys(cx, "up");
    assert_eq!(current_name(cx), ABOVE);
    keys(cx, "up");
    assert_eq!(
        chosen(cx, &harness.rig),
        Some(vec!["d.flac".to_owned()]),
        "still chosen"
    );
    keys(cx, "end");
    assert_eq!(current_name(cx), Y);
    assert!(of_y(&harness, cx));
    keys(cx, "down");
    assert!(of_y(&harness, cx), "still chosen");
    keys(cx, "home");
    assert_eq!(current_name(cx), ABOVE);
    keys(cx, "pagedown");
    assert_eq!(current_name(cx), Y);
    keys(cx, "pageup");
    assert_eq!(current_name(cx), ABOVE);
    keys(cx, "enter shift-f10");

    assert_eq!(current_name(cx), ABOVE);
    assert_eq!(chosen(cx, &harness.rig), Some(vec!["d.flac".to_owned()]));
    assert_eq!(harness.rig.sent(), [], "Enter plays nothing");
}

#[gpui_kit::test]
fn the_buttons_are_reached_by_tab_and_pressed_by_key(app: &mut TestAppContext) {
    let library = three_findings();
    let (harness, cx) = open(app, &library, Commands::checking_forever);

    keys(cx, "tab tab");
    assert!(button_focused(cx, "health-check"));
    tap(cx, "space");
    let stopper = Stopper::default();
    let mut job = Job::new(JobKind::FileCheck);
    job.stopper = Some(stopper.clone());
    harness.rig.jobs.update(cx, |jobs, cx| {
        *jobs = Arc::from([job]);
        cx.notify();
    });
    redraw(cx);
    assert!(
        button_focused(cx, "health-stop"),
        "the focus stays as the button becomes Stop"
    );
    assert_eq!(current_name(cx), "Stop");
    tap(cx, "enter");
    assert!(stopper.stop_requested());

    keys(cx, "tab down tab");
    assert!(button_focused(cx, "after"));
    keys(cx, "shift-tab shift-tab");
    assert!(button_focused(cx, "health-clear"));
    tap(cx, "space");

    assert_eq!(chosen(cx, &harness.rig), None);
    assert!(
        harness.has_focus(cx),
        "Clear is gone, so the findings have it"
    );
    assert_eq!(harness.rig.sent(), [], "Space did not pause");
}

#[gpui_kit::test]
fn the_whole_text_of_the_current_finding_shows_while_the_list_has_the_focus(
    app: &mut TestAppContext,
) {
    let library = three_findings();
    let path = library.path("y/d.flac").display().to_string();
    let (_, cx) = open(app, &library, |commands| commands);
    let whole = format!("y/d.flac: TRACKNUMBER 3 of 2\n{path}");
    assert!(!labels(cx).contains(&whole), "{:?}", labels(cx));

    keys(cx, "tab tab tab");

    assert!(labels(cx).contains(&whole), "{:?}", labels(cx));
}

#[gpui_kit::test]
fn the_list_scrolls_to_the_current_finding_and_home_brings_back_the_first_heading(
    app: &mut TestAppContext,
) {
    // Files with no tags: more findings, under more headings, than the tab shows at once.
    let files = ["x/a.flac", "x/b.flac", "x/c.flac", "x/d.flac"];
    let library = Library::new(&files.map(|name| (name, "no-tags.flac")));
    let (harness, cx) = open_in(app, &library, 7.0, |commands| commands);
    let heading = "Missing ALBUM (4)".to_owned();
    keys(cx, "tab tab tab");
    assert!(labels(cx).contains(&heading), "{:?}", labels(cx));

    keys(cx, "end");

    assert!(marked_row(cx).is_some(), "the list scrolled to it");
    assert!(!labels(cx).contains(&heading), "{:?}", labels(cx));
    keys(cx, "home");
    assert!(labels(cx).contains(&heading), "{:?}", labels(cx));
    keys(cx, "pagedown");
    let page = cx.read_entity(&harness.view, |view, _| view.current());
    assert!(page > Some(0) && marked_row(cx).is_some(), "{page:?}");
}

#[gpui_kit::test]
fn a_whole_text_taller_than_the_tab_leaves_the_current_finding_in_view(app: &mut TestAppContext) {
    // One recording in twelve folders: one finding, which names twelve paths.
    let names: Vec<String> = (0..12).map(|at| format!("{at}/a.flac")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), FIXTURE)).collect();
    let library = Library::new(&files);
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    library.apply(&library.edit(
        &all,
        &[
            ("TITLE", "Song"),
            ("ARTIST", "Artist"),
            ("ALBUM", "Album"),
            ("TRACKNUMBER", "1"),
            ("DATE", "1999"),
        ],
    ));
    let (harness, cx) = open_in(app, &library, 8.0, |commands| commands);

    keys(cx, "tab tab tab");

    assert!(harness.has_focus(cx));
    let shown = cx.read_entity(&harness.view, |view, _| {
        view.scroll.0.borrow().base_handle.bounds().size.height
    });
    assert!(
        shown >= crate::tokens::ROW_HEIGHT * 3.0,
        "{shown:?} {:?}",
        labels(cx)
    );
}

#[gpui_kit::test]
fn the_current_finding_stays_current_when_the_findings_are_listed_again(app: &mut TestAppContext) {
    let library = three_findings();
    let (harness, cx) = open(app, &library, |commands| commands);
    keys(cx, "tab tab tab end");
    assert_eq!(current_name(cx), Y);

    // The first finding goes, so the current one moves up.
    library.apply(&library.edit(&["y/d.flac"], &[("TRACKNUMBER", "2")]));
    publish(cx, &harness.rig, &library);
    redraw(cx);

    assert_eq!(current_name(cx), Y);
    // And once it is gone, the place is kept as far as there is one.
    library.apply(&library.edit(&["y/d.flac"], &[("DATE", "2001")]));
    publish(cx, &harness.rig, &library);
    redraw(cx);
    assert_eq!(current_name(cx), X);
}

#[gpui_kit::test]
fn headings_findings_and_buttons_are_found_by_role_and_name(app: &mut TestAppContext) {
    let library = three_findings();
    let (_, cx) = open(app, &library, |commands| commands);
    keys(cx, "tab tab tab down");

    let tree = tree(cx);

    assert_eq!(names(&tree, "Grid"), ["Findings"]);
    assert_eq!(
        names(&tree, "Heading"),
        ["Number above its total (1)", "One album, several dates (2)"]
    );
    assert_eq!(names(&tree, "Row"), [X, ABOVE, Y]);
    let selected: Vec<&str> = of_role(&tree, "Row")
        .into_iter()
        .filter(|aria| aria["selected"] == true)
        .filter_map(|aria| aria["label"].as_str())
        .collect();
    assert_eq!(selected, [X]);
    let buttons = names(&tree, "Button");
    for name in ["Check files", "Clear"] {
        assert!(buttons.contains(&name.to_owned()), "{buttons:?}");
    }
}

#[gpui_kit::test]
fn what_the_check_found_is_named(app: &mut TestAppContext) {
    app.executor().allow_parking();
    let library = three_findings();
    let (Harness { view, .. }, cx) = open(app, &library, |commands| commands);
    let error = cx.update(|_, cx| cx.new(|_| None));
    let made = cx.update(|_, cx| cx.new(|_| None));
    let player = Commands::to(library.player, error, made);
    view.update(cx, |view, _| view.commands = player);

    click_id(cx, "health-check");
    // The player may have answered already, so what is waited for is what the tab shows.
    wait_until(cx, |cx| {
        labels(cx).contains(&"Files checked just now".to_owned())
    });

    let tree = tree(cx);
    // A label's words are its value.
    assert!(
        of_role(&tree, "Label")
            .iter()
            .any(|aria| aria["value"] == "Files checked just now"),
        "{tree:#}"
    );
}

#[gpui_kit::test]
fn the_end_of_a_text_taller_than_the_tab_is_reached_with_keys(app: &mut TestAppContext) {
    let library = three_findings();
    // Two tracks with one number, one of them with a very long title.
    let title = "a long title ".repeat(1_000);
    let fields = [("TITLE", title.trim_end()), ("TRACKNUMBER", "1")];
    let report = library.apply(&library.edit(&["x/b.flac"], &fields));
    assert_eq!(report.applied.len(), 1);
    let (_harness, cx) = open(app, &library, |commands| commands);
    // The last finding.
    keys(cx, "tab tab tab end");
    let start = bounds(cx, "whole-row");
    let after = bounds(cx, "after");
    assert!(start.bottom() > after.bottom(), "{start:?} {after:?}");

    for _ in 0..500 {
        keys(cx, "shift-pagedown");
    }

    let end = bounds(cx, "whole-row");
    assert!(end.bottom() <= after.top(), "{end:?} {after:?}");
    let row = bounds(cx, "current-row");
    assert!(
        row.size.height > px(0.0) && row.bottom() < after.top(),
        "{row:?}"
    );
    for _ in 0..500 {
        keys(cx, "shift-pageup");
    }
    assert_eq!(bounds(cx, "whole-row"), start);
}

fn bounds(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    })
}
