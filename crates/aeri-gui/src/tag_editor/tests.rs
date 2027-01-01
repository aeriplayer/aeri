//! The tag editor in a headless window: keys and clicks in, the dialog's text and edits out.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::{FieldName, PlaybackState, Source, Track};
use aeri_layout::path_query;
use aeri_player::{ApplyReport, CheckReport, FieldState, TagEdits, TagSelection};
use aeri_script::{Fallbacks, Key};
use gpui_kit::component::WindowExt;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Entity, Focusable as _, KeyBinding, Modifiers, MouseButton, Pixels, Point,
    TestAppContext, VisualTestContext, WindowOptions, point, px,
};

use super::{TagEditor, one_line, title};
use crate::browse::Part;
use crate::commands::{Commands, Review};
use crate::models::Viewed;
use crate::testing::{
    Library, Rig, Rooted, bind_default_keys, click, hold_enter, key_down, key_up, labels, of_role,
    press, redraw, release_enter, rig_with_library, seed, tab_round, tap, track, tree,
};
use crate::widget::Widget as _;
use crate::widgets::playlist::PlaylistView;

const SETTINGS: &str = r#"columns = [{ title = "Title", format = "{title}" }]"#;

const ROW: f32 = 22.0;

const NOTE: &str = "has line breaks: change it with aeri tag";

/// The middle of the row of the entry at `position`, under the column headers.
fn row(position: u8) -> Point<Pixels> {
    point(px(100.0), px(ROW * (f32::from(position) + 1.5)))
}

/// What [`seed`]'s playlist holds, as the library would have read it.
fn read() -> Vec<Arc<Track>> {
    vec![
        track("c", "A", "1"),
        track("a", "A", "2"),
        track("b", "A", "3"),
        track("e", "B", "1"),
        track("d", "B", "2"),
    ]
}

fn tagged(file: &str, tags: &[(&str, &str)]) -> Arc<Track> {
    let mut track = Track::new(Source::File(file.into()));
    track.tags = tags
        .iter()
        .map(|&(name, value)| (name.into(), Arc::from(value)))
        .collect();
    Arc::new(track)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui_kit::Action)]
#[action(namespace = tag_editor_tests)]
struct TakeEscape;

/// The playlist view in a window with a root, which a dialog needs.
fn harness(app: &TestAppContext, library: Vec<Arc<Track>>) -> (Rig, &mut VisualTestContext) {
    let rig = rig_with_library(app, seed().state, PlaybackState::Stopped, library);
    window_over(app, rig)
}

/// [`harness`] over [`read`], whose player answers a check with `check` and an apply with
/// `apply`, and what it was asked.
fn reviewing(
    app: &TestAppContext,
    check: CheckReport,
    apply: Option<ApplyReport>,
) -> (Rc<RefCell<Vec<Review>>>, &mut VisualTestContext) {
    let (_rig, calls, cx) = reviewing_over(app, check, apply);
    (calls, cx)
}

/// [`reviewing`], with the rig, which records what the playlist is told to do.
fn reviewing_over(
    app: &TestAppContext,
    check: CheckReport,
    apply: Option<ApplyReport>,
) -> (Rig, Rc<RefCell<Vec<Review>>>, &mut VisualTestContext) {
    let mut rig = rig_with_library(app, seed().state, PlaybackState::Stopped, read());
    let calls = Rc::default();
    let commands: Commands = rig.models.commands;
    rig.models.commands = commands.reviewing(Some(Ok(check)), apply.map(Ok), Rc::clone(&calls));
    let (rig, cx) = window_over(app, rig);
    (rig, calls, cx)
}

