//! What the widget tests share: a player that seeds a state, and mouse events.
//!
//! GPUI's test scheduler cannot wait on the player, so the player only seeds a state, and what a
//! widget asks of it is recorded instead of carried out.

use std::num::NonZeroUsize;
use std::sync::Arc;

use aeri_core::{Source, Track};
use aeri_player::{EntryId, FakeSink, Player, PlayerState, PlaylistId};
use gpui_kit::{
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, VisualTestContext,
};

/// A player with one playlist of five tracks in two albums, and a state that has them.
pub(crate) struct Seed {
    pub(crate) player: Player,
    pub(crate) _directory: tempfile::TempDir,
    pub(crate) playlist: PlaylistId,
    pub(crate) entries: Vec<EntryId>,
    pub(crate) state: PlayerState,
}

pub(crate) fn track(title: &str, album: &str, number: &str) -> Arc<Track> {
    let mut track = Track::new(Source::File(format!("{title}.flac").into()));
    track.tags = [("TITLE", title), ("ALBUM", album), ("TRACKNUMBER", number)]
        .into_iter()
        .map(|(name, value)| (name.into(), Arc::from(value)))
        .collect();
    Arc::new(track)
}

pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
        .block_on(future)
}

pub(crate) fn seed() -> Seed {
    let directory = tempfile::tempdir().expect("a directory");
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let player = Player::with_fake_sink(sink, 7, &directory.path().join("library.db"))
        .expect("the player opens");
    let (playlist, entries) = block_on(async {
        let playlist = player
            .create_playlist("list".to_owned())
            .await
            .expect("made");
        let entries = player
            .append_tracks(
                playlist,
                vec![
                    track("c", "A", "1"),
                    track("a", "A", "2"),
                    track("b", "A", "3"),
                    track("e", "B", "1"),
                    track("d", "B", "2"),
                ],
            )
            .await
            .expect("added");
        (playlist, entries)
    });
    let state = player.subscribe().borrow().clone();
    Seed {
        player,
        _directory: directory,
        playlist,
        entries,
        state,
    }
}

/// Draws the window, which is when the view catches up with the models.
pub(crate) fn redraw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

pub(crate) fn press(
    cx: &mut VisualTestContext,
    at: Point<Pixels>,
    modifiers: Modifiers,
    click_count: usize,
) {
    cx.simulate_event(MouseDownEvent {
        position: at,
        modifiers,
        button: MouseButton::Left,
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: at,
        modifiers,
        button: MouseButton::Left,
        click_count,
    });
}

pub(crate) fn click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    press(cx, at, Modifiers::none(), 1);
}
