//! What the widget tests share: a player that seeds a state, and mouse events.
//!
//! GPUI's test scheduler cannot wait on the player, so the player only seeds a state, and what a
//! widget asks of it is recorded instead of carried out.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aeri_core::{ChangeSet, FileStamp, PlaybackState, Source, Track};
use aeri_player::{
    ApplyReport, CheckReport, EntryId, FakeSink, Job, Opened, Player, PlayerError, PlayerState,
    PlaylistId, Queued, Seek, Settings, SettingsState, Snapshot, TagEdits, TagSelection,
};
use aeri_script::Fallbacks;
use serde_json::Value;

use crate::browse::{Browse, Part};
use crate::commands::{Command, Commands, Made};
use crate::models::{Models, Requests, Viewed};
use crate::moved::{Moved, Sources};
use crate::tokens;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Empty, Entity, EntityId, ExternalPaths, FileDropEvent,
    InputEvent as _, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, Render, Role, TestAppContext, VisualTestContext, Window,
    WindowOptions, open_window,
};

/// The format a widget test's settings give moved files.
pub(crate) const FILES_FORMAT: &str = "{album}/{title}";

/// A player with one playlist of five tracks in two albums, and a state that has them.
pub(crate) struct Seed {
    pub(crate) player: Player,
    pub(crate) directory: tempfile::TempDir,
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
        directory,
        playlist,
        entries,
        state,
    }
}

/// Files of the library crate's fixtures, copied under other names and scanned, so that a real
/// player can check and write them.
pub(crate) struct Library {
    pub(crate) directory: tempfile::TempDir,
    root: PathBuf,
    pub(crate) player: Player,
}

impl Library {
    /// Each of `files` is a name and the fixture it is a copy of.
    pub(crate) fn new(files: &[(&str, &str)]) -> Self {
        Self::over(files, |sink, database| {
            Player::with_fake_sink(sink, 7, database)
        })
    }

    /// As [`new`](Self::new), with a player that plays and measures what `open` opens.
    pub(crate) fn opening(
        files: &[(&str, &str)],
        open: impl Fn(&Source) -> Opened + Send + Sync + 'static,
    ) -> Self {
        Self::over(files, |sink, database| {
            Player::with_fake_sink_opening(sink, 7, database, open)
        })
    }

    /// As [`new`](Self::new), with a player whose conversion profiles are `profiles`, the first
    /// the default one. Each is a name, an extension, and a shell script that gets the file to
    /// convert as `$1` and the copy to make as `$2`, in a folder beside the library.
    pub(crate) fn converting(files: &[(&str, &str)], profiles: &[(&str, &str, String)]) -> Self {
        Self::over(files, |sink, database| {
            let beside = database.parent().expect("a folder");
            let default = profiles.first().expect("a profile").0;
            let mut text = format!("[convert]\nprofile = {default:?}\n");
            for (name, extension, script) in profiles {
                let file = beside.join(format!("{name}.sh"));
                fs_err::write(&file, script).expect("the script is written");
                // Writing to a String cannot fail.
                let _ = write!(
                    text,
                    "[convert.profiles.{name:?}]\nextension = {extension:?}\n\
                     command = [\"sh\", '{}', \"{{in}}\", \"{{out}}\"]\n",
                    file.display()
                );
            }
            let settings = beside.join("config.toml");
            fs_err::write(&settings, text).expect("the settings are written");
            Player::with_fake_sink_and_settings(sink, 7, database, &settings)
        })
    }

    fn over(
        files: &[(&str, &str)],
        player: impl FnOnce(FakeSink, &Path) -> Result<Player, PlayerError>,
    ) -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory
            .path()
            .canonicalize()
            .expect("it exists")
            .join("music");
        fs_err::create_dir(&root).expect("made");
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../aeri-library/tests/fixtures");
        for (name, fixture) in files {
            let folder = root.join(name);
            fs_err::create_dir_all(folder.parent().expect("a folder")).expect("made");
            fs_err::copy(fixtures.join(fixture), root.join(name)).expect("copied");
        }
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        // Nothing is taken from the sink, so what plays stays where a test leaves it.
        sink.observer().hold();
        let player = player(sink, &directory.path().join("library.db")).expect("the player opens");
        block_on(player.scan(root.clone())).expect("scanned");
        Self {
            directory,
            root,
            player,
        }
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Puts `names` in a playlist.
    pub(crate) fn hold(&self, names: &[&str]) {
        let paths = names.iter().map(|name| self.path(name)).collect();
        block_on(async {
            let playlist = self.player.create_playlist("mine".to_owned()).await?;
            self.player.append(playlist, paths).await
        })
        .expect("held");
    }