fn window_over(app: &TestAppContext, rig: Rig) -> (Rig, &mut VisualTestContext) {
    bind_default_keys(app);
    let table: toml::Table = SETTINGS.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = rig.models.clone();
    app.update(|cx| {
        cx.observe_new::<TagEditor>(|_, _, cx| EDITOR.set(Some(cx.entity())))
            .detach();
    });
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| PlaylistView::new(settings, &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    (rig, cx)
}

thread_local! {
    /// The editor of the dialog opened last. Each test runs on a thread of its own.
    static EDITOR: RefCell<Option<Entity<TagEditor>>> = const { RefCell::new(None) };
}

fn editor() -> Entity<TagEditor> {
    EDITOR
        .with_borrow(Clone::clone)
        .expect("the dialog has been opened")
}

/// Selects the rows from `first` to `last`, which also focuses the list.
fn select(cx: &mut VisualTestContext, first: u8, last: u8) {
    click(cx, row(first));
    let shift = Modifiers {
        shift: true,
        ..Modifiers::none()
    };
    press(cx, row(last), shift, 1);
}

fn key(cx: &mut VisualTestContext, key: &str) {
    cx.simulate_keystrokes(&crate::keys::spelled(key));
    redraw(cx);
}

fn dialog_is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

/// [`labels`], with what each text area shows after its field's name: its lines, or else its
/// placeholder.
fn drawn(cx: &mut VisualTestContext) -> Vec<String> {
    let mut texts = labels(cx);
    let areas = cx.read_entity(&editor(), |editor, cx| {
        editor
            .rows
            .iter()
            .map(|row| {
                let area = row.area.as_ref().filter(|_| !row.removed)?;
                let area = area.state.read(cx);
                let value = area.value();
                let shown = if value.is_empty() {
                    area.presentation().placeholder().clone()
                } else {
                    value
                };
                let lines: Vec<String> = shown.lines().map(str::to_owned).collect();
                Some((one_line(row.name.as_str()), lines))
            })
            .collect::<Vec<_>>()
    });
    let mut from = 0;
    for (name, lines) in areas.into_iter().flatten() {
        let Some(at) = texts[from..].iter().position(|text| *text == name) else {
            continue;
        };
        from += at + 1;
        texts.splice(from..from, lines);
    }
    texts
}

/// The text drawn between the name of one field and the name of the next.
fn values_of(texts: &[String], field: &str, next: &str) -> Vec<String> {
    let at = |name: &str| {
        texts
            .iter()
            .position(|text| text == name)
            .unwrap_or_else(|| panic!("`{name}` is not drawn: {texts:?}"))
    };
    texts[at(field) + 1..at(next)].to_vec()
}

fn right_click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
}

fn choose_edit_tags(cx: &mut VisualTestContext) {
    let item = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("Edit tags…").bounds().center()
    });
    click(cx, item);
    redraw(cx);
}

#[gpui_kit::test]
fn the_key_opens_the_editor_on_the_selected_tracks(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    select(cx, 0, 1);

    key(cx, "secondary-i");

    assert!(dialog_is_open(cx));
    let texts = drawn(cx);
    assert_eq!(texts[0], "Edit tags of 2 tracks");
    assert_eq!(rig.sent(), []);
}

#[gpui_kit::test]
fn the_key_does_nothing_with_nothing_selected(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    click(cx, row(0));
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    press(cx, row(0), secondary, 1);
    rig.models
        .error
        .update(cx, |error, _| *error = Some("earlier".into()));

    key(cx, "secondary-i");

    assert!(!dialog_is_open(cx));
    let error = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(error.as_deref(), Some("earlier"));
}

#[gpui_kit::test]
fn each_field_shows_the_shared_value_or_that_the_tracks_differ(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    select(cx, 0, 1);

    key(cx, "secondary-i");

    assert_eq!(
        drawn(cx),
        [
            "Edit tags of 2 tracks",
            "TITLE",
            "mixed",
            "ARTIST",
            "ALBUM",
            "A",
            "ALBUMARTIST",
            "DATE",
            "GENRE",
            "TRACKNUMBER",
            "mixed",
            "TOTALTRACKS",
            "DISCNUMBER",
            "TOTALDISCS",
            "DISCSUBTITLE",
            "COMPOSER",
            "PERFORMER",
            "COMMENT",
        ]
    );
}

#[gpui_kit::test]
fn each_value_is_one_line_whatever_it_holds(app: &TestAppContext) {
    let mut library = read();
    library[0] = tagged(
        "c.flac",
        &[("ARTIST", "Ann"), ("ARTIST", "Bo\nCo"), ("X\tY", "z")],
    );
    let (_rig, cx) = harness(app, library);
    select(cx, 0, 0);

    key(cx, "secondary-i");

    let texts = drawn(cx);
    assert_eq!(texts[0], "Edit tags of 1 track");
    assert_eq!(
        values_of(&texts, "ARTIST", "ALBUM"),
        ["Ann", r"Bo\nCo", NOTE]
    );
    assert!(texts.contains(&r"X\tY".to_owned()), "{texts:?}");
    let [first, second] = ["Ann", r"Bo\nCo"].map(|value| {
        cx.update(|window, _| {
            gpui_kit::base::test_support::texts(window)
                .iter()
                .find(|text| text.text() == value)
                .expect("it is drawn")
                .bounds()
        })
    });
    assert!(first.bottom() <= second.top(), "{first:?} {second:?}");
}

/// How far below the label `first` the label `second` is drawn.
fn apart(cx: &mut VisualTestContext, first: &str, second: &str) -> Pixels {
    cx.update(|window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let top = |name: &str| {
            texts
                .iter()
                .find(|text| text.text() == name)
                .expect("it is drawn")
                .bounds()
                .top()
        };
        top(second) - top(first)
    })
}

