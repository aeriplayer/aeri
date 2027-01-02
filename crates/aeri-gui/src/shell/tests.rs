use std::cell::RefCell;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;

use aeri_layout::{Axis, DEFAULT_LAYOUT, Edit, resize};
use aeri_player::ConfigFile;
use aeri_script::{Fallbacks, Query};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::{
    AnyView, AppContext as _, Bounds, Entity, EntityId, Modifiers, MouseButton, MouseUpEvent,
    Pixels, PlatformInput, Point, TestAppContext, VisualTestContext, WindowBounds, WindowOptions,
    point, px, size,
};

use super::{Extent, Shell, element_id, shown_page};
use crate::browse::Part;
use crate::commands::Command;
use crate::load::{BuiltNode, load, weights_of};
use crate::models::Viewed;
use crate::startup::read_layout;
use crate::testing::{
    Rig, bind_default_keys, browse_rig, catalog, drag, opened, playing, redraw, reported_focus,
    rig_with_library, seed, tab_round, tap, tree,
};
use crate::widgets::REGISTRY;
use crate::widgets::search::Search;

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
fn a_window_size_is_in_whole_pixels_and_stops_at_what_a_u16_can_say() {
    let at = |value| {
        let value = NonZeroU32::new(value).expect("non-zero");
        Extent::of(&aeri_layout::Window {
            width: value,
            height: value,
            title: None,
        })
        .width
    };

    assert_eq!(at(1400), 1400);
    assert_eq!(at(70_000), u16::MAX);
}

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

/// A shell showing the layout `source` from a file, in a window of the size the layout says.
pub(super) struct Open {
    pub(super) cx: &'static mut VisualTestContext,
    pub(super) shell: Entity<Shell>,
    pub(super) rig: Rig,
    pub(super) path: PathBuf,
    _directory: tempfile::TempDir,
}

