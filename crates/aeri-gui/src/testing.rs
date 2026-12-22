//! What the widget tests share: a player that seeds a state, and mouse events.
//!
//! GPUI's test scheduler cannot wait on the player, so the player only seeds a state, and what a
//! widget asks of it is recorded instead of carried out.

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::{FileStamp, PlaybackState, Source, Track};
use aeri_player::{EntryId, FakeSink, Player, PlayerState, PlaylistId, Snapshot};
use aeri_script::Fallbacks;

use crate::browse::Browse;
use crate::commands::{Command, Commands};
use crate::models::{Models, Requests, Viewed};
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
    pub(crate) library: Entity<Arc<Snapshot>>,
    pub(crate) browse: Entity<Browse>,
    pub(crate) requests: Entity<Requests>,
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
    rig_with_library(app, state, playback, Vec::new())
}

/// Six tracks in three albums: what the browsing tests choose among. Each is
/// (artist, album, genre, title, number).
pub(crate) fn catalogue() -> Vec<Arc<Track>> {
    [
        ("Cher", "Believe", "Pop", "Believe", "1"),
        ("Cher", "Believe", "Pop", "Love", "2"),
        ("Cher", "Closer", "Pop", "Hate", "1"),
        ("Mötley Crüe", "Don't Stop", "Rock", "Say \"hi\"", "1"),
        ("Mötley Crüe", "Don't Stop", "Rock", "Wild", "2"),
        ("Nails", "Abandon", "Metal", "Love", "1"),
    ]
    .into_iter()
    .map(|(artist, album, genre, title, number)| {
        let mut track = Track::new(Source::File(
            format!("/m/{album}/{number}-{title}.flac").into(),
        ));
        track.tags = [
            ("ALBUMARTIST", artist),
            ("ARTIST", artist),
            ("ALBUM", album),
            ("GENRE", genre),
            ("TITLE", title),
            ("TRACKNUMBER", number),
        ]
        .into_iter()
        .map(|(name, value)| (name.into(), Arc::from(value)))
        .collect();
        Arc::new(track)
    })
    .collect()
}

/// A library of `tracks`, as if each file had been read.
pub(crate) fn snapshot(tracks: Vec<Arc<Track>>) -> Snapshot {
    let stamp = FileStamp {
        size: 1,
        modified: std::time::SystemTime::UNIX_EPOCH,
    };
    Snapshot::from_stamped_tracks(
        tracks
            .into_iter()
            .map(|track| (track, Some(stamp)))
            .collect(),
    )
}

/// As [`rig`], with a library of `tracks`.
pub(crate) fn rig_with_library(
    app: &TestAppContext,
    state: PlayerState,
    playback: PlaybackState,
    tracks: Vec<Arc<Track>>,
) -> Rig {
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&sent);
    let (session, playback, viewed, library, error) = app.update(|cx| {
        (
            cx.new(|_| state),
            cx.new(|_| playback),
            cx.new(|_| Viewed::default()),
            cx.new(|_| Arc::new(snapshot(tracks))),
            cx.new(|_| None),
        )
    });
    let browse = app.update(|cx| {
        let (library, viewed) = (library.clone(), viewed.clone());
        cx.new(|cx| Browse::new(library, viewed, &Fallbacks::default(), cx))
    });
    let requests = app.update(|cx| cx.new(|_| Requests::default()));
    let models = Models {
        library: library.clone(),
        browse: browse.clone(),
        requests: requests.clone(),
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
        library,
        browse,
        requests,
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

/// As [`rig`], with the library of [`catalogue`].
pub(crate) fn browse_rig(app: &TestAppContext) -> Rig {
    rig_with_library(app, seed().state, PlaybackState::Stopped, catalogue())
}

/// Binds the keys of the default keymap, as aeri starts.
pub(crate) fn bind_default_keys(app: &TestAppContext) {
    let keymap = aeri_layout::Keymap::parse(
        aeri_layout::DEFAULT_KEYS,
        &crate::actions::ids(),
        &crate::keys::CONTEXTS,
    )
    .expect("the default keys parse");
    app.update(|cx| crate::keys::bind(&keymap, cx).expect("the default keys are spelt right"));
}

/// A window root with the context and the resting focus the whole window has, holding `view`.
pub(crate) struct Rooted {
    view: gpui_kit::AnyView,
    focus: gpui_kit::FocusHandle,
}

impl Rooted {
    pub(crate) fn new(
        view: gpui_kit::AnyView,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::App,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { view, focus }
    }
}

impl gpui_kit::Render for Rooted {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{InteractiveElement as _, ParentElement as _, Styled as _};
        gpui_kit::div()
            .id("rooted")
            .size_full()
            .key_context(crate::keys::ROOT_CONTEXT)
            .track_focus(&self.focus)
            .child(self.view.clone())
    }
}