    /// Renames the library folder outside aeri, and scans it under its new name.
    pub(crate) fn rename_root(&mut self, name: &str) {
        let to = self.root.with_file_name(name);
        fs_err::rename(&self.root, &to).expect("renamed");
        self.root = to;
        block_on(self.player.scan(self.root.clone())).expect("scanned");
    }

    /// Gives each of `names` the title "New".
    pub(crate) fn retitle(&self, names: &[&str]) -> ChangeSet {
        self.edit(names, &[("TITLE", "New")])
    }

    /// The change set that gives each of `names` one value in each of `fields`.
    pub(crate) fn edit(&self, names: &[&str], fields: &[(&str, &str)]) -> ChangeSet {
        let snapshot = self.player.library().borrow().clone();
        let paths = names.iter().map(|name| self.path(name));
        let selection = TagSelection::new(&snapshot, paths).expect("each was scanned");
        let mut edits = TagEdits::default();
        for &(name, value) in fields {
            edits.set(name.into(), vec![value.into()]);
        }
        selection.plan(&edits)
    }

    pub(crate) fn check(&self, changes: &ChangeSet) -> CheckReport {
        block_on(self.player.check(Arc::new(changes.clone()))).expect("checked")
    }

    pub(crate) fn apply(&self, changes: &ChangeSet) -> ApplyReport {
        block_on(self.player.apply(Arc::new(changes.clone()))).expect("applied")
    }

    pub(crate) fn make_read_only(&self, name: &str) {
        let read_only = std::fs::Permissions::from_mode(0o444);
        fs_err::set_permissions(self.path(name), read_only).expect("set");
    }
}

/// What a command made to fail by one of `Commands`' `failing_to_*` shows: the error, then its
/// cause.
pub(crate) const FAILURE: &str = "cannot read or write the playlist file: the disk is gone";

/// Where [`pause_part_way`] leaves the player.
pub(crate) const PAUSED_AT: Duration = Duration::from_millis(500);

/// Leaves `player` paused part way into a track, which it has not stored yet.
pub(crate) fn pause_part_way(player: &Player) {
    block_on(async {
        let playlist = player
            .create_playlist("playing".to_owned())
            .await
            .expect("made");
        // A name the fake sink's decoder knows; no such file is read.
        let sine = Arc::new(Track::new(Source::File("sine.flac".into())));
        let entries = player
            .append_tracks(playlist, vec![sine])
            .await
            .expect("added");
        player
            .play_entry(playlist, entries[0])
            .await
            .expect("plays");
        player.seek(Seek::To(PAUSED_AT)).await.expect("seeks");
        player.toggle_pause().await.expect("pauses");
    });
}

/// Where a player opened on the database in `directory` would resume. It opens only once the
/// last handle on the earlier player has been dropped, which is when that stored its position.
pub(crate) fn stored_position(directory: &Path) -> Option<Duration> {
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let player = Player::with_fake_sink(sink, 7, &directory.join("library.db"))
        .expect("the earlier player is gone");
    let resume = player.subscribe().borrow().resume.clone();
    resume.map(|resume| resume.at)
}

/// Presses Enter and keeps it down long enough to repeat.
pub(crate) fn hold_enter(cx: &mut VisualTestContext) {
    for is_held in [false, true, true] {
        key_down(cx, "enter", is_held);
    }
}

/// Lets go of the key [`hold_enter`] holds.
pub(crate) fn release_enter(cx: &mut VisualTestContext) {
    key_up(cx, "enter");
}

