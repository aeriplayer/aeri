//! The message in `status` and its dialog, in a headless window, over a player that answers.

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use aeri_core::{PlaybackState, Source};
use aeri_player::{FakeSink, Job, JobKind, Player};
use aeri_script::{Fallbacks, Format};
use gpui_kit::base::test_support::{self, TextSnapshot};
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, ElementId, Modifiers, TestAppContext, VisualTestContext, WindowOptions, px,
};

use super::{Moved, Sources};
use crate::testing::{
    FAILURE, Library, Rig, Rooted, assert_inside_a_narrow_window, block_on, playing_a_long_title,
    redraw, rig, seed,
};
use crate::widget::Widget as _;
use crate::widgets::status::Status;

/// Two fixtures that hold different audio.
const SONG: &str = "id3v24-multi-artist.mp3";
const OTHER: &str = "no-tags.flac";

type Shared = Rc<RefCell<Option<Player>>>;

/// A `status` bar over `player`, which answers what is asked about moved files.
fn status<'a>(
    app: &'a TestAppContext,
    rig: &mut Rig,
    player: &Shared,
) -> &'a mut VisualTestContext {
    rig.models.commands = rig
        .models
        .commands
        .clone()
        .answering_moves(Rc::clone(player));
    status_as_it_is(app, rig)
}

/// A `status` bar over the commands `rig` has now.
fn status_as_it_is<'a>(app: &'a TestAppContext, rig: &mut Rig) -> &'a mut VisualTestContext {
    let sources = Sources {
        library: rig.models.library.clone(),
        session: rig.models.session.clone(),
        jobs: rig.models.jobs.clone(),
        commands: rig.models.commands.clone(),
        error: rig.models.error.clone(),
    };
    rig.models.moved = app.update(|cx| cx.new(|cx| Moved::new(sources, cx)));
    let models = rig.models.clone();
    let format = Format::parse("{title}", &Fallbacks::default()).expect("a format");
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| Status::new(format, &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    cx
}

fn shared(library: &Library) -> Shared {
    Rc::new(RefCell::new(Some(library.player.clone())))
}

/// Hands the window the library as it is now, as the player would.
fn publish(rig: &Rig, library: &Library, cx: &mut VisualTestContext) {
    let now = library.player.library().borrow().clone();
    rig.library.update(cx, |library, cx| {
        *library = now;
        cx.notify();
    });
    redraw(cx);
}

fn has(cx: &mut VisualTestContext, id: impl Into<ElementId>) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

fn press(cx: &mut VisualTestContext, id: impl Into<ElementId>) {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    redraw(cx);
}

fn is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

fn shown_error(rig: &Rig, cx: &VisualTestContext) -> Option<String> {
    cx.read_entity(&rig.models.error, |error, _| {
        error.as_ref().map(ToString::to_string)
    })
}

/// The dialog open over a `status` bar whose matches are found, but cannot be accepted or
/// dismissed.
fn unchangeable<'a>(
    app: &'a TestAppContext,
    rig: &mut Rig,
    library: &Library,
) -> &'a mut VisualTestContext {
    rig.models.commands = rig
        .models
        .commands
        .clone()
        .answering_moves(shared(library))
        .failing_to_change_moves();
    let cx = status_as_it_is(app, rig);
    press(cx, "review-moved");
    cx
}

#[gpui_kit::test]
fn a_search_for_moved_files_that_fails_says_why(app: &TestAppContext) {
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    rig.models.commands = rig.models.commands.clone().failing_to_find_moves();

    let cx = status_as_it_is(app, &mut rig);

    assert_eq!(shown_error(&rig, cx).as_deref(), Some(FAILURE));
}

#[gpui_kit::test]
fn a_failure_to_accept_matches_says_why(app: &TestAppContext) {
    let (library, _) = renamed();
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = unchangeable(app, &mut rig, &library);

    press(cx, "accept-moved");

    assert_eq!(shown_error(&rig, cx).as_deref(), Some(FAILURE));
}

#[gpui_kit::test]
fn a_failure_to_dismiss_matches_says_why(app: &TestAppContext) {
    let (library, _) = renamed();
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = unchangeable(app, &mut rig, &library);

    press(cx, "dismiss-moved");

    assert_eq!(shown_error(&rig, cx).as_deref(), Some(FAILURE));
}

