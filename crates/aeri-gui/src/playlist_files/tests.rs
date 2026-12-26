//! The `+` menu and a tab's menu, over a real player, with the system's dialogs simulated.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use aeri_core::PlaybackState;
use aeri_player::PlayerState;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext,
};
use tokio::sync::watch;

use crate::commands::{Commands, LastError};
use crate::testing::{Library, Rig, block_on, click, redraw, rig, stored_position};
use crate::widget::Widget as _;
use crate::widgets::tabs::PlaylistTabs;

struct Harness {
    rig: Rig,
    library: PathBuf,
    state: watch::Receiver<PlayerState>,
    directory: tempfile::TempDir,
}

impl Harness {
    fn playlists(&self) -> Vec<(String, usize)> {
        self.state
            .borrow()
            .playlists
            .iter()
            .map(|list| (list.name().to_owned(), list.len()))
            .collect()
    }

    fn error(&self, cx: &VisualTestContext) -> LastError {
        cx.read_entity(&self.rig.models.error, |error, _| error.clone())
    }

    fn database_directory(&self) -> &std::path::Path {
        self.directory.path()
    }

    /// Writes a file beside the music.
    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.library.join(name);
        fs_err::write(&path, text).expect("written");
        path
    }
}

/// The tabs over a player that has scanned `a.flac` and `b.flac` and holds no playlist.
fn harness(app: &mut TestAppContext) -> (Harness, &mut VisualTestContext) {
    holding(app, &[])
}

/// As [`harness`], with the playlist `mine` holding `names`, or none when there are no names.
fn holding<'a>(
    app: &'a mut TestAppContext,
    names: &[&str],
) -> (Harness, &'a mut VisualTestContext) {
    over(app, |library| {
        if !names.is_empty() {
            library.hold(names);
        }
    })
}

/// As [`harness`], with an autoplaylist filled by `query`.
fn holding_query<'a>(
    app: &'a mut TestAppContext,
    query: &str,
) -> (Harness, &'a mut VisualTestContext) {
    over(app, |library| {
        let query = aeri_player::Query::parse(query, &library.player.fallbacks()).expect("parses");
        block_on(library.player.create_autoplaylist("auto".to_owned(), query)).expect("made");
    })
}

fn over(
    app: &mut TestAppContext,
    set_up: impl FnOnce(&Library),
) -> (Harness, &mut VisualTestContext) {
    // The answers come from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    let fixture = "cover-embedded.flac";
    let library = Library::new(&[
        ("a.flac", fixture),
        ("b.flac", fixture),
        (" c.flac", fixture),
    ]);
    set_up(&library);
    let root = library.path("");
    let state = library.player.subscribe();
    let mut rig = rig(app, state.borrow().clone(), PlaybackState::Stopped);
    rig.models.commands =
        app.update(|_| Commands::to(library.player, rig.models.error.clone(), rig.made.clone()));
    let models = rig.models.clone();
    let (_, cx) = app.add_window_view(|window, cx| PlaylistTabs::new((), &models, window, cx));
    redraw(cx);
    let harness = Harness {
        rig,
        library: root,
        state,
        directory: library.directory,
    };
    (harness, cx)
}

/// Runs the app until the import says how it went, which it does even when nothing went wrong.
/// The player answers from threads of its own, which the test scheduler does not wait for.
fn imported(cx: &mut VisualTestContext, error: &Entity<LastError>) {
    let said = Rc::new(Cell::new(false));
    let saying = Rc::clone(&said);
    cx.update(|_, cx| cx.observe(error, move |_, _| saying.set(true)).detach());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !said.get() {
        assert!(Instant::now() < deadline, "the import never ended");
        cx.run_until_parked();
        std::thread::yield_now();
    }
    redraw(cx);
}

/// Chooses `Import playlist…` in the `+` menu, and answers the dialog with `files`.
fn import(harness: &Harness, cx: &mut VisualTestContext, files: Option<Vec<PathBuf>>) {
    let error = &harness.rig.models.error;
    let at = cx
        .debug_bounds("add-menu")
        .expect("the plus is drawn")
        .center();
    click(cx, at);
    redraw(cx);
    for key in ["down", "down", "down", "enter"] {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
    let canceled = files.is_none();
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        files
    });
    redraw(cx);
    if !canceled {
        imported(cx, error);
    }
}

#[gpui_kit::test]
fn several_files_make_several_playlists(app: &mut TestAppContext) {
    let (harness, cx) = harness(app);
    let one = harness.write("one.m3u", "a.flac\n");
    let two = harness.write("two.m3u8", "a.flac\nb.flac\n");

    import(&harness, cx, Some(vec![one, two]));

    assert_eq!(
        harness.playlists(),
        [("one".to_owned(), 1), ("two".to_owned(), 2)]
    );
    assert_eq!(harness.error(cx), None);
}

#[gpui_kit::test]
fn canceling_the_import_does_nothing(app: &mut TestAppContext) {
    let (harness, cx) = harness(app);

    import(&harness, cx, None);

    assert_eq!(harness.playlists(), []);
    assert_eq!(harness.error(cx), None);
}

