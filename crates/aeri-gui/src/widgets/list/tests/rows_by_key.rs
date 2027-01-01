//! What a drag, a Cmd-click and a click on a column's title do, done with keys alone.

use aeri_player::PlayerState;
use serde_json::Value;

use super::*;
use crate::models::Viewed;

/// A `keys.toml` as new ones are written.
const KEYS: &str = aeri_layout::DEFAULT_KEYS;

/// Carries out the move the view just asked for, and shows it what the player then holds.
fn carry_out(cx: &mut VisualTestContext, harness: &Harness<PlaylistView>, seed: &Seed) {
    let Some(Command::MoveEntriesBefore {
        playlist,
        entries,
        before,
    }) = harness.rig.sent().pop()
    else {
        panic!("a move, got {:?}", harness.rig.sent());
    };
    block_on(seed.player.move_entries_before(playlist, entries, before)).expect("moved");
    let state: PlayerState = seed.player.subscribe().borrow().clone();
    harness.rig.session.update(cx, |session, cx| {
        *session = state;
        cx.notify();
    });
    redraw(cx);
}

/// The titles of the playlist the view shows, in order.
fn order(cx: &VisualTestContext, harness: &Harness<PlaylistView>) -> Vec<String> {
    harness.rig.session.read_with(cx, |session, _| {
        session.playlists[0]
            .entries()
            .iter()
            .map(|entry| entry.track.tags.title().expect("a title").to_owned())
            .collect()
    })
}

#[gpui_kit::test]
fn separate_rows_are_selected_and_moved_with_keys_and_stay_selected(app: &TestAppContext) {
    let seed = seed();
    let (harness, cx) = open_over::<PlaylistView>(app, seed.state.clone(), KEYS);
    keys(cx, PlaylistView::TO_ROWS);

    keys(
        cx,
        "shift-space secondary-shift-down secondary-shift-down shift-space",
    );
    assert_eq!(harness.selected(cx), [0, 2]);
    assert_eq!(harness.current(cx), Some(2));

    keys(cx, "alt-down");
    carry_out(cx, &harness, &seed);
    assert_eq!(order(cx, &harness), ["a", "e", "c", "b", "d"]);
    assert_eq!(harness.selected(cx), [2, 3]);
    assert_eq!(harness.current(cx), Some(3), "on the same track");

    keys(cx, "alt-up");
    carry_out(cx, &harness, &seed);
    assert_eq!(order(cx, &harness), ["a", "c", "b", "e", "d"]);
    assert_eq!(harness.selected(cx), [1, 2]);
}

#[gpui_kit::test]
fn a_block_at_either_end_is_not_moved_past_it(app: &TestAppContext) {
    let (harness, cx) = open::<PlaylistView>(app, false, KEYS);
    keys(cx, PlaylistView::TO_ROWS);

    keys(cx, "shift-space shift-down alt-up");
    keys(cx, "end shift-up alt-down");

    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn moving_rows_scrolls_to_keep_the_current_one_in_view(app: &TestAppContext) {
    let seed = seed();
    let state = PlaylistView::fill(&seed, true);
    let (harness, cx) = open_over::<PlaylistView>(app, state, KEYS);
    keys(cx, PlaylistView::TO_ROWS);
    keys(cx, "shift-space");

    for _ in 0..2 * PAGE {
        keys(cx, "alt-down");
        carry_out(cx, &harness, &seed);
    }

    assert_eq!(harness.current(cx), Some(2 * PAGE));
    assert!(marked_row(cx).is_some(), "the row is still drawn");
}

fn separate_rows_are_selected_without_an_entry<V: Tested>(app: &TestAppContext) {
    let (harness, cx) = open::<V>(app, false, SPARSE_KEYS);
    keys(cx, V::TO_ROWS);

    keys(cx, "secondary-shift-down");
    assert_eq!(harness.current(cx), Some(1));
    assert_eq!(harness.selected(cx), [0; 0], "moving selects nothing");
    keys(
        cx,
        "shift-space secondary-shift-down secondary-shift-down shift-space",
    );
    assert_eq!(harness.selected(cx), [1, 3]);
    keys(cx, "secondary-shift-up secondary-shift-up shift-space");
    assert_eq!(harness.selected(cx), [3], "a second press takes it out");
    keys(cx, "alt-up alt-down");

    assert_eq!(
        harness.rig.sent(),
        [],
        "an old file names no key that moves"
    );
}

#[gpui_kit::test]
fn separate_rows_of_the_playlist_are_selected_without_an_entry(app: &TestAppContext) {
    separate_rows_are_selected_without_an_entry::<PlaylistView>(app);
}

#[gpui_kit::test]
fn separate_rows_of_the_queue_are_selected_without_an_entry(app: &TestAppContext) {
    separate_rows_are_selected_without_an_entry::<QueueView>(app);
}

/// The names of the column titles, left to right.
fn titles(tree: &Value) -> Vec<String> {
    let mut titles = of_role(tree, "ColumnHeader");
    titles.sort_by_key(|aria| aria["position_in_set"].as_u64());
    titles
        .into_iter()
        .map(|aria| aria["label"].as_str().expect("a name").to_owned())
        .collect()
}

/// Whether a column title has the current one's mark.
fn title_marked(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("current-column").is_some()
    })
}