/// The paths the playlist's entries have, in order.
fn held(player: &Player) -> Vec<PathBuf> {
    player.subscribe().borrow().playlists[0]
        .entries()
        .iter()
        .map(|entry| match &entry.track.source {
            Source::File(path) => path.clone(),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// A library of two held tracks, whose folder has been renamed and scanned.
fn renamed() -> (Library, [PathBuf; 2]) {
    let mut library = Library::new(&[("a.mp3", SONG), ("b.flac", OTHER)]);
    library.hold(&["a.mp3", "b.flac"]);
    let old = ["a.mp3", "b.flac"].map(|name| library.path(name));
    library.rename_root("renamed");
    (library, old)
}

#[gpui_kit::test]
fn the_message_appears_after_a_scan_that_leaves_doubtful_matches(app: &TestAppContext) {
    let mut library = Library::new(&[("a.mp3", SONG)]);
    library.hold(&["a.mp3"]);
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    assert!(!has(cx, "review-moved"));

    library.rename_root("renamed");
    publish(&rig, &library, cx);

    assert!(has(cx, "review-moved"));
}

#[gpui_kit::test]
fn accepting_puts_the_tracks_back_and_leaves_what_was_left_out(app: &TestAppContext) {
    let (library, [_, left]) = renamed();
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");

    // The rows are the two folders, then the two tracks in path order.
    press(cx, ("moved-track", 1_usize));
    press(cx, "accept-moved");

    assert!(!is_open(cx));
    assert_eq!(held(&library.player), [library.path("a.mp3"), left]);
    assert!(
        has(cx, "review-moved"),
        "the one left out is still mentioned"
    );
}

#[gpui_kit::test]
fn a_group_left_out_moves_none_of_its_tracks(app: &TestAppContext) {
    let (library, old) = renamed();
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");

    press(cx, ("moved-group", 0_usize));
    press(cx, "accept-moved");

    assert!(is_open(cx), "there is nothing to accept");
    assert_eq!(held(&library.player), old);
}

#[gpui_kit::test]
fn a_choice_between_several_candidates_is_kept_to(app: &TestAppContext) {
    let library = Library::new(&[("song.mp3", SONG)]);
    library.hold(&["song.mp3"]);
    for copy in ["one.mp3", "two.mp3"] {
        fs_err::copy(library.path("song.mp3"), library.path(copy)).expect("copied");
    }
    let root = library.path("");
    block_on(library.player.scan(root.clone())).expect("scanned");
    fs_err::remove_file(library.path("song.mp3")).expect("removed");
    block_on(library.player.scan(root)).expect("scanned");
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");

    press(cx, "accept-moved");
    assert!(is_open(cx), "nothing is accepted without a choice");

    // The rows are the two folder lines, the track, and then its candidates.
    press(cx, ("moved-candidate", 4_usize));
    press(cx, "accept-moved");

    assert_eq!(held(&library.player), [library.path("two.mp3")]);
    let error = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(error, None, "every track asked for was moved");
}

#[gpui_kit::test]
fn dismissed_tracks_stay_unmentioned_until_found_and_lost_again(app: &TestAppContext) {
    let (library, [old, _]) = renamed();
    let (found, new) = (old.parent().expect("a folder"), library.path(""));
    let player = shared(&library);
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &player);
    press(cx, "review-moved");

    press(cx, "dismiss-moved");

    assert!(!is_open(cx));
    assert!(!has(cx, "review-moved"));

    // A restart: another player on the same database, once every handle on this one is gone.
    let Library {
        directory,
        player: last,
        ..
    } = library;
    drop((player.borrow_mut().take(), last));
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let database = directory.path().join("library.db");
    let restarted = Player::with_fake_sink(sink, 7, &database).expect("opens");
    player.replace(Some(restarted.clone()));
    let cx = status(app, &mut rig, &player);

    assert!(!has(cx, "review-moved"), "still dismissed");
    let listed = block_on(restarted.doubtful_matches()).expect("lists");
    assert_eq!(listed.len(), 2, "`aeri reconnect` still lists them");

    fs_err::rename(&new, found).expect("renamed back");
    block_on(restarted.scan(found.to_path_buf())).expect("scanned");
    fs_err::rename(found, &new).expect("renamed again");
    block_on(restarted.scan(new)).expect("scanned");
    let now = restarted.library().borrow().clone();
    rig.library.update(cx, |library, cx| {
        *library = now;
        cx.notify();
    });
    redraw(cx);

    assert!(has(cx, "review-moved"));
}

#[gpui_kit::test]
fn a_match_that_is_gone_by_the_time_it_is_accepted_is_said_to_be_left(app: &TestAppContext) {
    let (library, _) = renamed();
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");
    fs_err::remove_file(library.path("b.flac")).expect("removed");

    press(cx, "accept-moved");

    let error = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(
        error.as_deref(),
        Some("1 of 2 tracks were not reconnected: the files have changed since")
    );
}

#[gpui_kit::test]
fn a_file_chosen_for_a_second_track_is_taken_from_the_first(app: &TestAppContext) {
    let library = Library::new(&[("one.mp3", SONG), ("two.mp3", SONG)]);
    library.hold(&["one.mp3", "two.mp3"]);
    for copy in ["a.mp3", "b.mp3"] {
        fs_err::copy(library.path("one.mp3"), library.path(copy)).expect("copied");
    }
    let root = library.path("");
    block_on(library.player.scan(root.clone())).expect("scanned");
    for old in ["one.mp3", "two.mp3"] {
        fs_err::remove_file(library.path(old)).expect("removed");
    }
    block_on(library.player.scan(root)).expect("scanned");
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");

    // The rows are the two folder lines, then each track followed by its two candidates.
    press(cx, ("moved-candidate", 3_usize));
    press(cx, ("moved-candidate", 6_usize));
    press(cx, "accept-moved");

    assert_eq!(
        held(&library.player),
        [library.path("one.mp3"), library.path("a.mp3")]
    );
}

#[gpui_kit::test]
fn nothing_is_asked_while_a_scan_runs(app: &TestAppContext) {
    let mut library = Library::new(&[("a.mp3", SONG)]);
    library.hold(&["a.mp3"]);
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    let scan = Job::new(JobKind::Scan {
        root: library.path(""),
    });
    rig.jobs.update(cx, |jobs, cx| {
        *jobs = vec![scan].into();
        cx.notify();
    });

    library.rename_root("renamed");
    publish(&rig, &library, cx);
    assert!(!has(cx, "review-moved"));

    rig.jobs.update(cx, |jobs, cx| {
        *jobs = Vec::new().into();
        cx.notify();
    });
    redraw(cx);
    assert!(has(cx, "review-moved"));
}

#[gpui_kit::test]
fn a_track_that_leaves_every_playlist_is_no_longer_mentioned(app: &TestAppContext) {
    let (library, _) = renamed();
    let state = library.player.subscribe().borrow().clone();
    let mut rig = rig(app, state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    assert!(has(cx, "review-moved"));

    let playlist = library.player.subscribe().borrow().playlists[0].id();
    block_on(library.player.delete_playlist(playlist)).expect("deleted");
    let now = library.player.subscribe().borrow().clone();
    rig.session.update(cx, |session, cx| {
        *session = now;
        cx.notify();
    });
    redraw(cx);

    assert!(!has(cx, "review-moved"));
}

#[gpui_kit::test]
fn candidates_are_indented_under_their_track_and_a_long_list_scrolls(app: &TestAppContext) {
    let names: Vec<String> = (0..8).map(|at| format!("{at}.flac")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), OTHER)).collect();
    let mut library = Library::new(&files);
    library.hold(&names.iter().map(String::as_str).collect::<Vec<_>>());
    library.rename_root("renamed");
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));

    press(cx, "review-moved");

    let left = |cx: &mut VisualTestContext, id: (&'static str, usize)| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).map(|found| found.bounds().origin.x)
        })
    };
    let track = left(cx, ("moved-track", 0)).expect("the first track");
    let candidate = left(cx, ("moved-candidate", 3)).expect("its first candidate");
    assert!(candidate > track);
    // Eight tracks of eight candidates each are more rows than half a window holds.
    assert_eq!(left(cx, ("moved-candidate", 61)), None);
}