pub(super) fn open(app: &TestAppContext, source: &str) -> Open {
    let rig = browse_rig(app);
    bind_default_keys(app);
    let models = rig.models.clone();
    app.update(|cx| crate::keys::handle(&models, cx));
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("layout.toml");
    fs_err::write(&path, source).expect("the layout is written");
    let (loaded, file) =
        read_layout(&path, REGISTRY, &models.fallbacks).unwrap_or_else(|failure| {
            panic!("the layout loads: {}", failure.detail);
        });
    let held = Rc::new(RefCell::new(None));
    let built = Rc::clone(&held);
    let extent = Extent::of(&loaded.window);
    let bounds = Bounds {
        origin: Point::default(),
        size: size(px(f32::from(extent.width)), px(f32::from(extent.height))),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    };
    let window = opened(app, options, move |window, cx| {
        let shell = cx.new(|cx| Shell::new(loaded, file, &models, window, cx));
        *built.borrow_mut() = Some(shell.clone());
        shell
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    redraw(cx);
    let shell: Entity<Shell> = held.borrow().clone().expect("the shell was built");
    Open {
        cx,
        shell,
        rig,
        path,
        _directory: directory,
    }
}

impl Open {
    pub(super) fn text(&self) -> String {
        fs_err::read_to_string(&self.path).expect("the layout is there")
    }

    pub(super) fn write(&self, source: &str) {
        fs_err::write(&self.path, source).expect("the layout is written");
    }

    /// Writes the change that `change` makes, as the layout menu will, and lets it show.
    pub(super) fn change(&mut self, change: impl FnOnce(&mut toml::Table) + Send + 'static) {
        self.shell.read_with(self.cx, |shell, _| {
            shell.change(Box::new(|file| {
                change(file);
                Edit::default()
            }));
        });
        redraw(self.cx);
        redraw(self.cx);
    }

    /// The views of the layout on screen, in its order.
    pub(super) fn views(&self) -> Vec<EntityId> {
        self.shell.read_with(self.cx, |shell, _| shell.root.views())
    }

    pub(super) fn view<V: 'static>(&self, at: usize) -> Entity<V> {
        self.shell.read_with(self.cx, |shell, _| {
            let mut views = Vec::new();
            every_view(&shell.root, &mut views);
            views[at].clone().downcast().expect("that kind of view")
        })
    }

    /// The sizes of the panes of the root, in whole pixels.
    pub(super) fn sizes(&self) -> Vec<u32> {
        self.shell.read_with(self.cx, |shell, cx| {
            let BuiltNode::Split { dividers, .. } = &shell.root else {
                panic!("the root is a split");
            };
            weights_of(dividers.read(cx).sizes())
                .iter()
                .map(|size| size.get())
                .collect()
        })
    }

    pub(super) fn error(&self) -> Option<String> {
        self.rig
            .models
            .error
            .read_with(self.cx, |error, _| error.as_ref().map(ToString::to_string))
    }
}

fn every_view(node: &BuiltNode, views: &mut Vec<AnyView>) {
    match node {
        BuiltNode::View(placed) => views.push(placed.view.clone()),
        BuiltNode::Tabs { pages } => {
            for (_, page) in pages {
                every_view(page, views);
            }
        }
        BuiltNode::Split { panes, .. } => {
            for (_, pane) in panes {
                every_view(pane, views);
            }
        }
    }
}

pub(super) const ROW: &str = r#"# mine
[window]
width = 900
height = 600

[root]
kind = "split"
axis = "row"
sizes = [1, 1] # halves
children = [
    # left
    { kind = "widget", widget = "text", settings = { format = "{title}" } },
    { kind = "widget", widget = "text", settings = { format = "{artist}" } },
]
"#;

/// Where the divider of a row of two halves 900 wide is taken hold of.
fn divider(open: &Open) -> Point<Pixels> {
    let width = open.sizes()[0];
    point(
        px(f32::from(u16::try_from(width).expect("narrow"))),
        px(300.0),
    )
}

/// Drags the divider of a row of two halves 900 wide to `x`.
pub(super) fn drag_divider(open: &mut Open, x: f32) {
    let from = divider(open);
    drag(open.cx, from, point(px(x), px(300.0)));
    redraw(open.cx);
}

/// [`drag_divider`], letting go without giving any task the time to run.
fn drag_divider_and_let_go(open: &mut Open, x: f32) {
    let from = divider(open);
    let to = point(px(x), px(300.0));
    open.cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let started = point(from.x, from.y + px(6.0));
    open.cx
        .simulate_mouse_move(started, MouseButton::Left, Modifiers::none());
    redraw(open.cx);
    open.cx
        .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    redraw(open.cx);
    open.cx.update(|window, cx| {
        let up = MouseUpEvent {
            position: to,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 1,
        };
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    });
}

#[gpui_kit::test]
fn a_divider_let_go_saves_the_panes_sizes_and_nothing_else(app: &TestAppContext) {
    let mut open = open(app, ROW);

    drag_divider(&mut open, 300.0);

    let sizes = open.sizes();
    assert!(sizes[0].abs_diff(300) < 8, "{sizes:?}");
    assert_eq!(
        open.text(),
        ROW.replace("[1, 1]", &format!("[{}, {}]", sizes[0], sizes[1]))
    );
    assert_eq!(open.error(), None);
}

#[gpui_kit::test]
fn a_saved_divider_is_where_it_was_when_the_layout_is_opened_again(app: &TestAppContext) {
    let mut first = open(app, ROW);
    drag_divider(&mut first, 300.0);
    let sizes = first.sizes();

    let again = open(app, &first.text());

    assert_eq!(again.sizes(), sizes);
}

#[gpui_kit::test]
fn a_divider_keeps_its_place_through_a_change_and_follows_sizes_changed_in_the_file(
    app: &TestAppContext,
) {
    let mut open = open(app, ROW);
    drag_divider(&mut open, 300.0);
    let dragged = open.sizes();

    open.change(|file| {
        file["root"]["children"][0]["settings"]["format"] = "{album}".into();
    });
    assert_eq!(open.sizes(), dragged);

    open.change(|file| {
        resize(
            file,
            &[],
            &[NonZeroU32::MIN, NonZeroU32::new(2).expect("two")],
        );
    });
    let sizes = open.sizes();
    assert!(sizes[0].abs_diff(300) < 2, "{sizes:?}");
}

pub(super) const PANELS: &str = r#"
[window]
width = 900
height = 600

[root]
kind = "split"
axis = "row"
sizes = [1, 1, 1]
children = [
    { kind = "widget", widget = "search" },
    { kind = "widget", widget = "filter", settings = { key = "{genre}" } },
    { kind = "tabs", titles = ["One", "Two"], children = [
        { kind = "widget", widget = "text", settings = { format = "{title}" } },
        { kind = "widget", widget = "text", settings = { format = "{artist}" } },
    ] },
]
"#;

#[gpui_kit::test]
fn a_widget_that_did_not_change_keeps_its_view_and_what_was_in_it(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    let before = open.views();
    let search: Entity<Search> = open.view(0);
    let input = search.read_with(open.cx, |search, _| search.input.clone());
    open.cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_value("love", window, cx));
    });
    open.shell.update(open.cx, |shell, _| {
        shell.pages.insert(vec![2], 1);
    });
    redraw(open.cx);

    open.change(|file| {
        file["root"]["children"][1]["settings"]["key"] = "{album}".into();
    });

    let after = open.views();
    assert_eq!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    assert_eq!(after[2..], before[2..]);
    assert_eq!(
        input.read_with(open.cx, |input, _| input.value().to_string()),
        "love"
    );
    assert_eq!(
        open.shell
            .read_with(open.cx, |shell, _| shell.pages.get([2].as_slice()).copied()),
        Some(1)
    );
}

