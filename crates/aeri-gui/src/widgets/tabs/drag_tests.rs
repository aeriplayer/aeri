//! Tracks dragged from another widget onto a tab, with both in one headless window.

use std::sync::Arc;

use aeri_player::PlaylistId;
use aeri_script::Fallbacks;
use gpui_kit::{
    AnyView, AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Pixels,
    Point, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};

use super::PlaylistTabs;
use crate::commands::Command;
use crate::models::Viewed;
use crate::testing::{
    Library, Rig, block_on, browse_rig, drag, playlists, press, redraw, seed, track,
};
use crate::tokens;
use crate::widget::Widget;
use crate::widgets::filter::Filter;
use crate::widgets::library_tree::LibraryTree;
use crate::widgets::playlist::PlaylistView;
use crate::widgets::queue::QueueView;

/// The tabs in a row above another widget.
struct Above {
    tabs: Entity<PlaylistTabs>,
    below: AnyView,
}

impl Render for Above {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().h(tokens::ROW_HEIGHT).child(self.tabs.clone()))
            .child(div().flex_1().child(self.below.clone()))
    }
}

/// Shows the tabs of [`playlists`] above a `W` that reads `settings`, and gives the id of the
/// last tab's playlist. The second tab is an autoplaylist's.
fn above<'a, W: Widget>(
    app: &'a mut TestAppContext,
    rig: &Rig,
    settings: &str,
) -> (PlaylistId, Entity<W>, &'a mut VisualTestContext) {
    let (state, other) = playlists();
    let models = rig.models.clone();
    let table: toml::Table = settings.parse().expect("the settings are TOML");
    let settings = W::settings(&table, &Fallbacks::default()).expect("they read");
    let mut below = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        models.session.update(cx, |session, _| *session = state);
        let widget = cx.new(|cx| W::new(settings, &models, window, cx));
        below = Some(widget.clone());
        Above {
            tabs: cx.new(|cx| PlaylistTabs::new((), &models, window, cx)),
            below: widget.into(),
        }
    });
    redraw(cx);
    (other, below.expect("made"), cx)
}

fn tab(cx: &mut VisualTestContext, index: usize) -> Point<Pixels> {
    cx.debug_bounds(["tab-0", "tab-1", "tab-2"][index])
        .expect("the tab is drawn")
        .center()
}

/// The middle of the row at `index` of the list below the tabs.
fn row(index: u8) -> Point<Pixels> {
    point(px(100.0), tokens::ROW_HEIGHT * (f32::from(index) + 1.5))
}

/// The one command sent, as an append: the playlist, and how many tracks.
fn appended(rig: &Rig) -> (PlaylistId, usize) {
    let sent = rig.sent();
    let [Command::Append { playlist, tracks }] = sent.as_slice() else {
        panic!("one append, got {sent:?}");
    };
    (*playlist, tracks.len())
}

const TREE: &str = "levels = ['{albumartist}', '{album}']";

#[gpui_kit::test]
fn a_tree_node_dropped_on_a_tab_adds_its_tracks_and_chooses_nothing(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (other, _, cx) = above::<LibraryTree>(app, &rig, TREE);

    let to = tab(cx, 2);
    drag(cx, row(0), to);

    assert_eq!(appended(&rig), (other, 3), "Cher holds three tracks");
    assert!(cx.read_entity(&rig.browse, |browse, _| browse.chosen().is_none()));
}

#[gpui_kit::test]
fn a_filter_value_dropped_on_a_tab_adds_its_tracks_and_chooses_nothing(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (other, _, cx) = above::<Filter>(app, &rig, "key = '{genre}'");

    let to = tab(cx, 2);
    drag(cx, row(1), to);

    assert_eq!(appended(&rig), (other, 1), "Metal holds one track");
    assert!(cx.read_entity(&rig.browse, |browse, _| browse.chosen().is_none()));
}

#[gpui_kit::test]
fn all_dropped_on_a_tab_adds_the_library_and_chooses_nothing(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (other, _, cx) = above::<Filter>(app, &rig, "key = '{genre}'");
    let viewed = cx.read_entity(&rig.viewed, |viewed, _| *viewed);

    let to = tab(cx, 2);
    drag(cx, row(0), to);

    assert_eq!(appended(&rig), (other, 6));
    assert!(cx.read_entity(&rig.browse, |browse, _| browse.chosen().is_none()));
    assert_eq!(cx.read_entity(&rig.viewed, |viewed, _| *viewed), viewed);
}

#[gpui_kit::test]
fn an_autoplaylists_tab_refuses_dragged_tracks(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (_, _, cx) = above::<LibraryTree>(app, &rig, TREE);

    let to = tab(cx, 1);
    drag(cx, row(0), to);

    assert_eq!(rig.sent(), []);
}

/// Shows an autoplaylist of two tracks, before an ordinary playlist, and gives the id of the
/// latter's. The tracks are scanned files, since that is what a query finds.
fn show_autoplaylist(cx: &mut VisualTestContext, rig: &Rig) -> PlaylistId {
    let fixture = "cover-embedded.flac";
    let library = Library::new(&[("a.flac", fixture), ("b.flac", fixture)]);
    let player = &library.player;
    let query =
        aeri_player::Query::parse("-title:zzz", &player.fallbacks()).expect("the query parses");
    let (auto, other) = block_on(async {
        player.create_playlist("first".to_owned()).await?;
        let auto = player.create_autoplaylist("auto".to_owned(), query).await?;
        let other = player.create_playlist("other".to_owned()).await?;
        Ok::<_, aeri_player::PlayerError>((auto, other))
    })
    .expect("made");
    let state = player.subscribe().borrow().clone();
    assert_eq!(state.playlists[1].len(), 2, "the query finds both files");
    rig.session.update(cx, |session, cx| {
        *session = state;
        cx.notify();
    });
    rig.viewed.update(cx, |viewed, cx| {
        *viewed = Viewed::Playlist(Some(auto));
        cx.notify();
    });
    redraw(cx);
    other
}