#[gpui_kit::test]
fn a_value_longer_than_the_dialog_is_wide_stays_on_one_line(app: &TestAppContext) {
    let long = "word ".repeat(200);
    let mut library = read();
    library[0] = tagged("c.flac", &[("ARTIST", &long), ("ALBUM", "A")]);
    let (_rig, cx) = harness(app, library);
    select(cx, 0, 0);

    key(cx, "secondary-i");
    redraw(cx);

    assert!(drawn(cx).contains(&long));
    assert_eq!(
        apart(cx, "ARTIST", "ALBUM"),
        apart(cx, "ALBUM", "ALBUMARTIST")
    );
}

#[gpui_kit::test]
fn each_of_a_fields_values_has_a_line(app: &TestAppContext) {
    let mut library = read();
    library[0] = tagged(
        "c.flac",
        &[("ARTIST", "Ann"), ("ARTIST", "Bo"), ("ALBUM", "A")],
    );
    let (_rig, cx) = harness(app, library);
    select(cx, 0, 0);

    key(cx, "secondary-i");
    redraw(cx);

    assert!(apart(cx, "ARTIST", "ALBUM") > apart(cx, "ALBUM", "ALBUMARTIST"));
}

#[gpui_kit::test]
fn the_tags_on_show_come_from_the_library_not_from_the_entry(app: &TestAppContext) {
    let mut library = read();
    library[0] = tagged("c.flac", &[("TITLE", "read again since")]);
    let (_rig, cx) = harness(app, library);
    select(cx, 0, 0);

    key(cx, "secondary-i");

    assert_eq!(
        values_of(&drawn(cx), "TITLE", "ARTIST"),
        ["read again since"]
    );
}

#[gpui_kit::test]
fn a_file_the_library_lacks_is_named_and_nothing_opens(app: &TestAppContext) {
    let (rig, cx) = harness(app, vec![track("c", "A", "1")]);
    select(cx, 0, 1);

    key(cx, "secondary-i");

    assert!(!dialog_is_open(cx));
    let error = cx
        .read_entity(&rig.models.error, |error, _| error.clone())
        .expect("an error");
    assert!(error.contains("a.flac"), "{error}");
    assert!(!error.contains("c.flac"), "{error}");

    click(cx, row(0));
    key(cx, "secondary-i");

    assert!(dialog_is_open(cx));
    let error = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(error, None);
}

#[gpui_kit::test]
fn the_menu_on_a_row_outside_the_selection_edits_that_row_alone(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    select(cx, 0, 1);

    right_click(cx, row(2));
    choose_edit_tags(cx);

    let texts = drawn(cx);
    assert_eq!(texts[0], "Edit tags of 1 track");
    assert_eq!(values_of(&texts, "TITLE", "ARTIST"), ["b"]);
}

#[gpui_kit::test]
fn the_menu_on_a_selected_row_edits_the_whole_selection(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    select(cx, 0, 1);

    right_click(cx, row(1));
    choose_edit_tags(cx);

    assert_eq!(drawn(cx)[0], "Edit tags of 2 tracks");
}

#[gpui_kit::test]
fn a_right_click_focuses_the_list_so_its_keys_act_on_that_row(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());

    right_click(cx, row(2));
    key(cx, "escape");
    key(cx, "secondary-i");

    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), ["b"]);
}

#[gpui_kit::test]
fn space_enter_and_a_click_beside_the_dialog_neither_play_nor_close_it(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    select(cx, 0, 0);
    key(cx, "secondary-i");

    key(cx, "space");
    key(cx, "enter");
    click(cx, point(px(5.0), px(300.0)));
    redraw(cx);
    key(cx, "space");

    assert_eq!(rig.sent(), []);
    assert!(dialog_is_open(cx));
}

#[gpui_kit::test]
fn escape_closes_the_dialog_and_gives_the_playlist_its_focus_back(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    select(cx, 0, 0);
    key(cx, "secondary-i");

    key(cx, "escape");

    assert!(!dialog_is_open(cx));
    key(cx, "enter");
    assert_eq!(rig.sent().len(), 1, "enter plays the row again");
}

#[gpui_kit::test]
fn the_close_button_closes_the_dialog(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    select(cx, 0, 0);
    key(cx, "secondary-i");

    let close = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("close-tag-editor").bounds().center()
    });
    click(cx, close);
    redraw(cx);

    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn the_editor_opens_on_what_the_browser_chose(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    let album = path_query(
        &[Key::parse("album", &Fallbacks::default()).expect("a key")],
        &["B".into()],
    );
    rig.browse.update(cx, |browse, cx| {
        browse.set(Part::Tree, album, cx);
    });
    rig.viewed.update(cx, |viewed, cx| {
        *viewed = Viewed::Selection;
        cx.notify();
    });
    redraw(cx);
    select(cx, 0, 1);

    key(cx, "secondary-i");

    let texts = drawn(cx);
    assert_eq!(texts[0], "Edit tags of 2 tracks");
    assert_eq!(values_of(&texts, "ALBUM", "ALBUMARTIST"), ["B"]);
}