#[gpui_kit::test]
fn removing_a_filter_that_had_chosen_brings_the_playlist_view_back(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    let filter = open.views()[1];
    let genre = Fallbacks::default();
    let query = Query::parse("genre:pop", &genre).expect("a query");
    open.rig.browse.update(open.cx, |browse, cx| {
        browse.set(Part::Filter(filter), Some(query), cx);
    });
    redraw(open.cx);
    assert_eq!(
        open.rig.viewed.read_with(open.cx, |viewed, _| *viewed),
        Viewed::Selection
    );

    open.change(|file| {
        let root = &mut file["root"];
        root["children"].as_array_mut().expect("panes").remove(1);
        root["sizes"].as_array_mut().expect("sizes").remove(1);
    });

    assert_eq!(
        open.rig.viewed.read_with(open.cx, |viewed, _| *viewed),
        Viewed::default()
    );
    assert!(
        open.rig
            .browse
            .read_with(open.cx, |browse, _| browse.chosen().is_none())
    );
}

#[gpui_kit::test]
fn focus_goes_to_the_window_when_what_had_it_is_gone(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    let search: Entity<Search> = open.view(0);
    open.cx.update(|window, cx| {
        search.update(cx, |search, cx| {
            search.input.update(cx, |input, cx| input.focus(window, cx));
        });
    });
    redraw(open.cx);
    let shell = open.shell.clone();
    assert!(
        !open
            .cx
            .update(|window, cx| shell.read(cx).focus.is_focused(window))
    );
    drop(search);

    open.change(|file| {
        file["root"]["children"][0] = toml::Value::Table(
            toml::from_str("kind = \"widget\"\nwidget = \"cover\"").expect("a widget"),
        );
    });

    let shell = open.shell.clone();
    assert!(
        open.cx
            .update(|window, cx| shell.read(cx).focus.is_focused(window))
    );
}

#[gpui_kit::test]
fn the_window_takes_the_title_and_size_of_the_layout_it_shows(app: &TestAppContext) {
    let mut open = open(app, ROW);

    open.change(|file| {
        file["window"]["width"] = 700.into();
        file["window"]
            .as_table_mut()
            .expect("a table")
            .insert("title".to_owned(), "now {title}".into());
    });

    // The test platform takes the size without telling the window to draw at it.
    assert_eq!(
        open.cx.update(|window, _| window.bounds().size.width),
        px(700.0)
    );
    assert_eq!(open.cx.window_title().as_deref(), Some("aeri"));
}

#[gpui_kit::test]
fn a_change_after_an_outside_change_is_refused_and_the_file_is_shown(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();
    let outside = ROW.replace("{artist}", "{album}");
    open.write(&outside);

    drag_divider(&mut open, 300.0);

    assert_eq!(open.text(), outside);
    let after = open.views();
    assert_eq!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    let sizes = open.sizes();
    assert!(
        sizes[0].abs_diff(450) < 8,
        "the drag is not kept: {sizes:?}"
    );
    let error = open.error().expect("it says so");
    assert!(error.contains("changed outside aeri"), "{error}");

    // The next one is made to what is on screen.
    drag_divider(&mut open, 300.0);
    assert_ne!(open.text(), outside);
}

#[gpui_kit::test]
fn an_outside_change_that_cannot_be_used_leaves_the_window_and_names_the_line(
    app: &TestAppContext,
) {
    let mut open = open(app, ROW);
    let before = open.views();
    let outside = ROW.replace(
        "widget = \"text\", settings = { format = \"{artist}\" }",
        "widget = \"nothing\"",
    );
    open.write(&outside);

    drag_divider(&mut open, 300.0);

    assert_eq!(open.text(), outside);
    assert_eq!(open.views(), before);
    let error = open.error().expect("it says so");
    assert!(error.contains("line 13"), "{error}");
}

#[gpui_kit::test]
fn a_change_the_layout_would_not_load_with_is_not_saved_and_says_why(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let before = open.views();

    open.change(|file| drop(file.remove("root")));

    assert_eq!(open.text(), ROW);
    assert_eq!(open.views(), before);
    let error = open.error().expect("it says so");
    assert!(error.contains("not saved"), "{error}");
}