/// A key going down; `is_held` marks a repeat of one that is already down.
pub(crate) fn key_down(cx: &mut VisualTestContext, key: &'static str, is_held: bool) {
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke(key),
        is_held,
        prefer_character_input: false,
    });
    redraw(cx);
}

/// A key coming up.
pub(crate) fn key_up(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_event(KeyUpEvent {
        keystroke: keystroke(key),
    });
    redraw(cx);
}

fn keystroke(key: &'static str) -> Keystroke {
    Keystroke::parse(key).expect("a keystroke")
}

/// A key pressed and let go, which is what a focused button takes for a click.
pub(crate) fn tap(cx: &mut VisualTestContext, key: &'static str) {
    key_down(cx, key, false);
    key_up(cx, key);
}

/// Lets a dialog that was just opened slide to where it stays, so that what is found in it stays put.
pub(crate) fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    redraw(cx);
}

/// Draws until `done`, while the player's threads and the programs they run get on with it. The
/// test must have let the executor park.
pub(crate) fn wait_until(
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        redraw(cx);
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "{:?}", labels(cx));
        std::thread::sleep(Duration::from_millis(10));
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

/// Clicks at `at` without letting what runs in the background run, as a click made while a
/// search is running does.
pub(crate) fn click_before_parking(window: &mut Window, cx: &mut App, at: Point<Pixels>) {
    let (button, modifiers, click_count) = (MouseButton::Left, Modifiers::none(), 1);
    let down = MouseDownEvent {
        position: at,
        modifiers,
        button,
        click_count,
        first_mouse: false,
    };
    let up = MouseUpEvent {
        position: at,
        modifiers,
        button,
        click_count,
    };
    window.draw(cx).clear(cx);
    window.dispatch_event(down.to_platform_input(), cx);
    window.dispatch_event(up.to_platform_input(), cx);
}

/// Presses at `from`, moves the pointer to `to` far enough to drag, and lets go there.
pub(crate) fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let started = gpui_kit::point(from.x, from.y + gpui_kit::px(6.0));
    cx.simulate_mouse_move(started, MouseButton::Left, Modifiers::none());
    redraw(cx);
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    redraw(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    redraw(cx);
}

/// Drags `names` in from the file manager and lets go of them at `at`.
pub(crate) fn drop_files(cx: &mut VisualTestContext, at: Point<Pixels>, names: &[&str]) {
    drop_files_at(cx, at, names.iter().map(PathBuf::from).collect());
}

/// As [`drop_files`], for paths.
pub(crate) fn drop_files_at(cx: &mut VisualTestContext, at: Point<Pixels>, paths: Vec<PathBuf>) {
    let paths = ExternalPaths(paths.into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths,
    });
    redraw(cx);
    cx.simulate_event(FileDropEvent::Pending { position: at });
    redraw(cx);
    cx.simulate_event(FileDropEvent::Submit { position: at });
    redraw(cx);
}

/// A queue of one track, and the same queue once a track has gone in before it.
pub(crate) fn queue_and_one_put_ahead() -> [Arc<[Queued]>; 2] {
    let seed = seed();
    let queue = || Arc::clone(&seed.player.subscribe().borrow().queue);
    block_on(seed.player.enqueue_tracks(vec![track("x", "X", "1")], None)).expect("queued");
    let one = queue();
    let front = Some(one[0].id);
    block_on(
        seed.player
            .enqueue_tracks(vec![track("w", "W", "1")], front),
    )
    .expect("queued");
    [one, queue()]
}

/// Opens the context menu at `at` and picks the item that `down` presses of the arrow reach.
pub(crate) fn pick_from_menu(cx: &mut VisualTestContext, at: Point<Pixels>, down: usize) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in std::iter::repeat_n("down", down).chain(["enter"]) {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
}

/// The facts of the row called `name`.
pub(crate) fn row_named<'a>(tree: &'a Value, name: &str) -> &'a Value {
    of_role(tree, "Row")
        .into_iter()
        .find(|aria| aria["label"] == name)
        .unwrap_or_else(|| panic!("no row called {name:?} in {tree:#}"))
}

