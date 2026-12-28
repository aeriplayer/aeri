//! Tracks dragged from other lists and dropped on the queue.

use std::sync::Arc;

use aeri_player::{QueueId, Queued};
use aeri_script::Fallbacks;
use gpui_kit::{
    AnyView, AppContext as _, Context, IntoElement, ParentElement as _, Pixels, Point, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};

use super::QueueView;
use crate::commands::Command;
use crate::testing::{Rig, browse_rig, drag, playlists, queue_and_one_put_ahead, redraw};
use crate::tokens;
use crate::widget::Widget;
use crate::widgets::filter::Filter;
use crate::widgets::library_tree::LibraryTree;
use crate::widgets::playlist::PlaylistView;

/// A list with the queue to its right.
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

/// Shows a `W` that reads `settings` beside the queue of one track.
fn beside<'a, W: Widget>(
    app: &'a mut TestAppContext,
    rig: &Rig,
    settings: &str,
) -> (Arc<[Queued]>, &'a mut VisualTestContext) {
    let (mut state, _) = playlists();
    let [one, _] = queue_and_one_put_ahead();
    state.queue = Arc::clone(&one);
    let models = rig.models.clone();
    let read = |text: &str| text.parse::<toml::Table>().expect("the settings are TOML");
    let fallbacks = Fallbacks::default();
    let source = W::settings(&read(settings), &fallbacks).expect("they read");
    let queue = QueueView::settings(&read(""), &fallbacks).expect("they read");
    let (_, cx) = app.add_window_view(|window, cx| {
        models.session.update(cx, |session, _| *session = state);
        Beside(
            cx.new(|cx| W::new(source, &models, window, cx)).into(),
            cx.new(|cx| QueueView::new(queue, &models, window, cx))
                .into(),
        )
    });
    redraw(cx);
    (one, cx)
}

/// The middle of the queue's row at `index`.
fn on_queue(index: u8) -> Point<Pixels> {
    point(px(400.0), tokens::ROW_HEIGHT * (f32::from(index) + 1.5))
}

/// Drags from `from` onto the queued row, just below the last row, well below it, and onto the
/// queue once it is empty. Gives the place each drop should go before.
fn drop_everywhere(
    rig: &Rig,
    cx: &mut VisualTestContext,
    queue: &[Queued],
    from: Point<Pixels>,
) -> [Option<QueueId>; 4] {
    for to in [on_queue(0), on_queue(1), on_queue(6)] {
        drag(cx, from, to);
    }
    rig.session.update(cx, |session, cx| {
        session.queue = Arc::from([]);
        cx.notify();
    });
    redraw(cx);
    drag(cx, from, on_queue(3));
    [Some(queue[0].id), None, None, None]
}

#[gpui_kit::test]
fn playlist_rows_dropped_on_the_queue_are_queued_where_they_land(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let settings = "columns = [{ title = 'Title', format = '{title}' }]";
    let (queue, cx) = beside::<PlaylistView>(app, &rig, settings);
    let first_entry = point(px(100.0), tokens::ROW_HEIGHT * 1.5);

    let wanted = drop_everywhere(&rig, cx, &queue, first_entry);

    // Nothing but the queuing: dragging from a playlist removes nothing from it.
    let sent = rig.sent();
    let places: Vec<_> = sent
        .iter()
        .map(|command| match command {
            Command::Enqueue {
                entries, before, ..
            } => {
                assert_eq!(entries.len(), 1);
                *before
            }
            other => panic!("entries are queued, got {other:?}"),
        })
        .collect();
    assert_eq!(places, wanted);
}

/// The places a node's or a value's `tracks` tracks went before, one drop after another.
fn track_places(rig: &Rig, tracks_each: usize) -> Vec<Option<QueueId>> {
    rig.sent()
        .iter()
        .map(|command| match command {
            Command::EnqueueTracks { tracks, before } => {
                assert_eq!(tracks.len(), tracks_each);
                *before
            }
            other => panic!("tracks are queued, got {other:?}"),
        })
        .collect()
}

#[gpui_kit::test]
fn a_tree_node_dropped_on_the_queue_is_queued_where_it_lands(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let settings = "levels = ['{albumartist}', '{album}']";
    let (queue, cx) = beside::<LibraryTree>(app, &rig, settings);
    let first_node = point(px(100.0), tokens::ROW_HEIGHT * 0.5);

    let wanted = drop_everywhere(&rig, cx, &queue, first_node);

    assert_eq!(track_places(&rig, 3), wanted);
}

#[gpui_kit::test]
fn a_filter_value_dropped_on_the_queue_is_queued_where_it_lands(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let (queue, cx) = beside::<Filter>(app, &rig, "key = '{genre}'");
    let metal = point(px(100.0), tokens::ROW_HEIGHT * 1.5);

    let wanted = drop_everywhere(&rig, cx, &queue, metal);

    assert_eq!(track_places(&rig, 1), wanted);
}