/// Opens the editor on the rows from `first` to `last`.
fn open_on(cx: &mut VisualTestContext, first: u8, last: u8) {
    select(cx, first, last);
    key(cx, "secondary-i");
}

fn type_text(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    redraw(cx);
}

fn edits(cx: &VisualTestContext) -> TagEdits {
    cx.read_entity(&editor(), |editor, _| editor.edits.clone())
}

fn set(field: &str, value: &str) -> TagEdits {
    let mut edits = TagEdits::default();
    edits.set(field.into(), vec![value.into()]);
    edits
}

fn removed(field: &str) -> TagEdits {
    let mut edits = TagEdits::default();
    edits.remove(field.into());
    edits
}

fn row_of(cx: &VisualTestContext, field: &str) -> Option<usize> {
    let field = FieldName::from(field);
    cx.read_entity(&editor(), |editor, _| {
        editor.rows.iter().position(|row| row.name == field)
    })
}

/// The value in the text area of `field`.
fn value(cx: &VisualTestContext, field: &str) -> String {
    let at = row_of(cx, field).expect("a row");
    cx.read_entity(&editor(), |editor, cx| {
        let area = editor.rows[at].area.as_ref().expect("a text area");
        area.state.read(cx).value().to_string()
    })
}

/// Whether the text area of `field` has the focus.
fn has_focus(cx: &mut VisualTestContext, field: &str) -> bool {
    let at = row_of(cx, field).expect("a row");
    let editor = editor();
    cx.update(|window, cx| {
        let area = editor.read(cx).rows[at].area.as_ref().expect("a text area");
        area.state.focus_handle(cx).is_focused(window)
    })
}

fn click_id(cx: &mut VisualTestContext, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    });
    click(cx, at);
    redraw(cx);
}

/// The label of the button on the row of `field`, if it has one.
fn button(cx: &mut VisualTestContext, field: &str) -> Option<String> {
    let at = row_of(cx, field).expect("a row");
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(("field-action", at))
            .map(|button| button.label().expect("a label").to_string())
    })
}

fn click_button(cx: &mut VisualTestContext, field: &str) {
    let at = row_of(cx, field).expect("a row");
    click_id(cx, ("field-action", at));
}

fn name_new_field(cx: &mut VisualTestContext, name: &str) {
    let editor = editor();
    cx.update(|window, cx| {
        let input = editor.read(cx).new_field.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    });
    redraw(cx);
    type_text(cx, name);
}

fn footer_says(cx: &mut VisualTestContext) -> Option<String> {
    labels(cx)
        .into_iter()
        .find(|text| text.starts_with("Edited: "))
}

#[gpui_kit::test]
fn typing_into_a_mixed_field_sets_it_and_the_footer_names_it(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    open_on(cx, 0, 1);
    assert_eq!(footer_says(cx), None);

    type_text(cx, "X");

    assert_eq!(edits(cx), set("TITLE", "X"));
    assert_eq!(footer_says(cx).as_deref(), Some("Edited: TITLE"));
    assert_eq!(rig.sent(), []);
}

#[gpui_kit::test]
fn a_field_typed_back_as_it_was_has_no_edit(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);

    type_text(cx, "x");
    assert_eq!(edits(cx), set("TITLE", "xc"));
    key(cx, "backspace");

    assert_eq!(value(cx, "TITLE"), "c");
    assert_eq!(edits(cx), TagEdits::default());
    assert_eq!(footer_says(cx), None);
}

#[gpui_kit::test]
fn a_mixed_field_emptied_again_has_no_edit(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 1);

    type_text(cx, "X");
    key(cx, "backspace");

    assert_eq!(edits(cx), TagEdits::default());
}

#[gpui_kit::test]
fn emptying_a_field_removes_it_and_keeps_its_text_area(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);

    key(cx, "secondary-a");
    key(cx, "backspace");

    assert_eq!(edits(cx), removed("TITLE"));
    assert!(!labels(cx).contains(&"removed".to_owned()));
    assert_eq!(value(cx, "TITLE"), "");
}

#[gpui_kit::test]
fn remove_then_undo_leaves_a_field_as_it_was(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    assert_eq!(button(cx, "TITLE").as_deref(), Some("Remove TITLE"));

    click_button(cx, "TITLE");

    assert_eq!(edits(cx), removed("TITLE"));
    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), ["removed"]);
    assert_eq!(button(cx, "TITLE").as_deref(), Some("Undo TITLE"));

    click_button(cx, "TITLE");

    assert_eq!(edits(cx), TagEdits::default());
    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), ["c"]);
}