/// Whether the element `id` ends inside the dialog, however long what it shows is.
fn fits(cx: &mut VisualTestContext, id: (&'static str, usize)) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        let dialog = window.find("surface").bounds();
        let found = window.find(id).bounds();
        found.size.width > px(0.0) && found.right() <= dialog.right()
    })
}

#[gpui_kit::test]
fn a_long_folder_is_cut_to_the_width_of_the_dialog(app: &TestAppContext) {
    let name = format!("{}/a.mp3", "shared-".repeat(20));
    let mut library = Library::new(&[(&name, SONG)]);
    library.hold(&[&name]);
    library.rename_root(&"renamed-".repeat(20));
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));

    press(cx, "review-moved");

    assert!(fits(cx, ("moved-group", 0)));
}

#[gpui_kit::test]
fn a_long_candidate_path_is_cut_to_the_width_of_the_dialog(app: &TestAppContext) {
    let folder = "shared-".repeat(20);
    let name = |file: &str| format!("{folder}/{file}");
    let library = Library::new(&[(&name("song.mp3"), SONG)]);
    library.hold(&[&name("song.mp3")]);
    for copy in ["one.mp3", "two.mp3"] {
        fs_err::copy(library.path(&name("song.mp3")), library.path(&name(copy))).expect("copied");
    }
    let root = library.path("");
    block_on(library.player.scan(root.clone())).expect("scanned");
    fs_err::remove_file(library.path(&name("song.mp3"))).expect("removed");
    block_on(library.player.scan(root)).expect("scanned");
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));

    press(cx, "review-moved");

    // The rows are the two folder lines, the track, and then its candidates.
    assert!(fits(cx, ("moved-candidate", 3)));
}