/// A state with the playlists `list`, one filled by a query, and `other`, in that tab order, and
/// the id of `other`.
pub(crate) fn playlists() -> (PlayerState, PlaylistId) {
    let seed = seed();
    let other = add_playlists(&seed);
    let state = seed.player.subscribe().borrow().clone();
    (state, other)
}

/// Makes the playlists of [`playlists`] after the seed's own, and gives the id of `other`.
pub(crate) fn add_playlists(seed: &Seed) -> PlaylistId {
    let query =
        aeri_player::Query::parse("title:a", &seed.player.fallbacks()).expect("the query parses");
    block_on(async {
        seed.player
            .create_autoplaylist("auto".to_owned(), query)
            .await?;
        seed.player.create_playlist("other".to_owned()).await
    })
    .expect("made")
}

/// Opens the context menu at `at` and picks from its `Add to playlist`, which is its first item:
/// `New playlist` when `after` is 0, else the playlist that many items after it.
pub(crate) fn add_to_playlist(cx: &mut VisualTestContext, at: Point<Pixels>, after: usize) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in ["down", "right"]
        .into_iter()
        .chain(std::iter::repeat_n("down", after))
        .chain(["enter"])
    {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
}

/// The models a widget reads, the entities behind them, and what the widget has sent.
pub(crate) struct Rig {
    pub(crate) models: Models,
    pub(crate) session: Entity<PlayerState>,
    pub(crate) playback: Entity<PlaybackState>,
    pub(crate) jobs: Entity<Arc<[Job]>>,
    pub(crate) viewed: Entity<Viewed>,
    pub(crate) made: Entity<Made>,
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
pub(crate) fn catalog() -> Vec<Arc<Track>> {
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

/// The part a tree chooses, in a test that has no tree.
pub(crate) fn tree_part() -> Part {
    Part::Tree(EntityId::from(1))
}

/// As [`tree_part`], for a search box.
pub(crate) fn search_part() -> Part {
    Part::Search(EntityId::from(2))
}

/// A library of `tracks`, as if each file had been read, with a folder, so that no view offers
/// to add one.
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
    .with_folders(vec!["/m".into()])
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
    let jobs: Entity<Arc<[Job]>> = app.update(|cx| cx.new(|_| Arc::from([])));
    let browse = app.update(|cx| {
        let (library, viewed) = (library.clone(), viewed.clone());
        cx.new(|cx| Browse::new(library, viewed, &Fallbacks::default(), cx))
    });
    let requests = app.update(|cx| cx.new(|_| Requests::default()));
    let made = app.update(|cx| cx.new(|_| None));
    app.update(|cx| crate::models::show_made(&made, &viewed, cx));
    let commands = Commands::recorded_by(move |command| log.borrow_mut().push(command));
    let sources = Sources {
        library: library.clone(),
        session: session.clone(),
        jobs: jobs.clone(),
        commands: commands.clone(),
        error: error.clone(),
    };
    let moved = app.update(|cx| cx.new(|cx| Moved::new(sources, cx)));
    let folders = app.update(|cx| {
        let (commands, library, error) = (commands.clone(), library.clone(), error.clone());
        cx.new(|cx| crate::folders::Folders::new(commands, library, error, cx))
    });
    let replay_gain = app.update(|cx| {
        cx.new(|_| crate::replay_gain::Scan::new(commands.clone(), jobs.clone(), error.clone()))
    });
    let models = Models {
        made: made.clone(),
        replay_gain,
        folders,
        library: library.clone(),
        browse: browse.clone(),
        requests: requests.clone(),
        session: session.clone(),
        playback: playback.clone(),
        jobs: jobs.clone(),
        viewed: viewed.clone(),
        fallbacks: Fallbacks::default(),
        settings: app.update(|cx| cx.new(|_| settings_state(FILES_FORMAT))),
        moved,
        commands,
        error,
    };
    Rig {
        models,
        session,
        playback,
        jobs,
        viewed,
        made,
        library,
        browse,
        requests,
        sent,
    }
}

/// The settings of a player whose file names moved files with `files_format`.
pub(crate) fn settings_state(files_format: &str) -> SettingsState {
    let settings = Settings {
        files_format: files_format.to_owned(),
        ..Settings::default()
    };
    SettingsState {
        saved: settings.clone(),
        running: settings,
        problem: None,
    }
}

/// A track of `length` seconds playing, `position` seconds in.
pub(crate) fn playing(position: u64, length: u64) -> PlaybackState {
    let mut track = Track::new(Source::File("playing.flac".into()));
    track.properties.duration = Some(Duration::from_secs(length));
    PlaybackState::Active {
        track: Arc::new(track),
        transport: aeri_core::Transport::Playing,
        position: Duration::from_secs(position),
        output: None,
    }
}

/// As [`rig`], with the library of [`catalog`].
pub(crate) fn browse_rig(app: &TestAppContext) -> Rig {
    rig_with_library(app, seed().state, PlaybackState::Stopped, catalog())
}

/// Binds the keys of the default keymap, as aeri starts.
pub(crate) fn bind_default_keys(app: &TestAppContext) {
    let keymap = aeri_layout::Keymap::parse(
        aeri_layout::DEFAULT_KEYS,
        &crate::actions::ids(),
        &crate::keys::CONTEXTS,
    )
    .expect("the default keys parse");
    app.update(|cx| crate::keys::bind(&keymap, cx).expect("the default keys are spelled right"));
}

/// The window drawing what `build` returns, once it is open.
pub(crate) fn opened<V: Render>(
    app: &TestAppContext,
    options: WindowOptions,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> AnyWindowHandle {
    let opening = app.update(|cx| open_window(options, cx, build));
    let (window, _) = app
        .foreground_executor()
        .block_test(opening)
        .expect("the window opens");
    window
}

/// A window holding nothing but what dialogs are opened over, with the default keys bound.
pub(crate) fn window_showing_nothing(app: &TestAppContext) -> &mut VisualTestContext {
    bind_default_keys(app);
    let window = opened(app, WindowOptions::default(), |window, cx| {
        let view = cx.new(|_| Empty);
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    cx
}

/// Clicks the middle of the element `id`.
pub(crate) fn click_id(cx: &mut VisualTestContext, id: &'static str) {
    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    });
    click(cx, at);
    redraw(cx);
}

/// Checks that the text `text`, longer than the area `view` that shows it, starts at its top and
/// that the keys reach its end and come back.
pub(crate) fn assert_read_to_its_end_by_key(
    cx: &mut VisualTestContext,
    view: &'static str,
    text: &'static str,
) {
    let bounds = |cx: &mut VisualTestContext, id: &'static str| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        })
    };
    let area = bounds(cx, view);
    let start = bounds(cx, text);
    assert!(start.bottom() > area.bottom(), "{start:?} fits {area:?}");

    tap(cx, "down");
    let line = start.top() - bounds(cx, text).top();
    assert!(line > gpui_kit::px(0.0), "down moves nothing");
    tap(cx, "up");
    assert_eq!(bounds(cx, text), start);
    tap(cx, "pagedown");
    let page = start.top() - bounds(cx, text).top();
    assert!(
        page > line && page < area.size.height,
        "{page:?} of {area:?}"
    );
    tap(cx, "pageup");
    assert_eq!(bounds(cx, text), start);
    tap(cx, "end");
    let end = bounds(cx, text);
    assert!(end.bottom() <= area.bottom(), "{end:?} in {area:?}");
    tap(cx, "home");
    assert_eq!(bounds(cx, text), start);
}

/// A playing track whose title is wider than any bar under test.
pub(crate) fn playing_a_long_title() -> PlaybackState {
    let mut state = playing(5, 125);
    if let PlaybackState::Active { track, .. } = &mut state {
        let title = "a very long title ".repeat(20);
        Arc::make_mut(track).tags = std::iter::once(("TITLE".into(), Arc::from(title))).collect();
    }
    state
}

/// Checks that each of `ids` is drawn whole inside a window 800 pixels wide.
pub(crate) fn assert_inside_a_narrow_window(cx: &mut VisualTestContext, ids: &[&'static str]) {
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(800.0), gpui_kit::px(200.0)));
    redraw(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        let width = window.viewport_size().width;
        for &id in ids {
            let bounds = window.find(id).bounds();
            assert!(bounds.size.width > gpui_kit::px(30.0), "{id}: {bounds:?}");
            assert!(bounds.right() <= width, "{id}: {bounds:?} in {width:?}");
        }
    });
}