fn sorts(harness: &Harness<PlaylistView>) -> Vec<String> {
    harness
        .rig
        .sent()
        .iter()
        .map(|command| match command {
            Command::Sort { keys, .. } => format!("{keys:?}"),
            other => panic!("only sorts, got {other:?}"),
        })
        .collect()
}

#[gpui_kit::test]
fn the_column_titles_are_one_stop_that_changes_nothing(app: &TestAppContext) {
    let (harness, cx) = open::<PlaylistView>(app, false, KEYS);

    keys(cx, "tab tab");

    assert!(!harness.has_focus(cx), "the titles come before the rows");
    assert!(title_marked(cx), "the current title shows");
    let first = tree(cx);
    let places: Vec<_> = of_role(&first, "ColumnHeader")
        .into_iter()
        .map(|aria| {
            (
                aria["position_in_set"].as_u64(),
                aria["size_of_set"].as_u64(),
            )
        })
        .collect();
    assert!(places.contains(&(Some(1), Some(2))), "{places:?}");
    assert!(places.contains(&(Some(2), Some(2))), "{places:?}");
    assert_eq!(reported_focus(&first)["label"], "Title");
    keys(cx, "right left left");
    assert_eq!(reported_focus(&tree(cx))["label"], "Title", "no further");
    keys(cx, "end");
    assert_eq!(reported_focus(&tree(cx))["label"], "Album");
    keys(cx, "home pagedown");
    assert_eq!(reported_focus(&tree(cx))["label"], "Album");
    keys(cx, "pageup delete q");
    assert_eq!(reported_focus(&tree(cx))["label"], "Title");
    assert_eq!(harness.rig.sent(), [], "the rows' keys are not theirs");
    keys(cx, "tab");
    assert!(harness.has_focus(cx));
    assert!(!title_marked(cx), "shown only with the focus");
    keys(cx, "shift-tab shift-tab");
    assert!(button_focused(cx, "before"));
}

#[gpui_kit::test]
fn enter_on_a_title_sorts_by_it_and_again_reverses(app: &TestAppContext) {
    let (harness, cx) = open::<PlaylistView>(app, false, SPARSE_KEYS);
    keys(cx, "tab tab");
    assert_eq!(titles(&tree(cx)), ["Title", "Album"]);

    keys(cx, "right enter");
    assert_eq!(titles(&tree(cx)), ["Title", "Album, sorted ascending"]);
    keys(cx, "enter");
    assert_eq!(titles(&tree(cx)), ["Title", "Album, sorted descending"]);
    keys(cx, "left enter");
    assert_eq!(titles(&tree(cx)), ["Title, sorted ascending", "Album"]);

    let sorts = sorts(&harness);
    assert_eq!(sorts.len(), 3);
    assert_ne!(sorts[0], sorts[1], "the second reverses");
    assert_ne!(sorts[0], sorts[2], "another column");
}

#[gpui_kit::test]
fn a_title_that_cannot_sort_says_so(app: &TestAppContext) {
    let seed = seed();
    let query = aeri_player::Query::parse("title:a", &seed.player.fallbacks()).expect("parses");
    block_on(seed.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    let state = seed.player.subscribe().borrow().clone();
    let auto = state.playlists.last().expect("the autoplaylist").id();
    let (harness, cx) = open_over::<PlaylistView>(app, state, KEYS);
    harness
        .rig
        .viewed
        .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(auto)));
    redraw(cx);

    keys(cx, "tab tab enter");

    assert_eq!(
        titles(&tree(cx)),
        ["Title, cannot sort", "Album, cannot sort"]
    );
    assert_eq!(harness.rig.sent(), []);
}

#[gpui_kit::test]
fn a_click_on_a_title_makes_it_the_current_one_and_leaves_the_keys_with_the_rows(
    app: &TestAppContext,
) {
    let (harness, cx) = open::<PlaylistView>(app, false, KEYS);
    let album = cx.update(|window, cx| {
        window.render_frame(cx);
        let before = window.find("before").bounds().bottom();
        point(px(1500.0), before + crate::tokens::ROW_HEIGHT * 0.5)
    });

    click(cx, album);

    assert!(harness.has_focus(cx), "as a click on the titles always did");
    keys(cx, "shift-tab");
    assert_eq!(
        reported_focus(&tree(cx))["label"],
        "Album, sorted ascending"
    );
    click(cx, album);
    assert!(!harness.has_focus(cx), "the titles keep the focus they had");
}
