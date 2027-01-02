use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Bounds, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
    size,
};

use super::{Side, nearest_side};
use crate::actions::EditLayout;
use crate::shell::edit::tests::{STACKS, show_page};
use crate::shell::tests::{Open, ROW, drag_divider, open};
use crate::testing::{click, drag, redraw};

#[test]
fn a_point_is_by_the_edge_it_is_the_smallest_share_of_the_way_from() {
    let wide = Bounds {
        origin: point(px(100.0), px(100.0)),
        size: size(px(400.0), px(100.0)),
    };
    let side = |x, y| nearest_side(wide, point(px(x), px(y)));

    assert_eq!(side(110.0, 150.0), Side::Left);
    assert_eq!(side(490.0, 150.0), Side::Right);
    assert_eq!(side(300.0, 110.0), Side::Above);
    assert_eq!(side(300.0, 190.0), Side::Below);
    // As close to two edges: the side of a row comes first.
    assert_eq!(side(100.0, 100.0), Side::Left);
    // 60 of 400 pixels across is a smaller share than 25 of 100 down.
    assert_eq!(side(160.0, 125.0), Side::Left);
}

/// A row of two panes with comments, and a stack of one page beside them.
pub(in crate::shell) const THREE: &str = r#"# mine
[window]
width = 900
height = 600

[root]
kind = "split"
axis = "row"
sizes = [1, 1, 1]
children = [
    { kind = "widget", widget = "text", settings = { format = "{title}" # the title
    } },
    { kind = "widget", widget = "text", settings = { format = "{artist}" } },
    { kind = "tabs", titles = ["Album"], children = [
        { kind = "widget", widget = "text", settings = { format = "{album}" } },
    ] },
]
"#;

fn edit_mode(open: &mut Open) {
    open.cx.dispatch_action(EditLayout);
    redraw(open.cx);
    redraw(open.cx);
}

/// A point on the tabs of the stack of [`THREE`].
pub(in crate::shell) fn on_tabs(open: &mut Open) -> Point<Pixels> {
    bounds(open.cx, "bar root/2").center()
}

fn bounds(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    redraw(cx);
    cx.debug_bounds(id).expect("drawn")
}

/// A point near the `side` edge of the element `id`.
pub(in crate::shell) fn edge(
    cx: &mut VisualTestContext,
    id: &'static str,
    side: Side,
) -> Point<Pixels> {
    let bounds = bounds(cx, id);
    let (center, inset) = (bounds.center(), px(8.0));
    match side {
        Side::Left => point(bounds.left() + inset, center.y),
        Side::Right => point(bounds.right() - inset, center.y),
        Side::Above => point(center.x, bounds.top() + inset),
        Side::Below => point(center.x, bounds.bottom() - inset),
    }
}

/// The middle of the button or label `id` of the edit bar.
fn on_the_edit_bar(cx: &mut VisualTestContext, id: &'static str) -> Point<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    })
}

fn press_undo(open: &mut Open) {
    let undo = on_the_edit_bar(open.cx, "undo-layout");
    click(open.cx, undo);
    redraw(open.cx);
    redraw(open.cx);
}

/// Where a pane's frame is taken hold of: its middle, away from its menu's button.
fn hold(cx: &mut VisualTestContext, id: &'static str) -> Point<Pixels> {
    bounds(cx, id).center()
}

pub(in crate::shell) fn move_to(open: &mut Open, from: &'static str, to: Point<Pixels>) {
    let from = hold(open.cx, from);
    drag(open.cx, from, to);
    redraw(open.cx);
}

/// What the file says of each widget, in its order: the format it shows.
pub(in crate::shell) fn formats(open: &Open) -> Vec<String> {
    fn held(node: &toml::Value, formats: &mut Vec<String>) {
        if let Some(format) = node
            .get("settings")
            .and_then(|settings| settings.get("format"))
        {
            formats.push(format.as_str().expect("a format").to_owned());
        }
        for child in node
            .get("children")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
        {
            held(child, formats);
        }
    }
    let file: toml::Table = toml::from_str(&open.text()).expect("TOML");
    let mut formats = Vec::new();
    held(&file["root"], &mut formats);
    formats
}