const PLAYLIST: &str = "columns = [{ title = 'Title', format = '{title}' }]";

/// The middle of the playlist view's row at `index`, which is under its header.
fn entry(index: u8) -> Point<Pixels> {
    row(index + 1)
}

#[gpui_kit::test]
fn selected_rows_dropped_on_a_tab_are_added_and_stay_where_they_were(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (other, _, cx) = above::<PlaylistView>(app, &rig, PLAYLIST);
    press(cx, entry(0), Modifiers::none(), 1);
    press(cx, entry(1), Modifiers::shift(), 1);
    redraw(cx);

    let to = tab(cx, 2);
    drag(cx, entry(1), to);

    // One command, an append: nothing is moved or removed.
    assert_eq!(appended(&rig), (other, 2));
}

#[gpui_kit::test]
fn an_autoplaylists_rows_dropped_on_a_tab_are_added(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (_, _, cx) = above::<PlaylistView>(app, &rig, PLAYLIST);
    let other = show_autoplaylist(cx, &rig);

    let to = tab(cx, 2);
    drag(cx, entry(0), to);

    assert_eq!(appended(&rig), (other, 1));
}

#[gpui_kit::test]
fn rows_of_the_library_dropped_on_a_tab_are_added(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (other, _, cx) = above::<PlaylistView>(app, &rig, PLAYLIST);
    let search = aeri_script::Query::parse("title:love", &Fallbacks::default()).expect("a query");
    rig.browse.update(cx, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(search), cx);
    });
    redraw(cx);

    let to = tab(cx, 2);
    drag(cx, entry(0), to);

    assert_eq!(appended(&rig), (other, 1));
}

#[gpui_kit::test]
fn an_autoplaylists_rows_dragged_among_themselves_move_nothing(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (_, _, cx) = above::<PlaylistView>(app, &rig, PLAYLIST);
    show_autoplaylist(cx, &rig);

    drag(cx, entry(0), entry(1));

    assert_eq!(rig.sent(), []);
}

/// Queues two tracks, on their own, in what the views show.
fn queue_two(cx: &mut VisualTestContext, rig: &Rig) {
    let seed = seed();
    let tracks = vec![track("y", "Y", "1"), track("z", "Z", "1")];
    block_on(seed.player.enqueue_tracks(tracks, None)).expect("queued");
    let queue = Arc::clone(&seed.player.subscribe().borrow().queue);
    rig.session.update(cx, |session, cx| {
        session.queue = queue;
        cx.notify();
    });
    redraw(cx);
}

#[gpui_kit::test]
fn queued_rows_dropped_on_a_tab_are_added_and_stay_queued(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (other, _, cx) = above::<QueueView>(app, &rig, "");
    queue_two(cx, &rig);
    press(cx, entry(0), Modifiers::none(), 1);
    press(cx, entry(1), Modifiers::shift(), 1);
    redraw(cx);

    let to = tab(cx, 2);
    drag(cx, entry(1), to);

    // One command, an append: nothing is moved or removed.
    assert_eq!(appended(&rig), (other, 2));
}

#[gpui_kit::test]
fn an_autoplaylists_tab_refuses_queued_rows(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (_, _, cx) = above::<QueueView>(app, &rig, "");
    queue_two(cx, &rig);

    let to = tab(cx, 1);
    drag(cx, entry(0), to);

    assert_eq!(rig.sent(), []);
}

/// Two widgets side by side.
struct Beside(AnyView, AnyView);

impl Render for Beside {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .child(div().w(px(300.0)).h_full().child(self.0.clone()))
            .child(div().flex_1().h_full().child(self.1.clone()))
    }
}

#[gpui_kit::test]
fn a_tree_node_dropped_on_an_ordinary_playlists_rows_moves_nothing(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (state, _) = playlists();
    let models = rig.models.clone();
    let settings = |text: &str| text.parse::<toml::Table>().expect("the settings are TOML");
    let fallbacks = Fallbacks::default();
    let tree = LibraryTree::settings(&settings(TREE), &fallbacks).expect("they read");
    let list = PlaylistView::settings(&settings(PLAYLIST), &fallbacks).expect("they read");
    let (_, cx) = app.add_window_view(|window, cx| {
        models.session.update(cx, |session, _| *session = state);
        Beside(
            cx.new(|cx| LibraryTree::new(tree, &models, window, cx))
                .into(),
            cx.new(|cx| PlaylistView::new(list, &models, window, cx))
                .into(),
        )
    });
    redraw(cx);
    let on_list = |index: f32| point(px(400.0), tokens::ROW_HEIGHT * (index + 1.5));
    // A selected row, which a drag of the list's own rows would move.
    press(cx, on_list(0.0), Modifiers::none(), 1);
    redraw(cx);

    let node = point(px(100.0), tokens::ROW_HEIGHT * 0.5);
    drag(cx, node, on_list(3.0));

    assert_eq!(rig.sent(), []);
}