#[gpui_kit::test]
fn remove_then_undo_leaves_a_mixed_field_as_it_was(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 1);

    click_button(cx, "TITLE");

    assert_eq!(edits(cx), removed("TITLE"));
    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), ["removed"]);

    click_button(cx, "TITLE");

    assert_eq!(edits(cx), TagEdits::default());
    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), ["mixed"]);
}

#[gpui_kit::test]
fn undo_puts_the_first_text_back(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    type_text(cx, "x");

    click_button(cx, "TITLE");

    assert_eq!(value(cx, "TITLE"), "c");
    assert_eq!(edits(cx), TagEdits::default());
    assert!(has_focus(cx, "TITLE"));
}

#[gpui_kit::test]
fn a_field_no_file_has_has_no_button(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);

    assert_eq!(button(cx, "ARTIST"), None);
}

#[gpui_kit::test]
fn a_field_with_line_breaks_has_no_text_area_but_can_be_removed(app: &TestAppContext) {
    let mut library = read();
    library[0] = tagged("c.flac", &[("TITLE", "a\nb")]);
    let (rig, cx) = harness(app, library);
    open_on(cx, 0, 0);

    let title = row_of(cx, "TITLE").expect("a row");
    assert!(cx.read_entity(&editor(), |editor, _| editor.rows[title].area.is_none()));
    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), [r"a\nb", NOTE]);
    assert!(has_focus(cx, "ARTIST"), "the first text area there is");

    click_button(cx, "TITLE");

    assert_eq!(edits(cx), removed("TITLE"));
    assert_eq!(values_of(&drawn(cx), "TITLE", "ARTIST"), ["removed"]);
    assert_eq!(rig.sent(), []);

    click_button(cx, "TITLE");
    key(cx, "escape");

    assert!(!dialog_is_open(cx), "the dialog still has the focus");
}

#[gpui_kit::test]
fn escape_and_space_still_work_once_the_focused_field_is_removed(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    click_button(cx, "TITLE");

    key(cx, "space");
    assert_eq!(rig.sent(), []);
    key(cx, "escape");

    assert!(!dialog_is_open(cx));
}

/// Presses Tab until the button `id` has the focus.
fn tab_to(cx: &mut VisualTestContext, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    for _ in 0..60 {
        let focused = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id.clone()).focused()
        });
        if focused == Some(true) {
            return;
        }
        key(cx, "tab");
    }
    panic!("Tab never reaches {id:?}");
}

#[gpui_kit::test]
fn enter_on_a_fields_button_removes_the_field_and_enter_again_undoes(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    let title = row_of(cx, "TITLE").expect("a row");
    tab_to(cx, ("field-action", title));

    tap(cx, "enter");

    assert_eq!(edits(cx), removed("TITLE"));

    tap(cx, "enter");

    assert_eq!(edits(cx), TagEdits::default());
    assert_eq!(value(cx, "TITLE"), "c");
    assert!(has_focus(cx, "TITLE"));
}

#[gpui_kit::test]
fn enter_on_the_add_button_adds_the_named_field(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    name_new_field(cx, "mood");
    tab_to(cx, "add-field");

    tap(cx, "enter");

    assert!(has_focus(cx, "MOOD"));
}

#[gpui_kit::test]
fn enter_on_the_close_button_closes_the_dialog(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    tab_to(cx, "close-tag-editor");

    tap(cx, "enter");

    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn enter_on_the_save_button_opens_the_preview(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    tab_to(cx, "save-tags");

    tap(cx, "enter");

    assert!(previewing(cx));
    assert_eq!(calls.borrow().len(), 1, "the check alone");
}

#[gpui_kit::test]
fn enter_in_a_text_area_adds_a_line(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);

    key(cx, "end");
    tap(cx, "enter");
    type_text(cx, "d");

    assert!(dialog_is_open(cx));
    assert_eq!(value(cx, "TITLE"), "c\nd");
}

#[gpui_kit::test]
fn a_held_enter_on_save_opens_the_preview_on_release_and_writes_nothing(app: &TestAppContext) {
    let (_library, check, apply) = reports(false);
    let (calls, cx) = reviewing(app, check, Some(apply));
    open_on(cx, 0, 0);
    type_text(cx, "x");
    tab_to(cx, "save-tags");

    hold_enter(cx);

    assert!(!previewing(cx));

    release_enter(cx);

    assert!(previewing(cx));
    assert!(
        matches!(calls.borrow().as_slice(), [Review::Check(_)]),
        "the check alone"
    );
}