#[gpui_kit::test]
fn lines_left_out_are_named_with_their_file(app: &mut TestAppContext) {
    let (harness, cx) = harness(app);
    let mixed = harness.write("mixed.m3u", "a.flac\nhttp://example.com/x.mp3\n");
    let text = harness.write("notes.txt", "a.flac\n");

    import(&harness, cx, Some(vec![text, mixed]));

    assert_eq!(harness.playlists(), [("mixed".to_owned(), 1)]);
    let said = harness.error(cx).expect("something is said");
    assert!(
        said.contains("notes.txt") && said.contains("not an M3U"),
        "{said}"
    );
    assert!(
        said.contains("mixed.m3u: line 2 is a URL") && said.contains("http://example.com/x.mp3"),
        "{said}"
    );
}

/// Chooses the export item of the first tab's menu, which is `down` presses of the arrow from
/// the top, and answers the dialog with `to`.
fn export(cx: &mut VisualTestContext, down: usize, to: Option<PathBuf>) {
    let at = cx.debug_bounds("tab-0").expect("the tab is drawn").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(cx);
    for key in std::iter::repeat_n("down", down).chain(["enter"]) {
        cx.simulate_keystrokes(key);
        redraw(cx);
    }
    cx.simulate_new_path_selection(|_| to);
    redraw(cx);
}

/// The item of an ordinary playlist's menu, and of an autoplaylist's.
const EXPORT: usize = 3;
const EXPORT_AUTO: usize = 4;

fn read(path: &std::path::Path) -> Option<String> {
    fs_err::read_to_string(path).ok()
}

/// The paths a written playlist lists.
fn listed(path: &std::path::Path) -> Vec<String> {
    read(path)
        .expect("written")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[gpui_kit::test]
fn a_playlist_is_exported_to_the_chosen_file(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["b.flac", "a.flac"]);
    let to = harness.library.join("out.m3u8");

    export(cx, EXPORT, Some(to.clone()));

    assert_eq!(listed(&to), ["b.flac", "a.flac"]);
    assert_eq!(harness.error(cx), None);
}

#[gpui_kit::test]
fn an_autoplaylist_is_exported_too(app: &mut TestAppContext) {
    let (harness, cx) = holding_query(app, "filename:a");
    let to = harness.library.join("out.m3u8");

    export(cx, EXPORT_AUTO, Some(to.clone()));

    assert_eq!(listed(&to), ["a.flac"]);
}

#[gpui_kit::test]
fn canceling_the_export_writes_nothing(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac"]);

    export(cx, EXPORT, None);

    assert_eq!(harness.error(cx), None);
}

#[gpui_kit::test]
fn a_file_the_dialog_named_is_replaced(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac"]);
    let to = harness.write("out.M3U", "old\n");

    export(cx, EXPORT, Some(to.clone()));

    assert_eq!(listed(&to), ["a.flac"]);
}

#[gpui_kit::test]
fn a_name_without_an_extension_gets_one(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac"]);

    export(cx, EXPORT, Some(harness.library.join("out.backup")));

    assert_eq!(listed(&harness.library.join("out.backup.m3u8")), ["a.flac"]);
    assert_eq!(read(&harness.library.join("out.backup")), None);
}

#[gpui_kit::test]
fn a_file_the_dialog_did_not_name_is_not_replaced(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac"]);
    let there = harness.write("out.m3u8", "old\n");

    export(cx, EXPORT, Some(harness.library.join("out")));

    assert_eq!(read(&there).as_deref(), Some("old\n"));
    let said = harness.error(cx).expect("something is said");
    assert!(
        said.contains("out.m3u8") && said.contains("already exists"),
        "{said}"
    );
}

#[gpui_kit::test]
fn entries_that_could_not_be_written_are_named(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac", " c.flac"]);
    let to = harness.library.join("out.m3u8");

    export(cx, EXPORT, Some(to.clone()));

    assert_eq!(listed(&to), ["a.flac"]);
    let said = harness.error(cx).expect("something is said");
    assert!(
        said.contains("out.m3u8") && said.contains(" c.flac"),
        "{said}"
    );
}

#[gpui_kit::test]
fn quitting_waits_for_an_export_and_then_lets_go_of_the_player(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac"]);
    let to = harness.library.join("out.m3u8");
    let playlist = harness.state.borrow().playlists[0].id();
    let commands = harness.rig.models.commands.clone();
    // Not run yet, as when the window closes right after the dialog.
    let export = cx.update(|_, cx| commands.export_playlist(playlist, to.clone(), true, cx));

    commands.release();

    assert_eq!(listed(&to), ["a.flac"]);
    // Opens only once the last handle is gone.
    stored_position(harness.database_directory());
    drop(export);
}

#[gpui_kit::test]
fn quitting_waits_for_every_export_still_to_run(app: &mut TestAppContext) {
    let (harness, cx) = holding(app, &["a.flac"]);
    let (first, second) = (
        harness.library.join("first.m3u8"),
        harness.library.join("second.m3u8"),
    );
    let playlist = harness.state.borrow().playlists[0].id();
    let commands = &harness.rig.models.commands;
    let exports = cx.update(|_, cx| {
        [&first, &second].map(|to| commands.export_playlist(playlist, to.clone(), true, cx))
    });

    commands.release();

    assert_eq!(listed(&first), ["a.flac"]);
    assert_eq!(listed(&second), ["a.flac"]);
    drop(exports);
}

#[test]
fn a_dialog_that_cannot_open_is_said_with_its_cause() {
    assert_eq!(
        super::no_dialog(&"no portal"),
        "cannot open the file dialog: no portal"
    );
}

#[test]
fn the_suggested_name_is_the_playlists_with_no_separator() {
    assert_eq!(super::suggested_name("AC/DC live"), "AC-DC live.m3u8");
}