#[gpui_kit::test]
fn a_saved_change_takes_back_the_error_of_one_that_was_not(app: &TestAppContext) {
    let mut open = open(app, ROW);
    open.change(|file| drop(file.remove("root")));
    assert!(open.error().is_some());

    drag_divider(&mut open, 300.0);

    assert_ne!(open.text(), ROW);
    assert_eq!(open.error(), None);
}

#[gpui_kit::test]
fn a_saved_change_leaves_the_error_of_a_command(app: &TestAppContext) {
    let mut open = open(app, ROW);
    // Said after a save had failed, so that there is an error of a save to take back.
    open.change(|file| drop(file.remove("root")));
    open.rig.models.error.update(open.cx, |error, cx| {
        *error = Some("no such file".into());
        cx.notify();
    });

    drag_divider(&mut open, 300.0);

    assert_ne!(open.text(), ROW);
    assert_eq!(open.error().as_deref(), Some("no such file"));
}

const TABS: &str = r#"
[root]
kind = "tabs"
titles = ["One", "Two"]
children = [
    { kind = "widget", widget = "text", settings = { format = "{title}" } },
    { kind = "widget", widget = "text", settings = { format = "{artist}" } },
]
"#;

#[gpui_kit::test]
fn space_picks_the_focused_tab_and_does_not_pause(app: &TestAppContext) {
    let open = open(app, TABS);

    // Tab reaches the tab shown, and an arrow the one beside it.
    for key in ["tab", "right"] {
        open.cx.simulate_keystrokes(key);
        redraw(open.cx);
    }
    tap(open.cx, "space");

    assert_eq!(
        open.cx.read_entity(&open.shell, |shell, _| shell
            .pages
            .get([].as_slice())
            .copied()),
        Some(1)
    );
    assert_eq!(open.rig.sent(), []);
}

/// The window as aeri first opens it, with the row of menus Linux has, and a track playing so
/// that the seekbar can be used.
fn default_window<'a>(app: &'a TestAppContext, rig: &Rig) -> &'a mut VisualTestContext {
    let loaded = load(DEFAULT_LAYOUT, REGISTRY, &Fallbacks::default()).expect("the layout loads");
    let models = rig.models.clone();
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("layout.toml");
    let file = ConfigFile::open(&path, DEFAULT_LAYOUT).expect("it is created");
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let row = AppMenuBar::new(cx);
        cx.new(|cx| Shell::new(loaded, file, &models, window, cx).with_menu_row(Some(row)))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    cx.run_until_parked();
    redraw(cx);
    cx
}

#[gpui_kit::test]
fn tab_goes_through_the_whole_window_and_space_presses_what_it_stops_at(app: &TestAppContext) {
    let rig = rig_with_library(app, seed().state, playing(10, 60), catalog());
    bind_default_keys(app);
    let models = rig.models.clone();
    app.update(|cx| {
        crate::menu::install(|_| {}, cx);
        crate::keys::handle(&models, cx);
    });

    let stops = tab_round(default_window(app, &rig));

    for (role, name) in &stops {
        assert!(!role.is_empty() && !name.is_empty(), "{stops:#?}");
    }
    let walked: Vec<String> = stops
        .iter()
        .map(|(role, name)| format!("{role} {name}"))
        .collect();
    assert_eq!(
        walked,
        [
            "Button aeri",
            "Button Layout",
            "Tab Library",
            "TreeItem Cher, 3 tracks",
            "TextInput Search the library",
            "Tab list, plays next",
            "Button Add playlist",
            "ColumnHeader #",
            "Row 1, c",
            "Button Previous",
            "Button Pause",
            "Button Stop",
            "Button Next",
            "Button In order",
            "Button ReplayGain: Album",
            "Slider Position",
            "Slider Volume",
        ]
    );

    for (at, (role, name)) in stops.iter().enumerate() {
        if !matches!(role.as_str(), "Button" | "Tab" | "MenuItem") {
            continue;
        }
        let cx = default_window(app, &rig);
        for _ in 0..=at {
            cx.simulate_keystrokes("tab");
            redraw(cx);
        }
        assert_eq!(reported_focus(&tree(cx))["label"], name.as_str());
        let before = rig.sent().len();

        tap(cx, "space");

        let pauses = rig.sent()[before..]
            .iter()
            .filter(|command| matches!(command, Command::TogglePause))
            .count();
        // Pressing the pause button pauses, and so does Space in the playlist tabs, a list.
        let expected = matches!(name.as_str(), "Pause" | "list, plays next");
        assert_eq!(pauses, usize::from(expected), "{role} {name}");
    }
}