#[gpui_kit::test]
fn a_held_enter_on_remove_removes_the_field_once_and_adds_no_line(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    let title = row_of(cx, "TITLE").expect("a row");
    tab_to(cx, ("field-action", title));

    hold_enter(cx);
    release_enter(cx);

    assert_eq!(edits(cx), removed("TITLE"));
    assert_eq!(value(cx, "TITLE"), "c");
}

#[gpui_kit::test]
fn enter_in_the_box_adds_a_field_at_the_end_and_focuses_it(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    let rows = cx.read_entity(&editor(), |editor, _| editor.rows.len());

    name_new_field(cx, "  mood ");
    key(cx, "enter");

    assert_eq!(row_of(cx, "MOOD"), Some(rows));
    assert!(has_focus(cx, "MOOD"));
    assert_eq!(edits(cx), TagEdits::default());
    let left = cx.read_entity(&editor(), |editor, cx| editor.new_field.read(cx).value());
    assert_eq!(left, "");

    type_text(cx, "calm");

    assert_eq!(edits(cx), set("MOOD", "calm"));
    assert_eq!(button(cx, "MOOD").as_deref(), Some("Undo MOOD"));
}

#[gpui_kit::test]
fn the_add_button_adds_a_field(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    name_new_field(cx, "mood");

    click_id(cx, "add-field");

    assert!(row_of(cx, "MOOD").is_some());
}

#[gpui_kit::test]
fn a_name_with_a_row_focuses_it_and_no_name_does_nothing(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    let rows = cx.read_entity(&editor(), |editor, _| editor.rows.len());

    name_new_field(cx, "   ");
    key(cx, "enter");
    assert_eq!(
        cx.read_entity(&editor(), |editor, _| editor.rows.len()),
        rows
    );

    name_new_field(cx, "album");
    key(cx, "enter");

    assert_eq!(
        cx.read_entity(&editor(), |editor, _| editor.rows.len()),
        rows
    );
    assert!(has_focus(cx, "ALBUM"));
}

#[gpui_kit::test]
fn the_first_field_has_the_focus_and_a_redraw_does_not_take_it_back(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);
    assert!(has_focus(cx, "TITLE"));

    // Past the button of the first row, to the next text area.
    key(cx, "tab");
    key(cx, "tab");
    type_text(cx, "Ann");

    assert_eq!(edits(cx), set("ARTIST", "Ann"));
}

#[gpui_kit::test]
fn the_library_changing_changes_nothing_in_the_dialog(app: &TestAppContext) {
    let (rig, cx) = harness(app, read());
    open_on(cx, 0, 0);

    rig.library.update(cx, |library, cx| {
        *library = Arc::new(crate::testing::snapshot(vec![tagged(
            "c.flac",
            &[("TITLE", "read again since")],
        )]));
        cx.notify();
    });
    redraw(cx);

    assert_eq!(value(cx, "TITLE"), "c");
    let state = cx.read_entity(&editor(), |editor, _| editor.rows[0].state.clone());
    assert_eq!(state, FieldState::Same(["c".into()].into()));
}

#[test]
fn the_title_counts_the_tracks() {
    assert_eq!(title(1), "Edit tags of 1 track");
    assert_eq!(title(12), "Edit tags of 12 tracks");
}