/// The accessibility tree of the window's last frame.
pub(crate) fn tree(cx: &mut VisualTestContext) -> Value {
    cx.simulate_accessibility_activation();
    redraw(cx);
    cx.update(|window, _| window.refresh());
    redraw(cx);
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree");
    serde_json::from_str(&json).expect("the tree is JSON")
}

/// The accessibility facts of every node with `role`.
pub(crate) fn of_role<'a>(tree: &'a Value, role: &str) -> Vec<&'a Value> {
    tree["nodes"]
        .as_object()
        .expect("nodes")
        .values()
        .map(|node| &node["aria"])
        .filter(|aria| aria["role"] == role)
        .collect()
}

/// The facts of the node a screen reader is told has the focus.
pub(crate) fn reported_focus(tree: &Value) -> &Value {
    let id = tree["active_descendant_focus"]
        .as_str()
        .or_else(|| tree["gpui_focus"].as_str())
        .expect("something has the focus");
    &tree["nodes"][id]["aria"]
}

/// What a screen reader calls each node with `role`: its label, or for a `Label`, its value.
pub(crate) fn names(tree: &Value, role: &str) -> Vec<String> {
    let mut names: Vec<String> = of_role(tree, role)
        .into_iter()
        .map(|aria| name_of(aria).to_owned())
        .collect();
    names.sort();
    names
}

