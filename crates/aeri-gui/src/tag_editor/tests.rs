//! The tag editor in a headless window: keys and clicks on the playlist in, the dialog's text out.

use std::sync::Arc;

use aeri_core::{PlaybackState, Source, Track};
use aeri_layout::path_query;
use aeri_script::{Fallbacks, Key};
use gpui_kit::component::WindowExt;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    WindowOptions, open_window, point, px,
};

use super::{one_line, title};
use crate::browse::Part;
use crate::models::Viewed;
use crate::testing::{
    Rig, Rooted, bind_default_keys, click, press, redraw, rig_with_library, seed, track,
};
use crate::widget::Widget as _;
use crate::widgets::playlist::PlaylistView;

const SETTINGS: &str = r#"columns = [{ title = "Title", format = "{title}" }]"#;

const ROW: f32 = 22.0;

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

/// The playlist view in a window with a root, which a dialog needs.
fn harness(app: &TestAppContext, library: Vec<Arc<Track>>) -> (Rig, &mut VisualTestContext) {
    let rig = rig_with_library(app, seed().state, PlaybackState::Stopped, library);
    bind_default_keys(app);
    let table: toml::Table = SETTINGS.parse().expect("the settings are TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = rig.models.clone();
    let (window, _) = app.update(|cx| {
        open_window(WindowOptions::default(), cx, |window, cx| {
            let view = cx.new(|cx| PlaylistView::new(settings, &models, window, cx));
            cx.new(|cx| Rooted::new(view.into(), window, cx))
        })
        .expect("the window opens")
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    (rig, cx)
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
    cx.simulate_keystrokes(&crate::keys::spelt(key));
    redraw(cx);
}

fn dialog_is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

/// Every piece of text the dialog shows, in the order it is drawn; what is clipped away is left out.
fn drawn(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|text| text.visible())
            .map(|text| text.text().to_owned())
            .collect()
    })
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
    assert_eq!(values_of(&texts, "ARTIST", "ALBUM"), ["Ann", r"Bo\nCo"]);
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

/// How tall the drawn `value` is.
fn height(cx: &mut VisualTestContext, value: &str) -> Pixels {
    cx.update(|window, _| {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|text| text.text() == value)
            .expect("it is drawn")
            .bounds()
            .size
            .height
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

    assert!(drawn(cx).contains(&long));
    assert_eq!(height(cx, &long), height(cx, "A"));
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