#[test]
fn only_what_would_break_or_hide_a_line_is_escaped() {
    assert_eq!(
        one_line("a\nb\r\tc\u{85}\u{0}\u{2028}\u{2029}"),
        r"a\nb\r\tc\u{85}\0\u{2028}\u{2029}"
    );
    assert_eq!(one_line(r#"AC\DC 'n' "é" 日本"#), r#"AC\DC 'n' "é" 日本"#);
}

#[test]
fn no_character_leaves_a_control_or_a_line_break_on_the_line() {
    let every: String = ('\0'..=char::MAX).collect();

    let line = one_line(&every);

    assert!(
        !line
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    );
}

/// The reports of checking and writing one file of a real library, read-only or not.
fn reports(read_only: bool) -> (Library, CheckReport, ApplyReport) {
    let library = Library::new(&[("a.flac", "cover-embedded.flac")]);
    let changes = library.retitle(&["a.flac"]);
    let check = library.check(&changes);
    if read_only {
        library.make_read_only("a.flac");
    }
    let apply = library.apply(&changes);
    (library, check, apply)
}

fn previewing(cx: &mut VisualTestContext) -> bool {
    labels(cx)
        .iter()
        .any(|text| text.starts_with("Preview changes"))
}

/// Escape held over the preview closes it and nothing else. `marked` is whether the platform
/// says that a repeat is one; X11 does not.
fn escape_held_over_the_preview(app: &TestAppContext, marked: bool) {
    let (_library, check, _) = reports(false);
    let (_calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");

    key_down(cx, "escape", false);
    key_down(cx, "escape", marked);
    key_down(cx, "escape", marked);

    assert!(!previewing(cx));
    assert!(dialog_is_open(cx), "the editor and its edits stay");
    key_up(cx, "escape");
    tap(cx, "escape");
    assert!(!dialog_is_open(cx), "a new press closes the editor");
}

#[gpui_kit::test]
fn an_escape_held_over_the_preview_leaves_the_editor_open(app: &TestAppContext) {
    escape_held_over_the_preview(app, true);
}

#[gpui_kit::test]
fn an_escape_held_over_the_preview_leaves_the_editor_open_when_repeats_are_not_marked(
    app: &TestAppContext,
) {
    escape_held_over_the_preview(app, false);
}

#[gpui_kit::test]
fn a_repeat_of_an_escape_the_editor_never_saw_go_down_leaves_it_open(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 0);

    key_down(cx, "escape", true);

    assert!(dialog_is_open(cx));
}

/// Stands for what a text box's menu does with Escape where the menu is drawn by aeri, as on
/// Linux: it takes the press before the dialog can.
#[gpui_kit::test]
fn a_repeat_of_an_escape_something_else_took_leaves_the_editor_open(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    cx.update(|_, cx| {
        cx.bind_keys([KeyBinding::new("escape", TakeEscape, Some("Input"))]);
        cx.on_action(|_: &TakeEscape, _| {});
    });
    open_on(cx, 0, 0);
    key_down(cx, "escape", false);
    cx.update(gpui_kit::Window::focus_next);
    redraw(cx);

    key_down(cx, "escape", false);

    assert!(dialog_is_open(cx), "the key has not come up since");
    key_up(cx, "escape");
    tap(cx, "escape");
    assert!(!dialog_is_open(cx), "a new press closes the editor");
}

#[gpui_kit::test]
fn save_opens_the_preview_of_the_edits_and_writes_nothing(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");

    click_id(cx, "save-tags");

    assert!(previewing(cx));
    let snapshot = crate::testing::snapshot(read());
    let planned = TagSelection::new(&snapshot, ["c.flac".into()])
        .expect("read")
        .plan(&set("TITLE", "xc"));
    assert_eq!(*calls.borrow(), [Review::Check(Arc::new(planned))]);
}

#[gpui_kit::test]
fn save_with_no_edit_closes_the_editor_and_opens_nothing(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);

    click_id(cx, "save-tags");

    assert!(!dialog_is_open(cx));
    assert_eq!(*calls.borrow(), []);
}

#[gpui_kit::test]
fn cancel_in_the_preview_goes_back_to_the_editor_and_its_edits(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (_calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");

    click_id(cx, "cancel-preview");

    assert!(dialog_is_open(cx));
    assert!(!previewing(cx));
    assert_eq!(edits(cx), set("TITLE", "xc"));
}

#[gpui_kit::test]
fn enter_on_the_previews_cancel_button_leaves_the_editor_open(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");

    for _ in 0..5 {
        let focused = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find("cancel-preview").focused()
        });
        if focused == Some(true) {
            break;
        }
        key(cx, "tab");
    }
    tap(cx, "enter");

    assert!(dialog_is_open(cx));
    assert!(!previewing(cx));
    assert_eq!(calls.borrow().len(), 1, "the check alone");
}