fn name_of(aria: &Value) -> &str {
    let named = aria["label"].as_str().or_else(|| aria["value"].as_str());
    named.unwrap_or_default()
}

/// The value, minimum and maximum the window's one slider says it has.
pub(crate) fn slider_value(cx: &mut VisualTestContext) -> (f64, f64, f64) {
    let tree = tree(cx);
    let &[slider] = of_role(&tree, "Slider").as_slice() else {
        panic!("one slider in {tree:#}");
    };
    let fact = |name: &str| {
        slider[name]
            .as_f64()
            .unwrap_or_else(|| panic!("no {name} in {slider:#}"))
    };
    (
        fact("numeric_value"),
        fact("min_numeric_value"),
        fact("max_numeric_value"),
    )
}

/// Presses Tab until the focus is back where the first press put it, and gives the role and name
/// of everything it stopped at on the way.
pub(crate) fn tab_round(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    let mut stops = Vec::new();
    for _ in 0..40 {
        cx.simulate_keystrokes("tab");
        redraw(cx);
        let tree = tree(cx);
        let focused = reported_focus(&tree);
        let fact = |name: &str| focused[name].as_str().unwrap_or_default().to_owned();
        let stop = (fact("role"), fact("label"));
        if stops.first() == Some(&stop) {
            return stops;
        }
        stops.push(stop);
    }
    panic!("Tab never comes back round: {stops:?}");
}

/// The name of each open dialog, which is its title, then every text drawn and visible.
pub(crate) fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        let dialogs = window.find_all_by_role(Role::Dialog);
        let titles = dialogs
            .iter()
            .filter_map(|dialog| dialog.label().map(str::to_owned));
        let texts = gpui_kit::base::test_support::texts(window);
        let texts = texts
            .iter()
            .filter(|text| text.visible())
            .map(|text| text.text().to_owned());
        titles.chain(texts).collect()
    })
}

/// The label of the button `id`, if it is drawn.
pub(crate) fn button(cx: &mut VisualTestContext, id: &'static str) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .map(|button| button.label().expect("a label").to_string())
    })
}

/// A window root with the context and the resting focus the whole window has, holding `view`.
pub(crate) struct Rooted {
    view: gpui_kit::AnyView,
    focus: gpui_kit::FocusHandle,
}

impl Rooted {
    pub(crate) fn new(view: gpui_kit::AnyView, window: &mut Window, cx: &mut App) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { view, focus }
    }
}

impl Render for Rooted {
    fn render(
        &mut self,
        _: &mut Window,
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