#[gpui_kit::test]
fn a_stack_stays_on_its_page_when_the_widget_shown_there_changes(app: &TestAppContext) {
    let mut open = open(app, TABS);
    open.shell.update(open.cx, |shell, _| {
        shell.pages.insert(Vec::new(), 1);
    });
    redraw(open.cx);

    open.change(|file| {
        file["root"]["children"][1]["settings"]["format"] = "{album}".into();
    });

    assert_eq!(
        open.cx.read_entity(&open.shell, |shell, _| shell
            .pages
            .get([].as_slice())
            .copied()),
        Some(1)
    );
}

#[test]
fn each_place_in_the_tree_names_its_own_element() {
    assert_eq!(element_id(&[]), "root");
    assert_eq!(element_id(&[1, 0]), "root/1/0");
}

#[gpui_kit::test]
fn a_split_keeps_its_dividers_while_they_say_what_the_file_says(app: &TestAppContext) {
    let mut open = open(app, ROW);
    let dividers = |open: &Open| {
        open.shell.read_with(open.cx, |shell, _| {
            let BuiltNode::Split { dividers, .. } = &shell.root else {
                panic!("the root is a split");
            };
            dividers.entity_id()
        })
    };
    let first = dividers(&open);

    // The weights in the file did not change.
    open.change(|file| {
        file["window"]["height"] = 500.into();
    });
    assert_eq!(dividers(&open), first);

    // They did, to where the dividers had been dragged.
    drag_divider(&mut open, 300.0);
    assert_eq!(dividers(&open), first);
}

#[gpui_kit::test]
fn a_stack_that_moves_to_another_place_stays_on_its_page(app: &TestAppContext) {
    let mut open = open(app, PANELS);
    open.shell.update(open.cx, |shell, _| {
        shell.pages.insert(vec![2], 1);
    });
    redraw(open.cx);

    open.change(|file| {
        let stack = file["root"]["children"][2].clone();
        file.insert("root".to_owned(), stack);
    });

    assert_eq!(
        open.cx.read_entity(&open.shell, |shell, _| shell
            .pages
            .get([].as_slice())
            .copied()),
        Some(1)
    );
}

#[gpui_kit::test]
fn a_change_asked_for_before_an_outside_change_was_found_is_dropped(app: &TestAppContext) {
    let open = open(app, ROW);
    let outside = ROW.replace("{artist}", "{album}");
    open.write(&outside);

    open.shell.read_with(open.cx, |shell, _| {
        for format in ["{date}", "{genre}"] {
            shell.change(Box::new(move |file| {
                file["root"]["children"][0]["settings"]["format"] = format.into();
                Edit::default()
            }));
        }
    });
    redraw(open.cx);
    redraw(open.cx);

    assert_eq!(open.text(), outside);
}

/// Checks that the divider of [`ROW`], let go at 300, is what the file holds.
fn saved_at_300(open: &Open) {
    let saved: toml::Table = toml::from_str(&open.text()).expect("a layout");
    let sizes = saved["root"]["sizes"].as_array().expect("sizes");
    let first = sizes[0].as_integer().expect("a size");
    assert!(first.abs_diff(300) < 8, "{}", open.text());
}

#[gpui_kit::test]
fn a_divider_let_go_just_before_quitting_is_saved(app: &TestAppContext) {
    let mut open = open(app, ROW);

    drag_divider_and_let_go(&mut open, 300.0);
    assert_eq!(open.text(), ROW, "not written yet");
    app.quit();

    saved_at_300(&open);
}

#[gpui_kit::test]
fn a_divider_let_go_just_before_the_window_closes_is_saved(app: &TestAppContext) {
    let mut open = open(app, ROW);

    drag_divider_and_let_go(&mut open, 300.0);
    open.cx.update(|window, _| window.remove_window());
    // As closing the last window does.
    app.quit();

    saved_at_300(&open);
}

#[gpui_kit::test]
fn a_change_waiting_behind_another_is_saved_when_aeri_quits(app: &TestAppContext) {
    let open = open(app, ROW);

    open.shell.read_with(open.cx, |shell, _| {
        for (pane, format) in [(0, "{date}"), (1, "{genre}")] {
            shell.change(Box::new(move |file| {
                file["root"]["children"][pane]["settings"]["format"] = format.into();
                Edit::default()
            }));
        }
    });
    app.quit();

    let text = open.text();
    assert_eq!(
        text,
        ROW.replace("{title}", "{date}")
            .replace("{artist}", "{genre}")
    );
}