#[gpui_kit::test]
fn a_held_enter_on_the_previews_cancel_button_adds_no_line_behind_it(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (_calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");
    tab_to(cx, "cancel-preview");

    hold_enter(cx);
    release_enter(cx);

    assert!(!previewing(cx));
    assert_eq!(value(cx, "TITLE"), "xc");
    assert_eq!(edits(cx), set("TITLE", "xc"));
}

#[gpui_kit::test]
fn a_held_enter_on_the_previews_cancel_button_does_not_open_it_again(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    tab_to(cx, "save-tags");
    tap(cx, "enter");
    tab_to(cx, "cancel-preview");

    hold_enter(cx);
    release_enter(cx);

    assert!(!previewing(cx));
    assert!(dialog_is_open(cx));
    assert_eq!(calls.borrow().len(), 1, "the first check alone");
}

#[gpui_kit::test]
fn cancel_after_leaving_files_out_keeps_the_edits(app: &TestAppContext) {
    let library = Library::new(&[
        ("a.flac", "cover-embedded.flac"),
        ("b.mp3", "cover-embedded.mp3"),
    ]);
    let changes = library.retitle(&["a.flac", "b.mp3"]);
    library.make_read_only("a.flac");
    let (calls, cx) = reviewing(app, library.check(&changes), None);
    open_on(cx, 0, 1);
    type_text(cx, "x");
    let typed = edits(cx);
    click_id(cx, "save-tags");
    click_id(cx, "leave-out");
    assert_eq!(calls.borrow().len(), 2, "both checks");

    click_id(cx, "cancel-preview");

    assert!(!previewing(cx));
    assert!(dialog_is_open(cx));
    assert_eq!(edits(cx), typed);
}

#[gpui_kit::test]
fn close_after_a_write_closes_the_editor_too(app: &TestAppContext) {
    let (_library, check, apply) = reports(false);
    let (_calls, cx) = reviewing(app, check, Some(apply));
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");
    click_id(cx, "accept-preview");

    click_id(cx, "cancel-preview");

    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn a_held_enter_on_close_after_a_write_plays_nothing_behind_it(app: &TestAppContext) {
    let (_library, check, apply) = reports(false);
    let (rig, _calls, cx) = reviewing_over(app, check, Some(apply));
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");
    click_id(cx, "accept-preview");
    tab_to(cx, "cancel-preview");

    hold_enter(cx);
    release_enter(cx);

    assert!(!dialog_is_open(cx));
    assert_eq!(rig.sent().len(), 0);
}

#[gpui_kit::test]
fn escape_after_a_write_closes_the_editor_too(app: &TestAppContext) {
    let (_library, check, apply) = reports(false);
    let (_calls, cx) = reviewing(app, check, Some(apply));
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");
    click_id(cx, "accept-preview");

    key(cx, "escape");

    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn close_after_a_write_that_wrote_nothing_keeps_the_editor(app: &TestAppContext) {
    let (_library, check, apply) = reports(true);
    let (_calls, cx) = reviewing(app, check, Some(apply));
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");
    click_id(cx, "accept-preview");

    click_id(cx, "cancel-preview");

    assert!(dialog_is_open(cx));
    assert_eq!(edits(cx), set("TITLE", "xc"));
}

#[gpui_kit::test]
fn tab_goes_through_the_whole_editor_and_back_and_changes_nothing(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 1);
    let before = drawn(cx);

    let stops = tab_round(cx);

    let names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
    for name in [
        "ALBUM",
        "Remove ALBUM",
        "TITLE",
        "Remove TRACKNUMBER",
        "New field name",
        "Add field",
        "Close",
        "Save",
    ] {
        assert!(names.contains(&name), "{name:?} in {names:?}");
    }
    assert!(names.iter().all(|name| !name.is_empty()), "{stops:?}");
    assert_eq!(drawn(cx), before);
    assert!(cx.read_entity(&editor(), |editor, _| editor.edits.is_empty()));
}

#[gpui_kit::test]
fn the_editor_its_fields_and_their_buttons_are_named(app: &TestAppContext) {
    let (_rig, cx) = harness(app, read());
    open_on(cx, 0, 1);

    let tree = tree(cx);

    let names = |role: &str| -> Vec<&str> {
        let mut names: Vec<&str> = of_role(&tree, role)
            .into_iter()
            .map(|aria| aria["label"].as_str().unwrap_or_default())
            .collect();
        names.sort_unstable();
        names
    };
    assert_eq!(names("Dialog"), ["Edit tags of 2 tracks"]);
    let fields = [
        "ALBUM",
        "ALBUMARTIST",
        "ARTIST",
        "COMMENT",
        "COMPOSER",
        "DATE",
        "DISCNUMBER",
        "DISCSUBTITLE",
        "GENRE",
        "PERFORMER",
        "TITLE",
        "TOTALDISCS",
        "TOTALTRACKS",
        "TRACKNUMBER",
    ];
    assert_eq!(names("Group"), fields);
    assert_eq!(names("MultilineTextInput"), fields);
    assert_eq!(names("TextInput"), ["New field name"]);
    let buttons = names("Button");
    for name in ["Remove ALBUM", "Remove TITLE", "Remove TRACKNUMBER"] {
        assert_eq!(buttons.iter().filter(|&&button| button == name).count(), 1);
    }
    assert!(buttons.iter().all(|name| !name.is_empty()), "{buttons:?}");
}

#[gpui_kit::test]
fn tab_in_a_preview_over_the_editor_never_reaches_the_editor(app: &TestAppContext) {
    let (_library, check, _) = reports(false);
    let (_calls, cx) = reviewing(app, check, None);
    open_on(cx, 0, 0);
    type_text(cx, "x");
    click_id(cx, "save-tags");
    assert!(previewing(cx));

    let stops = tab_round(cx);

    let roles: Vec<&str> = stops.iter().map(|(role, _)| role.as_str()).collect();
    assert_eq!(roles, ["Row", "Button", "Button", "Button"], "{stops:?}");
}