#[gpui_kit::test]
fn a_pane_dropped_on_each_edge_lands_there_with_its_settings_view_and_comments(
    app: &TestAppContext,
) {
    for (side, axis, order) in [
        (Side::Left, "row", ["{title}", "{artist}"]),
        (Side::Right, "row", ["{artist}", "{title}"]),
        (Side::Above, "column", ["{title}", "{artist}"]),
        (Side::Below, "column", ["{artist}", "{title}"]),
    ] {
        let mut open = open(app, THREE);
        let before = open.views();
        edit_mode(&mut open);

        let to = edge(open.cx, "frame root/1", side);
        move_to(&mut open, "frame root/0", to);

        assert_eq!(formats(&open)[..2], order, "{side:?}");
        let text = open.text();
        assert!(text.contains("\"{title}\" # the title"), "{side:?}: {text}");
        assert!(text.starts_with("# mine\n"), "{side:?}: {text}");
        let file: toml::Table = toml::from_str(&text).expect("TOML");
        let holder = &file["root"]["children"][0];
        if axis == "column" {
            assert_eq!(holder["axis"].as_str(), Some("column"), "{side:?}");
        } else {
            assert_eq!(holder["kind"].as_str(), Some("widget"), "{side:?}");
        }
        let (first, second) = (before[0], before[1]);
        let expected = if order[0] == "{title}" {
            [first, second, before[2]]
        } else {
            [second, first, before[2]]
        };
        assert_eq!(open.views(), expected, "{side:?}");
        assert_eq!(open.error(), None);
    }
}

#[gpui_kit::test]
fn a_pane_dropped_on_a_stacks_tabs_is_its_last_page_and_is_shown(app: &TestAppContext) {
    let mut open = open(app, THREE);
    let before = open.views();
    edit_mode(&mut open);

    let to = hold(open.cx, "bar root/2");
    move_to(&mut open, "frame root/0", to);

    assert_eq!(formats(&open), ["{artist}", "{album}", "{title}"]);
    let text = open.text();
    assert!(text.contains("\"{title}\" # the title"), "{text}");
    let file: toml::Table = toml::from_str(&text).expect("TOML");
    let titles = file["root"]["children"][1]["titles"]
        .as_array()
        .expect("titles");
    assert_eq!(titles[1].as_str(), Some("Text"));
    assert_eq!(open.views(), [before[1], before[2], before[0]]);
    assert_eq!(
        open.shell
            .read_with(open.cx, |shell, _| shell.pages.get([1].as_slice()).copied()),
        Some(1)
    );
}

#[gpui_kit::test]
fn one_undo_puts_a_moved_pane_back(app: &TestAppContext) {
    let mut open = open(app, THREE);
    let before = open.views();
    edit_mode(&mut open);
    let to = hold(open.cx, "bar root/2");
    move_to(&mut open, "frame root/0", to);

    press_undo(&mut open);

    assert_eq!(open.text(), THREE);
    assert_eq!(open.views(), before);
}

#[gpui_kit::test]
fn of_two_identical_widgets_the_one_dragged_keeps_its_view(app: &TestAppContext) {
    let twins = THREE.replace("{artist}", "{title}");
    let mut open = open(app, &twins);
    let before = open.views();
    edit_mode(&mut open);

    let to = edge(open.cx, "frame root/1", Side::Right);
    move_to(&mut open, "frame root/0", to);

    assert_eq!(open.views(), [before[1], before[0], before[2]]);

    press_undo(&mut open);

    assert_eq!(open.views(), before);
}

#[gpui_kit::test]
fn a_pane_dropped_on_itself_or_outside_changes_nothing(app: &TestAppContext) {
    let mut open = open(app, THREE);
    let before = open.views();
    edit_mode(&mut open);

    let itself = edge(open.cx, "frame root/0", Side::Left);
    let bar_of_the_window = on_the_edit_bar(open.cx, "editing");
    let outside = point(px(-20.0), px(-20.0));
    let own_stack = hold(open.cx, "bar root/2");
    for (from, to) in [
        ("frame root/0", itself),
        ("frame root/0", bar_of_the_window),
        ("frame root/0", outside),
        ("frame root/2/0", own_stack),
    ] {
        move_to(&mut open, from, to);

        assert_eq!(open.text(), THREE, "{from} {to:?}");
        assert_eq!(open.views(), before);
    }
}