#[gpui_kit::test]
fn the_new_folder_is_on_a_line_under_the_old_one(app: &TestAppContext) {
    let (library, _) = renamed();
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));

    press(cx, "review-moved");

    cx.update(|window, cx| {
        window.render_frame(cx);
        let [old, arrow, new] = [("moved-old", 0), ("moved-arrow", 1), ("moved-new", 1)]
            .map(|id: (&'static str, usize)| window.find(id).bounds());
        assert!(new.top() > old.bottom());
        assert_eq!(arrow.left(), old.left());
    });
}

/// Every text drawn now, each whole, however much of it is cut off.
fn texts(cx: &mut VisualTestContext) -> Vec<TextSnapshot> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        test_support::texts(window)
    })
}

/// A library whose one held file, in a folder since renamed, has had `added` put into its long
/// name. Returns its old and new paths, and what the names share.
fn retitled_file(added: &str) -> (Library, [PathBuf; 2], String) {
    let shared = "A Title That Goes On ".repeat(5);
    let (old, new) = (format!("{shared}.flac"), format!("{shared}{added}.flac"));
    let mut library = Library::new(&[(&old, OTHER)]);
    library.hold(&[&old]);
    let was = library.path(&old);
    fs_err::rename(&was, library.path(&new)).expect("renamed");
    library.rename_root("renamed");
    let now = library.path(&new);
    (library, [was, now], shared)
}

#[gpui_kit::test]
fn long_names_are_shown_from_near_where_they_part(app: &TestAppContext) {
    let (library, _, alike) = retitled_file("(2024 Remaster)");
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));

    press(cx, "review-moved");

    let end = &alike[alike.len() - 20..];
    let drawn = texts(cx);
    let [old, new] = [".flac", "(2024 Remaster).flac"].map(|rest| {
        let name = format!("…{end}{rest}");
        let found = drawn.iter().find(|text| text.text() == name);
        found.expect("the name is drawn").bounds()
    });
    // Each on its own line, in one column, so that the two read against each other.
    assert!(new.top() >= old.bottom());
    assert_eq!(new.left(), old.left());
    // The rows are the two folder lines, the old name, and the new one.
    assert!(fits(cx, ("moved-new-name", 3)));
}

#[gpui_kit::test]
fn resting_the_pointer_on_a_new_name_shows_both_paths_whole(app: &TestAppContext) {
    let (library, [old, new], alike) = retitled_file("(2024 Remaster)");
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");
    crate::testing::settle(cx);
    let end = &alike[alike.len() - 20..];
    let whole = format!("{}\n→ {}", old.display(), new.display());

    for name in [
        format!("…{end}.flac"),
        format!("…{end}(2024 Remaster).flac"),
    ] {
        let drawn = texts(cx);
        let found = drawn.iter().find(|text| text.text() == name);
        let at = found.expect("the name is drawn").bounds().center();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.executor().advance_clock(Duration::from_secs(2));
        redraw(cx);

        let drawn = texts(cx);
        assert!(drawn.iter().any(|text| text.text() == whole), "{name:?}");
    }
}

#[gpui_kit::test]
fn enter_as_the_dialog_opens_dismisses_and_moves_nothing(app: &TestAppContext) {
    let (library, _, _) = retitled_file("(2024 Remaster)");
    let before = held(&library.player);
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = status(app, &mut rig, &shared(&library));
    press(cx, "review-moved");

    cx.simulate_keystrokes("enter");
    redraw(cx);

    assert!(is_open(cx));
    assert_eq!(held(&library.player), before);
    assert!(has(cx, "review-moved"));
}

#[gpui_kit::test]
fn a_long_track_text_leaves_the_button_of_moved_files_inside_the_bar(app: &TestAppContext) {
    let (library, _) = renamed();
    let mut rig = rig(app, seed().state, playing_a_long_title());
    let cx = status(app, &mut rig, &shared(&library));

    assert_inside_a_narrow_window(cx, &["review-moved"]);
}
