//! What the widget tests share: a player that seeds a state, and mouse events.
//!
//! GPUI's test scheduler cannot wait on the player, so the player only seeds a state, and what a
//! widget asks of it is recorded instead of carried out.

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::{PlaybackState, Source, Track};
use aeri_player::{EntryId, FakeSink, Player, PlayerState, PlaylistId};
use aeri_script::Fallbacks;

use crate::commands::{Command, Commands};
use crate::models::{Models, Viewed};
use crate::tokens;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    TestAppContext, VisualTestContext,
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

/// The models a widget reads, the entities behind them, and what the widget has sent.
pub(crate) struct Rig {
    pub(crate) models: Models,
    pub(crate) session: Entity<PlayerState>,
    pub(crate) playback: Entity<PlaybackState>,
    pub(crate) viewed: Entity<Viewed>,
    sent: Rc<RefCell<Vec<Command>>>,
}

impl Rig {
    /// Every command sent so far, in order.
    pub(crate) fn sent(&self) -> Vec<Command> {
        self.sent.borrow().clone()
    }
}

/// An app set up as aeri sets it up, with models holding `state` and `playback` and commands
/// that are recorded and not carried out.
pub(crate) fn rig(app: &TestAppContext, state: PlayerState, playback: PlaybackState) -> Rig {
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&sent);
    let (session, playback, viewed, error) = app.update(|cx| {
        (
            cx.new(|_| state),
            cx.new(|_| playback),
            cx.new(|_| Viewed::default()),
            cx.new(|_| None),
        )
    });
    let models = Models {
        session: session.clone(),
        playback: playback.clone(),
        viewed: viewed.clone(),
        fallbacks: Fallbacks::default(),
        commands: Commands::recorded_by(move |command| log.borrow_mut().push(command)),
        error,
    };
    Rig {
        models,
        session,
        playback,
        viewed,
        sent,
    }
}

/// A track of `length` seconds playing, `position` seconds in.
pub(crate) fn playing(position: u64, length: u64) -> PlaybackState {
    let mut track = Track::new(Source::File("playing.flac".into()));
    track.properties.duration = Some(std::time::Duration::from_secs(length));
    PlaybackState::Active {
        track: Arc::new(track),
        transport: aeri_core::Transport::Playing,
        position: std::time::Duration::from_secs(position),
        output: None,
    }
}