#[gpui_kit::test]
fn where_the_pane_would_land_is_shown_while_it_is_dragged(app: &TestAppContext) {
    let mut open = open(app, THREE);
    edit_mode(&mut open);
    let shown = |cx: &mut VisualTestContext| {
        redraw(cx);
        cx.debug_bounds("landing")
    };
    let from = hold(open.cx, "frame root/0");
    let target = bounds(open.cx, "frame root/1");
    let bar = bounds(open.cx, "bar root/2");
    let to = |open: &mut Open, at| {
        open.cx
            .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        redraw(open.cx);
    };

    open.cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    to(&mut open, point(from.x, from.y + px(6.0)));
    assert_eq!(shown(open.cx), None, "nothing lands on itself");

    let below = edge(open.cx, "frame root/1", Side::Below);
    to(&mut open, below);
    let mark = shown(open.cx).expect("the lower half");
    assert!(
        (mark.top() - target.center().y).abs() <= px(2.0),
        "{mark:?}"
    );
    assert!(
        (mark.bottom() - target.bottom()).abs() <= px(2.0),
        "{mark:?}"
    );
    assert!(
        (mark.size.width - target.size.width).abs() <= px(2.0),
        "{mark:?}"
    );

    to(&mut open, bar.center());
    let mark = shown(open.cx).expect("the tabs");
    assert!(
        (mark.size.width - bar.size.width).abs() <= px(2.0),
        "{mark:?}"
    );

    to(&mut open, from);
    assert_eq!(shown(open.cx), None);

    to(&mut open, below);
    open.cx
        .simulate_mouse_up(below, MouseButton::Left, Modifiers::none());
    redraw(open.cx);
    redraw(open.cx);
    assert_eq!(shown(open.cx), None, "gone once let go");
}

#[gpui_kit::test]
fn a_pane_is_not_dragged_outside_edit_mode(app: &TestAppContext) {
    let open = open(app, THREE);

    drag(
        open.cx,
        point(px(100.0), px(300.0)),
        point(px(590.0), px(300.0)),
    );
    redraw(open.cx);

    assert_eq!(open.text(), THREE);
}

#[gpui_kit::test]
fn two_identical_panes_that_trade_places_take_their_views_along(app: &TestAppContext) {
    let twins = ROW.replace("{artist}", "{title}");
    let mut open = open(app, &twins);
    let before = open.views();
    edit_mode(&mut open);

    let to = edge(open.cx, "frame root/1", Side::Right);
    move_to(&mut open, "frame root/0", to);

    assert_eq!(open.views(), [before[1], before[0]]);

    press_undo(&mut open);

    assert_eq!(open.views(), before);
}

#[gpui_kit::test]
fn a_drop_that_leaves_every_pane_where_it_was_is_no_step_of_undo(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);
    open.change(|file| {
        file["root"]["children"][0]["settings"]["format"] = "{album}".into();
    });
    let changed = open.text();

    let to = edge(open.cx, "frame root/1", Side::Left);
    move_to(&mut open, "frame root/0", to);
    assert_eq!(open.text(), changed);
    press_undo(&mut open);

    assert_eq!(open.text(), ROW);
}

#[gpui_kit::test]
fn a_pane_let_go_over_a_divider_lands_where_it_was_shown_to(app: &TestAppContext) {
    let column = THREE.replace("\"row\"", "\"column\"");
    for (layout, axis) in [(THREE, "row"), (column.as_str(), "column")] {
        let mut open = open(app, layout);
        edit_mode(&mut open);
        let from = hold(open.cx, "frame root/0");
        // The divider after the middle pane reaches a few pixels into it.
        let target = bounds(open.cx, "frame root/1");
        let to = if axis == "row" {
            point(target.right() - px(2.0), target.center().y)
        } else {
            point(target.center().x, target.bottom() - px(2.0))
        };

        open.cx
            .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for at in [point(from.x, from.y + px(6.0)), to] {
            open.cx
                .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            redraw(open.cx);
        }
        assert!(open.cx.debug_bounds("landing").is_some(), "{axis}");
        open.cx
            .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        redraw(open.cx);
        redraw(open.cx);

        assert_eq!(formats(&open), ["{artist}", "{title}", "{album}"], "{axis}");
        assert_eq!(open.error(), None);
    }
}

#[gpui_kit::test]
fn a_divider_is_still_dragged_in_edit_mode(app: &TestAppContext) {
    let mut open = open(app, ROW);
    edit_mode(&mut open);

    drag_divider(&mut open, 300.0);

    let sizes = open.sizes();
    assert!(sizes[0].abs_diff(300) < 8, "{sizes:?}");
}

#[gpui_kit::test]
fn undoing_a_move_out_of_a_stack_shows_the_moved_page_again(app: &TestAppContext) {
    let mut open = open(app, STACKS);
    edit_mode(&mut open);
    show_page(&mut open, 0, 2);
    let to = edge(open.cx, "frame root/1/0", Side::Below);
    move_to(&mut open, "frame root/0/2", to);
    assert_ne!(open.text(), STACKS);
    // Another tab picked since, in the stack the page was moved out of.
    show_page(&mut open, 0, 1);

    press_undo(&mut open);

    assert_eq!(open.text(), STACKS);
    assert_eq!(
        open.shell
            .read_with(open.cx, |shell, _| shell.pages.get([0].as_slice()).copied()),
        Some(2)
    );
}
