//! The preview in a headless window, over commands that are recorded and answered by the test.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use aeri_core::{
    ChangeSet, FileChange, FileStamp, FolderNote, StayReason, StayingFile, Tags, Tally,
};
use aeri_player::{
    ApplyError, ApplyReport, CheckReport, Job, JobKind, LibraryError, PlayerError, Stopper,
};
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Entity, Pixels, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, px,
};

use crate::actions::Quit;
use crate::commands::{Commands, Review};
use crate::testing::{
    Library, PAUSED_AT, block_on, button, click, click_id, hold_enter, key_down, key_up, labels,
    of_role, pause_part_way, redraw, release_enter, reported_focus, stored_position, tab_round,
    tap, tree, window_showing_nothing,
};
use crate::tokens;

fn tags(pairs: &[(&str, &str)]) -> Tags {
    pairs
        .iter()
        .map(|&(name, value)| (name.into(), Arc::from(value)))
        .collect()
}

fn change(path: &str, before: &[(&str, &str)], after: &[(&str, &str)]) -> FileChange {
    let stamp = FileStamp {
        size: 1,
        modified: SystemTime::UNIX_EPOCH,
    };
    FileChange::tags(PathBuf::from(path), stamp, tags(before), tags(after)).expect("they differ")
}

fn changes(files: impl IntoIterator<Item = FileChange>) -> ChangeSet {
    ChangeSet::new(files).expect("each path once")
}

fn two_files() -> ChangeSet {
    changes([
        change(
            "/m/a.flac",
            &[("TITLE", "One"), ("ALBUM", "Same")],
            &[("TITLE", "1"), ("ALBUM", "Same")],
        ),
        change(
            "/m/b.flac",
            &[("ARTIST", "Ann"), ("ARTIST", "Bo")],
            &[("ARTIST", "Cy"), ("GENRE", "a\nb")],
        ),
    ])
}

type Calls = Rc<RefCell<Vec<Review>>>;

/// What the test player answers. `None` is an answer that never comes.
#[derive(Default)]
struct Answers {
    check: Option<Result<CheckReport, PlayerError>>,
    apply: Option<Result<ApplyReport, PlayerError>>,
}

fn checked(report: CheckReport) -> Answers {
    Answers {
        check: Some(Ok(report)),
        ..Answers::default()
    }
}

/// A window with the preview of `changes` open, and what it asked of the player.
fn harness(
    app: &TestAppContext,
    changes: ChangeSet,
    answers: Answers,
) -> (Calls, &mut VisualTestContext) {
    let (calls, _jobs, cx) = harness_with_jobs(app, changes, answers);
    (calls, cx)
}

/// As [`harness`], with the list of jobs the preview reads.
fn harness_with_jobs(
    app: &TestAppContext,
    changes: ChangeSet,
    answers: Answers,
) -> (Calls, Entity<Arc<[Job]>>, &mut VisualTestContext) {
    let calls = Calls::default();
    let sent = Rc::clone(&calls);
    let commands = Commands::recorded_by(move |command| panic!("sent {command:?}")).reviewing(
        answers.check,
        answers.apply,
        sent,
    );
    let jobs: Entity<Arc<[Job]>> = app.update(|cx| cx.new(|_| Arc::from([])));
    let cx = open_with_jobs(app, changes, &commands, &jobs);
    (calls, jobs, cx)
}

/// A window with the preview of `changes` open over `commands`.
fn open_preview<'a>(
    app: &'a TestAppContext,
    changes: ChangeSet,
    commands: &Commands,
) -> &'a mut VisualTestContext {
    let jobs = app.update(|cx| cx.new(|_| Arc::from([])));
    open_with_jobs(app, changes, commands, &jobs)
}

fn open_with_jobs<'a>(
    app: &'a TestAppContext,
    changes: ChangeSet,
    commands: &Commands,
    jobs: &Entity<Arc<[Job]>>,
) -> &'a mut VisualTestContext {
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    let cx = window_showing_nothing(app);
    cx.update(|window, cx| super::open(changes, commands, jobs, window, cx));
    redraw(cx);
    cx
}

/// Lists a job of this kind and nothing else, `done` of two files into it.
fn list_job(cx: &mut VisualTestContext, jobs: &Entity<Arc<[Job]>>, kind: JobKind, done: u64) {
    let mut job = Job::new(kind);
    (job.done, job.total) = (done, Some(2));
    jobs.update(cx, |jobs, cx| {
        *jobs = Arc::from([job]);
        cx.notify();
    });
    redraw(cx);
}

/// The change set the preview handed to the player.
fn asked_about(calls: &Calls) -> Arc<ChangeSet> {
    match calls.borrow().first() {
        Some(Review::Check(changes)) => Arc::clone(changes),
        calls => panic!("{calls:?}"),
    }
}

fn progress(cx: &mut VisualTestContext) -> Vec<String> {
    let mut drawn = labels(cx);
    drawn.retain(|text| text.starts_with("Checking") || text.starts_with("Writing"));
    drawn
}

#[gpui_kit::test]
fn the_files_checked_are_shown_out_of_the_total(app: &TestAppContext) {
    let (calls, jobs, cx) = harness_with_jobs(app, two_files(), Answers::default());
    let changes = asked_about(&calls);
    assert_eq!(progress(cx), Vec::<String>::new());

    for (done, wanted) in [(0, "Checking tags: 0 of 2"), (1, "Checking tags: 1 of 2")] {
        let changes = Arc::clone(&changes);
        list_job(cx, &jobs, JobKind::Check { changes }, done);
        assert_eq!(progress(cx), [wanted]);
    }
}

#[gpui_kit::test]
fn the_job_of_another_change_set_is_not_shown(app: &TestAppContext) {
    let (_library, changes, _answers) = passing();
    // Equal to the one previewed, and not it: an earlier preview of the same edits.
    let others = Arc::new(changes.clone());
    let (_calls, jobs, cx) = harness_with_jobs(app, changes, Answers::default());
    let changes = Arc::clone(&others);
    list_job(cx, &jobs, JobKind::Check { changes }, 1);
    assert_eq!(progress(cx), Vec::<String>::new());
}

#[gpui_kit::test]
fn the_write_of_another_change_set_is_not_shown(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let others = Arc::new(changes.clone());
    let (_calls, jobs, cx) = harness_with_jobs(app, changes, answers);

    click_id(cx, "accept-preview");
    list_job(cx, &jobs, JobKind::Write { changes: others }, 1);

    assert_eq!(progress(cx), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_write_shows_its_own_progress_and_no_longer_the_checks(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, jobs, cx) = harness_with_jobs(app, changes, answers);
    let changes = asked_about(&calls);
    let check = JobKind::Check {
        changes: Arc::clone(&changes),
    };
    // The check has answered, and its job has not yet left the list.
    list_job(cx, &jobs, check, 2);
    assert_eq!(progress(cx), Vec::<String>::new());

    click_id(cx, "accept-preview");
    assert_eq!(progress(cx), Vec::<String>::new());
    list_job(cx, &jobs, JobKind::Write { changes }, 1);

    assert_eq!(progress(cx), ["Writing tags: 1 of 2"]);
}

/// One file that goes to the Trash.
fn trashed() -> ChangeSet {
    let stamp = FileStamp {
        size: 1,
        modified: SystemTime::UNIX_EPOCH,
    };
    changes([FileChange::trashed("/m/a.flac".into(), stamp)])
}

/// What is drawn of a job at its first of two.
fn one_of_two(cx: &mut VisualTestContext) -> Vec<String> {
    let mut drawn = labels(cx);
    drawn.retain(|text| text.ends_with(": 1 of 2"));
    drawn
}

#[gpui_kit::test]
fn a_check_of_files_for_the_trash_speaks_of_no_tags(app: &TestAppContext) {
    let (calls, jobs, cx) = harness_with_jobs(app, trashed(), Answers::default());
    let changes = asked_about(&calls);

    list_job(cx, &jobs, JobKind::Check { changes }, 1);

    assert_eq!(one_of_two(cx), ["Checking files: 1 of 2"]);
}

#[gpui_kit::test]
fn a_write_to_the_trash_says_where_the_files_go(app: &TestAppContext) {
    let library = Library::new(&[("a.flac", "no-tags.flac")]);
    let snapshot = library.player.library().borrow().clone();
    let planned = library
        .player
        .plan_trash(snapshot, vec![library.path("a.flac")]);
    let trashed = block_on(planned).expect("planned");
    let answers = checked(library.check(&trashed));
    let (calls, jobs, cx) = harness_with_jobs(app, trashed, answers);
    let changes = asked_about(&calls);

    click_id(cx, "accept-preview");
    list_job(cx, &jobs, JobKind::Write { changes }, 1);

    assert_eq!(one_of_two(cx), ["Moving to the Trash: 1 of 2"]);
}

/// Two files whose check passes.
fn passing() -> (Library, ChangeSet, Answers) {
    let library = Library::new(&[
        ("a.flac", "cover-embedded.flac"),
        ("b.mp3", "cover-embedded.mp3"),
    ]);
    let changes = library.retitle(&["a.flac", "b.mp3"]);
    let answers = checked(library.check(&changes));
    (library, changes, answers)
}

fn dialog_is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

fn key(cx: &mut VisualTestContext, key: &str) {
    cx.simulate_keystrokes(&crate::keys::spelled(key));
    redraw(cx);
}

fn tab_to(cx: &mut VisualTestContext, id: &'static str) {
    let focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).focused() == Some(true)
        })
    };
    for _ in 0..5 {
        if focused(cx) {
            break;
        }
        key(cx, "tab");
    }
    assert!(focused(cx), "`{id}` cannot be reached");
}

fn applies(calls: &Calls) -> usize {
    calls
        .borrow()
        .iter()
        .filter(|call| matches!(call, Review::Apply(_)))
        .count()
}

/// Every piece of text on show, in the order it is drawn.
#[gpui_kit::test]
fn each_file_has_a_row_and_each_changed_field_one_below_it(app: &TestAppContext) {
    let (_calls, cx) = harness(app, two_files(), Answers::default());

    assert_eq!(
        labels(cx),
        [
            "Preview changes to 2 files",
            "/m/a.flac",
            "TITLE",
            "One",
            "1",
            "/m/b.flac",
            "ARTIST",
            "Ann; Bo",
            "Cy",
            "GENRE",
            "none",
            r"a\nb",
        ]
    );
}

#[gpui_kit::test]
fn a_moved_file_shows_its_old_and_new_path(app: &TestAppContext) {
    let stamp = FileStamp {
        size: 1,
        modified: SystemTime::UNIX_EPOCH,
    };
    let moved =
        FileChange::moved("/m/a.flac".into(), stamp, "/n/a\nb.flac".into()).expect("another path");

    let (_calls, cx) = harness(app, changes([moved]), Answers::default());

    assert_eq!(
        labels(cx),
        [
            "Preview changes to 1 file",
            "/m/a.flac",
            "→",
            r"/n/a\nb.flac",
        ]
    );
}

#[gpui_kit::test]
fn a_folder_going_to_the_trash_lists_every_file_in_it(app: &TestAppContext) {
    let stamp = FileStamp {
        size: 1,
        modified: SystemTime::UNIX_EPOCH,
    };
    let within = ["/m/album/cd1/a.flac", "/m/album/.hidden"];
    let folder = FileChange::trashed_folder(
        "/m/album".into(),
        stamp,
        within.map(|path| (PathBuf::from(path), stamp)),
    );

    let (_calls, cx) = harness(app, changes([folder]), Answers::default());

    // Only `open_trash` words the title for the Trash.
    assert_eq!(
        labels(cx),
        [
            "Preview changes to 1 folder",
            "/m/album",
            "→",
            "Trash, with everything in it",
            ".hidden",
            "cd1/a.flac",
        ]
    );
}

#[gpui_kit::test]
fn opening_asks_for_one_check_and_writes_nothing(app: &TestAppContext) {
    let (calls, cx) = harness(app, two_files(), Answers::default());

    assert!(cx.update(WindowExt::has_active_dialog));
    assert_eq!(*calls.borrow(), [Review::Check(Arc::new(two_files()))]);
}

#[gpui_kit::test]
fn ten_thousand_files_draw_only_the_rows_in_view(app: &TestAppContext) {
    let many =
        changes((0..10_000).map(|at| change(&format!("/m/{at:05}.flac"), &[], &[("TITLE", "x")])));

    let (_calls, cx) = harness(app, many, Answers::default());

    let drawn = labels(cx);
    assert!(drawn.contains(&"/m/00000.flac".to_owned()), "{drawn:?}");
    assert!(drawn.len() < 200, "{} texts", drawn.len());
}

#[gpui_kit::test]
fn nothing_can_be_accepted_before_the_check_answers(app: &TestAppContext) {
    let (calls, cx) = harness(app, two_files(), Answers::default());

    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Write 2 files")
    );
    click_id(cx, "accept-preview");
    key(cx, "enter");

    assert_eq!(applies(&calls), 0);
    assert!(dialog_is_open(cx));
}

#[gpui_kit::test]
fn cancel_after_a_check_that_passed_writes_nothing(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    assert_eq!(button(cx, "cancel-preview").as_deref(), Some("Cancel"));
    click_id(cx, "cancel-preview");

    assert!(!dialog_is_open(cx));
    assert_eq!(applies(&calls), 0);
}

#[gpui_kit::test]
fn accepting_applies_the_checked_change_set_once(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes.clone(), answers);

    click_id(cx, "accept-preview");
    click_id(cx, "accept-preview");
    key(cx, "enter");

    let changes = Arc::new(changes);
    assert_eq!(
        *calls.borrow(),
        [Review::Check(Arc::clone(&changes)), Review::Apply(changes)]
    );
    assert!(dialog_is_open(cx));
}

#[gpui_kit::test]
fn enter_accepts(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    key(cx, "enter");

    assert_eq!(applies(&calls), 1);
    assert!(dialog_is_open(cx));
}

#[gpui_kit::test]
fn enter_on_the_focused_cancel_button_writes_nothing(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    tab_to(cx, "cancel-preview");
    tap(cx, "enter");

    assert_eq!(applies(&calls), 0);
    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn a_file_with_an_error_blocks_accepting_and_shows_why(app: &TestAppContext) {
    let library = Library::new(&[
        ("a.flac", "cover-embedded.flac"),
        ("b.mp3", "cover-embedded.mp3"),
    ]);
    let changes = library.retitle(&["a.flac", "b.mp3"]);
    library.make_read_only("a.flac");
    let answers = checked(library.check(&changes));
    let (calls, cx) = harness(app, changes, answers);

    let drawn = labels(cx);
    let at = |wanted: &str| {
        drawn
            .iter()
            .position(|text| text.contains(wanted))
            .unwrap_or_else(|| panic!("`{wanted}` is not drawn: {drawn:?}"))
    };
    let error = at("a.flac is read-only; make it writable");
    assert!(at("a.flac") < error && error < at("b.mp3"), "{drawn:?}");
    at("1 file cannot be written");
    click_id(cx, "accept-preview");
    key(cx, "enter");

    assert_eq!(applies(&calls), 0);
}

/// Where the first text containing `part` is drawn.
fn drawn_bounds(cx: &mut VisualTestContext, part: &str) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|text| text.visible() && text.text().contains(part))
            .map_or_else(
                || panic!("`{part}` is not drawn"),
                gpui_kit::base::test_support::TextSnapshot::bounds,
            )
    })
}

#[gpui_kit::test]
fn a_reason_longer_than_the_dialog_is_wrapped_and_not_cut(app: &TestAppContext) {
    let name = format!("{}/a.flac", ["Every Bridge Burning"; 8].join("/"));
    let library = Library::new(&[(&name, "cover-embedded.flac")]);
    let changes = library.retitle(&[&name]);
    library.make_read_only(&name);
    let answers = checked(library.check(&changes));
    let (_calls, cx) = harness(app, changes, answers);

    let path = drawn_bounds(cx, "a.flac");
    let reason = drawn_bounds(cx, "is read-only; make it writable");

    assert!(reason.size.height >= path.size.height * 2.0, "{reason:?}");
    assert!(reason.right() <= path.right(), "{reason:?} {path:?}");
}

#[gpui_kit::test]
fn a_destination_longer_than_the_dialog_keeps_its_arrow(app: &TestAppContext) {
    let stamp = FileStamp {
        size: 1,
        modified: SystemTime::UNIX_EPOCH,
    };
    let to = format!("/n/{}/a.flac", ["Every Bridge Burning"; 8].join("/"));
    let moved =
        FileChange::moved("/m/a.flac".into(), stamp, to.clone().into()).expect("another path");

    let (_calls, cx) = harness(app, changes([moved]), Answers::default());

    let arrow = drawn_bounds(cx, "→");
    let destination = drawn_bounds(cx, &to);
    assert!(
        arrow.right() <= destination.left(),
        "{arrow:?} {destination:?}"
    );
    assert_ne!(arrow, destination);
}

#[gpui_kit::test]
fn the_list_stays_where_it_was_scrolled_to_when_the_check_answers(app: &TestAppContext) {
    let names: Vec<String> = (0..30).map(|at| format!("{at:02}.flac")).collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), "cover-embedded.flac"))
        .collect();
    let library = Library::new(&files);
    let many = library.retitle(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let report = library.check(&many);
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    // The check is answered by hand, once the list has been scrolled.
    let commands = Commands::recorded_by(|command| panic!("sent {command:?}")).reviewing(
        None,
        None,
        Calls::default(),
    );
    let jobs = app.update(|cx| cx.new(|_| Arc::from([])));
    let cx = window_showing_nothing(app);
    let preview = cx.update(|window, cx| super::open(many, &commands, &jobs, window, cx));
    redraw(cx);
    preview.update(cx, |preview, cx| {
        preview.list.scroll_by(px(500.0));
        cx.notify();
    });
    redraw(cx);
    let scrolled = labels(cx);
    assert!(
        !scrolled.iter().any(|text| text.ends_with("00.flac")),
        "{scrolled:?}"
    );

    preview.update(cx, |preview, cx| preview.checked(Some(Ok(report)), cx));
    redraw(cx);

    assert_eq!(labels(cx), scrolled);
}

/// Three files, those of `bad` read-only, and the change set that retitles all of them.
fn three_files(bad: &[&str]) -> (Library, ChangeSet) {
    let library = Library::new(&[
        ("a.flac", "cover-embedded.flac"),
        ("b.mp3", "cover-embedded.mp3"),
        ("c.flac", "cover-embedded.flac"),
    ]);
    let changes = library.retitle(&["a.flac", "b.mp3", "c.flac"]);
    for name in bad {
        library.make_read_only(name);
    }
    (library, changes)
}

#[gpui_kit::test]
fn leaving_out_the_bad_file_checks_the_others_again_and_writes_only_them(app: &TestAppContext) {
    let (library, changes) = three_files(&["b.mp3"]);
    let others = library.retitle(&["a.flac", "c.flac"]);
    let answers = [&changes, &others].map(|changes| Ok(library.check(changes)));
    let calls = Calls::default();
    let commands = Commands::recorded_by(|command| panic!("sent {command:?}")).reviewing(
        answers,
        None,
        Rc::clone(&calls),
    );
    let cx = open_preview(app, changes.clone(), &commands);
    assert_eq!(button(cx, "leave-out").as_deref(), Some("Leave out 1 file"));

    click_id(cx, "leave-out");

    assert_eq!(button(cx, "leave-out"), None);
    let drawn = labels(cx);
    assert!(
        drawn.contains(&"Preview changes to 2 files".to_owned()),
        "{drawn:?}"
    );
    assert!(
        !drawn.iter().any(|text| text.contains("b.mp3")),
        "{drawn:?}"
    );
    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Write 2 files")
    );
    // The button that had the focus has gone, and the dialog's keys still work.
    key(cx, "enter");

    let others = Arc::new(others);
    assert_eq!(
        *calls.borrow(),
        [
            Review::Check(Arc::new(changes)),
            Review::Check(Arc::clone(&others)),
            Review::Apply(others),
        ]
    );
}

#[gpui_kit::test]
fn a_held_enter_on_leave_out_writes_nothing(app: &TestAppContext) {
    let (library, changes) = three_files(&["b.mp3"]);
    let others = library.retitle(&["a.flac", "c.flac"]);
    let answers = [&changes, &others].map(|changes| Ok(library.check(changes)));
    let calls = Calls::default();
    let commands = Commands::recorded_by(|command| panic!("sent {command:?}")).reviewing(
        answers,
        None,
        Rc::clone(&calls),
    );
    let cx = open_preview(app, changes, &commands);
    tab_to(cx, "leave-out");

    hold_enter(cx);
    release_enter(cx);

    assert_eq!(calls.borrow().len(), 2, "both checks");
    assert_eq!(applies(&calls), 0);
}

#[gpui_kit::test]
fn when_every_file_is_bad_there_is_nothing_to_accept(app: &TestAppContext) {
    let (library, changes) = three_files(&["a.flac", "b.mp3", "c.flac"]);
    let answers = checked(library.check(&changes));
    let (calls, cx) = harness(app, changes, answers);
    assert_eq!(
        button(cx, "leave-out").as_deref(),
        Some("Leave out 3 files")
    );

    click_id(cx, "leave-out");
    click_id(cx, "accept-preview");
    key(cx, "enter");

    assert_eq!(calls.borrow().len(), 1, "the first check alone");
    assert!(dialog_is_open(cx));
}

#[gpui_kit::test]
fn there_is_nothing_to_leave_out_after_a_check_that_passed(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (_calls, cx) = harness(app, changes, answers);

    assert_eq!(button(cx, "leave-out"), None);
}

#[gpui_kit::test]
fn a_hard_link_and_a_normalization_are_shown_and_do_not_block(app: &TestAppContext) {
    let library = Library::new(&[("old.mp3", "id3v23-legacy.mp3")]);
    fs_err::hard_link(
        library.path("old.mp3"),
        library.directory.path().join("link.mp3"),
    )
    .expect("linked");
    let changes = library.retitle(&["old.mp3"]);
    let answers = checked(library.check(&changes));
    let (calls, cx) = harness(app, changes, answers);

    let drawn = labels(cx);
    for wanted in [
        "1 other link keeps the old tags",
        "ID3v2.3 tag upgraded to ID3v2.4",
    ] {
        assert!(drawn.contains(&wanted.to_owned()), "{drawn:?}");
    }
    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Write 1 file")
    );
    click_id(cx, "accept-preview");

    assert_eq!(applies(&calls), 1);
}

#[gpui_kit::test]
fn a_check_that_fails_says_why_and_leaves_only_close(app: &TestAppContext) {
    let answers = Answers {
        check: Some(Err(PlayerError::Stopped)),
        ..Answers::default()
    };
    let (_calls, cx) = harness(app, two_files(), answers);

    assert!(labels(cx).contains(&"the player has stopped".to_owned()));
    assert_eq!(button(cx, "accept-preview"), None);
    assert_eq!(button(cx, "cancel-preview").as_deref(), Some("Close"));
    click_id(cx, "cancel-preview");

    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn nothing_closes_the_dialog_or_sends_a_command_while_writing(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");
    key(cx, "escape");
    key(cx, "space");
    key(cx, "enter");
    click_id(cx, "cancel-preview");
    click(cx, gpui_kit::point(px(5.0), px(300.0)));
    redraw(cx);

    assert!(dialog_is_open(cx));
    assert_eq!(button(cx, "close"), None);
    assert_eq!(applies(&calls), 1);
}

#[gpui_kit::test]
fn space_on_the_focused_accept_button_writes_and_then_does_nothing(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    tab_to(cx, "accept-preview");
    tap(cx, "space");
    tap(cx, "space");
    key(cx, "escape");

    assert!(dialog_is_open(cx));
    assert_eq!(applies(&calls), 1);
}

#[gpui_kit::test]
fn enter_on_the_focused_accept_button_writes(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    tab_to(cx, "accept-preview");
    tap(cx, "enter");

    assert_eq!(applies(&calls), 1);
}

#[gpui_kit::test]
fn a_held_enter_on_the_accept_button_writes_once_on_release_and_keeps_the_report(
    app: &TestAppContext,
) {
    let (_library, changes, answers) = stopped_write();
    let (calls, cx) = harness(app, changes, answers);
    tab_to(cx, "accept-preview");

    hold_enter(cx);

    assert_eq!(applies(&calls), 0);

    release_enter(cx);

    assert_eq!(applies(&calls), 1);
    assert!(dialog_is_open(cx));
    assert!(labels(cx).contains(&"1 file written".to_owned()));
}

#[gpui_kit::test]
fn a_held_enter_with_no_button_focused_writes_once(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    hold_enter(cx);
    release_enter(cx);

    assert_eq!(applies(&calls), 1);
    assert!(dialog_is_open(cx));
}

/// Enter pressed while the check runs, and still down when it passes. `marked` is whether the
/// platform says that a repeat is one; X11 does not.
fn enter_held_through_the_check(app: &TestAppContext, marked: bool) {
    let (_library, changes, answers) = passing();
    let report = answers.check.expect("an answer").expect("checked");
    let preview: Rc<RefCell<Option<Entity<super::Preview>>>> = Rc::default();
    let opened = Rc::clone(&preview);
    app.update(|cx| {
        cx.observe_new::<super::Preview>(move |_, _, cx| *opened.borrow_mut() = Some(cx.entity()))
            .detach();
    });
    let (calls, cx) = harness(app, changes, Answers::default());

    key_down(cx, "enter", false);
    let preview = preview.borrow().clone().expect("the preview is open");
    cx.update(|_, cx| preview.update(cx, |preview, cx| preview.checked(Some(Ok(report)), cx)));
    redraw(cx);
    key_down(cx, "enter", marked);

    assert_eq!(applies(&calls), 0);
    key_up(cx, "enter");
    tap(cx, "enter");
    assert_eq!(applies(&calls), 1, "a new press accepts");
}

#[gpui_kit::test]
fn an_enter_held_through_the_check_writes_nothing(app: &TestAppContext) {
    enter_held_through_the_check(app, true);
}

#[gpui_kit::test]
fn an_enter_held_through_the_check_writes_nothing_when_repeats_are_not_marked(
    app: &TestAppContext,
) {
    enter_held_through_the_check(app, false);
}

#[gpui_kit::test]
fn enter_on_the_focused_close_icon_writes_nothing(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    tab_to(cx, "close");
    tap(cx, "enter");

    assert_eq!(applies(&calls), 0);
}

/// Three files of which the second is read-only, and the report of writing them.
fn stopped_write() -> (Library, ChangeSet, Answers) {
    let fixture = "cover-embedded.flac";
    let library = Library::new(&[
        ("a.flac", fixture),
        ("b.flac", fixture),
        ("c.flac", fixture),
    ]);
    let changes = library.retitle(&["a.flac", "b.flac", "c.flac"]);
    let check = library.check(&changes);
    library.make_read_only("b.flac");
    let answers = Answers {
        apply: Some(Ok(library.apply(&changes))),
        ..checked(check)
    };
    (library, changes, answers)
}

#[gpui_kit::test]
fn a_write_that_stops_says_what_was_written_and_what_was_not(app: &TestAppContext) {
    let (library, changes, answers) = stopped_write();
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    let drawn = labels(cx);
    let [b, c] = ["b.flac", "c.flac"].map(|name| library.path(name).display().to_string());
    assert_eq!(drawn[1..3], ["1 file written".to_owned(), b]);
    assert!(drawn[3].contains("b.flac is read-only"), "{drawn:?}");
    assert_eq!(drawn[4..6], ["Not attempted:".to_owned(), c]);
    assert_eq!(button(cx, "accept-preview"), None);
    assert_eq!(button(cx, "cancel-preview").as_deref(), Some("Close"));
    click_id(cx, "cancel-preview");

    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn while_writing_stop_takes_the_place_of_cancel_and_asks_the_write_to_stop(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, jobs, cx) = harness_with_jobs(app, changes, answers);
    let changes = asked_about(&calls);
    click_id(cx, "accept-preview");
    let stopper = Stopper::default();
    let mut job = Job::new(JobKind::Write { changes });
    job.stopper = Some(stopper.clone());
    jobs.update(cx, |jobs, cx| {
        *jobs = Arc::from([job]);
        cx.notify();
    });
    redraw(cx);

    assert_eq!(button(cx, "cancel-preview").as_deref(), Some("Stop"));
    click_id(cx, "cancel-preview");

    assert!(stopper.stop_requested());
    assert!(dialog_is_open(cx));
    assert!(!cx.simulate_close());
}

#[gpui_kit::test]
fn a_write_the_library_did_not_record_says_so(app: &TestAppContext) {
    let (library, changes, answers) = passing();
    let mut report = library.apply(&changes);
    report.trash_not_stored = Some(ApplyError::TrashNotStored {
        source: Box::new(LibraryError::Stopped),
    });
    let answers = Answers {
        apply: Some(Ok(report)),
        ..answers
    };
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    let shown = labels(cx);
    assert!(
        shown
            .iter()
            .any(|label| label.starts_with("the library did not record what went to the Trash")),
        "{shown:?}"
    );
}

#[gpui_kit::test]
fn a_stopped_write_lists_the_files_written_and_those_not_attempted(app: &TestAppContext) {
    let (library, changes, answers) = passing();
    let mut report = library.apply(&changes);
    let mut applied = std::mem::take(&mut report.applied).into_vec();
    report.not_attempted = applied.drain(1..).map(|file| file.path).collect();
    report.applied = applied.into();
    let answers = Answers {
        apply: Some(Ok(report)),
        ..answers
    };
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    let [a, b] = ["a.flac", "b.mp3"].map(|name| library.path(name).display().to_string());
    assert_eq!(
        labels(cx)[1..],
        [
            "1 file written".to_owned(),
            a,
            "Not attempted:".to_owned(),
            b
        ]
    );
    assert_eq!(button(cx, "cancel-preview").as_deref(), Some("Close"));
}

#[gpui_kit::test]
fn a_write_that_succeeds_says_how_many_files_were_written(app: &TestAppContext) {
    let (library, changes, answers) = passing();
    let answers = Answers {
        apply: Some(Ok(library.apply(&changes))),
        ..answers
    };
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    assert_eq!(
        labels(cx),
        ["Preview changes to 2 files", "2 files written"]
    );
    key(cx, "escape");
    assert!(!dialog_is_open(cx));
}

#[gpui_kit::test]
fn a_folders_rename_is_counted_apart_from_the_files(app: &TestAppContext) {
    let library = Library::new(&[("nails/a.flac", "no-tags.flac"), ("b.flac", "no-tags.flac")]);
    let folder = library.path("nails");
    let stamp = FileStamp::of(&fs_err::metadata(&folder).expect("there")).expect("a time");
    let renamed = FileChange::folder_name(
        folder,
        stamp,
        library.path("Nails"),
        [library.path("nails/a.flac")],
    )
    .expect("another case");
    let retitled = library.retitle(&["b.flac"]).files()[0].clone();
    let both = changes([renamed, retitled]);
    let answers = Answers {
        check: Some(Ok(library.check(&both))),
        apply: Some(Ok(library.apply(&both))),
    };
    let (_calls, cx) = harness(app, both, answers);

    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Write 1 file and rename 1 folder")
    );

    click_id(cx, "accept-preview");

    assert_eq!(
        labels(cx),
        [
            "Preview changes to 1 file and 1 folder",
            "1 file written and 1 folder renamed"
        ]
    );
}

#[gpui_kit::test]
fn a_write_without_a_report_says_why(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let answers = Answers {
        apply: Some(Err(PlayerError::Stopped)),
        ..answers
    };
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    assert!(labels(cx).contains(&"the player has stopped".to_owned()));
    assert_eq!(button(cx, "cancel-preview").as_deref(), Some("Close"));
}

#[test]
fn the_counts_agree_with_their_nouns() {
    use super::Action::{Copy, Move, Rename, Write};
    let tally = |files, folders| Tally { files, folders };
    let title = |action, tally| super::title(action, tally, 0);
    assert_eq!(title(Write, tally(1, 0)), "Preview changes to 1 file");
    assert_eq!(title(Write, tally(0, 2)), "Preview changes to 2 folders");
    assert_eq!(title(Move, tally(0, 1)), "Preview move of 1 folder");
    assert_eq!(
        super::title(Rename, tally(0, 0), 2),
        "No destination for 2 files"
    );
    assert_eq!(
        super::title(Rename, tally(1, 0), 1),
        "Preview rename of 1 file"
    );
    assert_eq!(title(Write, tally(0, 0)), "Preview changes to 0 files");
    assert_eq!(super::write_label(Write, tally(2, 0)), "Write 2 files");
    assert_eq!(super::write_label(Move, tally(0, 1)), "Rename 1 folder");
    assert_eq!(
        super::write_label(Move, tally(2, 1)),
        "Move 2 files and rename 1 folder"
    );
    assert_eq!(
        super::cannot_be_written(Write, tally(2, 0)),
        "2 files cannot be written"
    );
    assert_eq!(
        super::cannot_be_written(Move, tally(0, 1)),
        "1 folder cannot be renamed"
    );
    assert_eq!(
        super::cannot_be_written(Write, tally(1, 1)),
        "1 file cannot be written and 1 folder cannot be renamed"
    );
    assert_eq!(
        super::leave_out_label(tally(1, 1)),
        "Leave out 1 file and 1 folder"
    );
    assert_eq!(super::written(Write, tally(0, 0)), "0 files written");
    assert_eq!(super::written(Copy, tally(0, 0)), "0 files copied");
    assert_eq!(super::written(Move, tally(0, 1)), "1 folder renamed");
    assert_eq!(super::warning(2), "2 other links keep the old tags");
}

/// Where the pointer goes to click beside the dialog.
fn beside(cx: &mut VisualTestContext) {
    click(cx, gpui_kit::point(px(5.0), px(300.0)));
    redraw(cx);
}

#[gpui_kit::test]
fn a_click_beside_the_dialog_cancels_when_nothing_is_being_written(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);

    beside(cx);

    assert!(!dialog_is_open(cx));
    assert_eq!(applies(&calls), 0);
}

#[gpui_kit::test]
fn a_file_with_no_other_link_has_no_warning(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (_calls, cx) = harness(app, changes, answers);

    let drawn = labels(cx);

    assert!(!drawn.iter().any(|text| text.contains("link")), "{drawn:?}");
}

#[gpui_kit::test]
fn the_list_takes_at_most_half_of_the_windows_height(app: &TestAppContext) {
    let many =
        changes((0..100).map(|at| change(&format!("/m/{at:03}.flac"), &[], &[("TITLE", "x")])));

    let (_calls, cx) = harness(app, many, Answers::default());

    let (tall, window) = cx.update(|window, cx| {
        window.render_frame(cx);
        let rows: Vec<_> = gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|text| text.visible() && text.text().starts_with("/m/"))
            .map(gpui_kit::base::test_support::TextSnapshot::bounds)
            .collect();
        let top = rows.first().expect("a row").top();
        let bottom = rows.last().expect("a row").bottom();
        (bottom - top, window.viewport_size().height)
    });
    assert!(tall <= window * 0.5, "{tall:?} of {window:?}");
}

#[gpui_kit::test]
fn resting_the_pointer_on_a_field_shows_both_values_whole(app: &TestAppContext) {
    let before = "word ".repeat(100);
    let after = format!("{before}more");
    let one = changes([change(
        "/m/a.flac",
        &[("COMMENT", &before)],
        &[("COMMENT", &after)],
    )]);
    let (_calls, cx) = harness(app, one, Answers::default());
    crate::testing::settle(cx);

    let row = cx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|text| text.text() == "COMMENT")
            .expect("it is drawn")
            .bounds()
            .center()
    });
    cx.simulate_mouse_move(row, None, gpui_kit::Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    redraw(cx);

    let whole = format!("{before} → {after}");
    let bounds = cx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|text| text.text() == whole)
            .map(gpui_kit::base::test_support::TextSnapshot::bounds)
    });
    let bounds = bounds.expect("the tooltip shows the whole change");
    assert!(bounds.size.width <= px(480.0), "{bounds:?}");
}

#[gpui_kit::test]
fn the_window_does_not_close_while_writing(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    assert!(!cx.simulate_close());
}

#[gpui_kit::test]
fn the_window_closes_once_the_report_is_shown(app: &TestAppContext) {
    let (library, changes, mut answers) = passing();
    answers.apply = Some(Ok(library.apply(&changes)));
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    assert!(labels(cx).contains(&"2 files written".to_owned()));
    assert!(cx.simulate_close());
}

#[gpui_kit::test]
fn closing_the_window_during_a_check_stores_the_position(app: &TestAppContext) {
    // The check is carried out by the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    let library = Library::new(&[("a.flac", "cover-embedded.flac")]);
    let changes = library.retitle(&["a.flac"]);
    pause_part_way(&library.player);
    let error = app.update(|cx| cx.new(|_| None));
    let made = app.update(|cx| cx.new(|_| None));
    let commands = Commands::to(library.player, error, made);
    app.update(|cx| commands.release_on_quit(cx));
    let cx = window_showing_nothing(app);
    let jobs: Entity<Arc<[Job]>> = app.update(|cx| cx.new(|_| Arc::from([])));
    // No redraw, which would run the tasks: the check stays unanswered.
    cx.update(|window, cx| super::open(changes, &commands, &jobs, window, cx));

    assert!(cx.simulate_close());
    cx.update(|window, _| window.remove_window());
    app.quit();

    assert_eq!(stored_position(library.directory.path()), Some(PAUSED_AT));
}

/// The change set that gives `fields` to a file whose two names for the album artist disagree,
/// so that no write of it is possible.
fn refused(fields: &[(&str, &str)]) -> (Library, ChangeSet) {
    let library = Library::new(&[("a.mp3", "id3v24-multi-artist.mp3")]);
    let changes = library.edit(&["a.mp3"], fields);
    (library, changes)
}

/// The rows that say why a file cannot be written: those between its fields and the footer.
fn reasons(drawn: &[String], last_value: &str) -> Vec<String> {
    drawn
        .iter()
        .skip_while(|text| *text != last_value)
        .skip(1)
        .take_while(|text| *text != "1 file cannot be written")
        .cloned()
        .collect()
}

#[gpui_kit::test]
fn a_file_with_one_tag_problem_has_one_row_for_it(app: &TestAppContext) {
    let (library, changes) = refused(&[("ALBUM", "X")]);
    let answers = checked(library.check(&changes));
    let (_calls, cx) = harness(app, changes, answers);

    let drawn = labels(cx);

    let [reason] = &reasons(&drawn, "X")[..] else {
        panic!("not one row: {drawn:?}");
    };
    assert!(reason.starts_with("TXXX:ALBUMARTIST: "), "{reason}");
    assert!(!reason.contains(r"\n"), "{reason}");
}

#[gpui_kit::test]
fn a_file_with_two_tag_problems_has_a_row_for_each(app: &TestAppContext) {
    let (library, changes) = refused(&[("DATE", "soon")]);
    let answers = checked(library.check(&changes));
    let (_calls, cx) = harness(app, changes, answers);

    let drawn = labels(cx);

    let [date, artist] = &reasons(&drawn, "soon")[..] else {
        panic!("not two rows: {drawn:?}");
    };
    assert!(date.starts_with("DATE: \"soon\" "), "{date}");
    assert!(artist.starts_with("TXXX:ALBUMARTIST: "), "{artist}");
    assert!(
        ![date, artist].iter().any(|row| row.contains(r"\n")),
        "{drawn:?}"
    );
}

#[gpui_kit::test]
fn a_hostile_name_in_a_refused_tag_is_escaped(app: &TestAppContext) {
    let (library, changes) = refused(&[("A\u{1b}[2J\nB\u{2028}C", "x")]);
    let answers = checked(library.check(&changes));
    let (_calls, cx) = harness(app, changes, answers);

    let drawn = labels(cx);

    let rows = reasons(&drawn, "x");
    assert_eq!(rows.len(), 2, "{drawn:?}");
    assert!(
        rows.iter()
            .any(|row| row.starts_with(r#""A\u{1b}[2J\nB\u{2028}C": "#)),
        "{drawn:?}"
    );
    assert!(
        !drawn
            .iter()
            .any(|text| text.contains(['\u{1b}', '\n', '\u{2028}'])),
        "{drawn:?}"
    );
}

/// What the preview shows after a write that the tags stopped. The check is another change set's,
/// which passed, so the write can be accepted.
fn refused_write(app: &TestAppContext, fields: &[(&str, &str)]) -> Vec<String> {
    let (library, changes) = refused(fields);
    let (_other, _changes, passed) = passing();
    let answers = Answers {
        apply: Some(Ok(library.apply(&changes))),
        ..passed
    };
    let (_calls, cx) = harness(app, changes, answers);

    click_id(cx, "accept-preview");

    labels(cx)
}

#[gpui_kit::test]
fn a_write_stopped_by_one_tag_problem_has_one_row_for_it(app: &TestAppContext) {
    let drawn = refused_write(app, &[("ALBUM", "X")]);

    let [_title, written, path, reason] = &drawn[..] else {
        panic!("not one row: {drawn:?}");
    };
    assert_eq!(written, "0 files written");
    assert!(path.ends_with("a.mp3"), "{path}");
    assert!(reason.starts_with("TXXX:ALBUMARTIST: "), "{reason}");
    assert!(!reason.contains(r"\n"), "{reason}");
}

#[gpui_kit::test]
fn a_write_stopped_by_two_tag_problems_has_a_row_for_each(app: &TestAppContext) {
    let drawn = refused_write(app, &[("DATE", "soon")]);

    let [_title, _written, _path, date, artist] = &drawn[..] else {
        panic!("not two rows: {drawn:?}");
    };
    assert!(date.starts_with("DATE: \"soon\" "), "{date}");
    assert!(artist.starts_with("TXXX:ALBUMARTIST: "), "{artist}");
    assert!(
        ![date, artist].iter().any(|row| row.contains(r"\n")),
        "{drawn:?}"
    );
}

/// A move of two files and the cover that goes along, the folder they leave, and the plan that is
/// left without the second file, which the check refuses.
fn a_refused_move() -> (ChangeSet, ChangeSet, CheckReport) {
    let library = Library::new(&[("a.flac", "no-tags.flac"), ("b.flac", "no-tags.flac")]);
    let moved = |name: &str| {
        let path = library.path(name);
        let stamp = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("a time");
        let to = library.path("new").join(name);
        FileChange::moved(path, stamp, to).expect("another path")
    };
    let both = ChangeSet::new([moved("a.flac"), moved("b.flac")])
        .expect("two files")
        .with_folders([FolderNote::Emptied(library.path("old"))]);
    let rest = ChangeSet::new([moved("a.flac")])
        .expect("one file")
        .with_folders([FolderNote::OthersStay(library.path("old"))]);
    fs_err::write(library.path("b.flac"), "changed since it was planned").expect("written");
    let report = library.check(&both);
    (both, rest, report)
}

#[gpui_kit::test]
fn what_a_move_does_to_a_folder_is_shown(app: &TestAppContext) {
    let (both, _rest, report) = a_refused_move();
    let (_calls, cx) = harness(app, both, checked(report));

    let drawn = labels(cx);
    assert!(
        drawn.contains(&"removed, left empty".to_owned()),
        "{drawn:?}"
    );
}

#[gpui_kit::test]
fn a_file_that_stays_is_shown_with_why(app: &TestAppContext) {
    let (both, _rest, report) = a_refused_move();
    let both = both.with_staying([StayingFile {
        path: "/m/old/cover.jpg".into(),
        reason: StayReason::ReadOnly,
    }]);
    let (_calls, cx) = harness(app, both, checked(report));

    let drawn = labels(cx);
    assert!(
        drawn
            .windows(2)
            .any(|rows| rows == ["/m/old/cover.jpg", "stays: it is read-only"]),
        "{drawn:?}"
    );
}

#[gpui_kit::test]
fn leaving_a_file_out_of_a_move_plans_it_again(app: &TestAppContext) {
    let (both, rest, report) = a_refused_move();
    let left_out = vec![both.files()[1].path().to_owned()];
    let calls = Calls::default();
    let commands = Commands::recorded_by(|command| panic!("sent {command:?}"))
        .reviewing([Ok(report)], None, Rc::clone(&calls))
        .replanning(rest.clone(), Rc::clone(&calls));
    let cx = open_preview(app, both.clone(), &commands);

    click_id(cx, "leave-out");

    let drawn = labels(cx);
    assert!(
        drawn.contains(&"its other files stay".to_owned()),
        "{drawn:?}"
    );
    assert_eq!(
        *calls.borrow(),
        [
            Review::Check(Arc::new(both.clone())),
            Review::LeaveOut(Arc::new(both), left_out),
            Review::Check(Arc::new(rest)),
        ]
    );
}

#[gpui_kit::test]
fn a_move_with_every_file_left_out_offers_no_write(app: &TestAppContext) {
    let (both, _rest, report) = a_refused_move();
    let calls = Calls::default();
    let commands = Commands::recorded_by(|command| panic!("sent {command:?}"))
        .reviewing([Ok(report)], None, Rc::clone(&calls))
        .replanning(ChangeSet::default(), Rc::clone(&calls));
    let cx = open_preview(app, both, &commands);

    click_id(cx, "leave-out");

    assert_eq!(button(cx, "accept-preview"), None);
    assert_eq!(applies(&calls), 0);
}

#[gpui_kit::test]
fn quit_waits_for_the_report_of_a_write(app: &TestAppContext) {
    let (library, changes, mut answers) = passing();
    let report = library.apply(&changes);
    answers.apply = None;
    let (_calls, cx) = harness(app, changes, answers);
    let quit = Rc::new(Cell::new(0));
    let asked = Rc::clone(&quit);
    cx.update(|_, cx| crate::menu::install(move |_| asked.set(asked.get() + 1), cx));
    cx.dispatch_action(Quit);
    assert_eq!(quit.get(), 1, "nothing is being written yet");

    click_id(cx, "accept-preview");
    cx.dispatch_action(Quit);

    assert_eq!(quit.get(), 1);
    assert!(dialog_is_open(cx));
    drop(report);
}

#[test]
fn a_conversion_counts_the_copies_apart() {
    assert_eq!(super::with_copies(3, 1), "2 files converted, 1 copied");
    assert_eq!(super::with_copies(2, 2), "2 files copied");
    assert_eq!(super::not_converted(0, 2), "2 files could not be copied");
    assert_eq!(
        super::not_converted(2, 1),
        "2 files could not be converted and 1 file could not be copied"
    );
}

/// The whole text of the current row, as it is shown below the rows.
fn whole(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("whole-row")?.value().map(ToOwned::to_owned)
    })
}

/// The name of what a screen reader is told has the focus.
fn heard(cx: &mut VisualTestContext) -> String {
    let tree = tree(cx);
    let name = reported_focus(&tree)["label"].as_str();
    name.unwrap_or_default().to_owned()
}

/// Fifty files that each get a title of their own: two rows to a file.
fn fifty_files() -> ChangeSet {
    changes((0..50).map(|at| {
        let title = format!("x{at}");
        change(&format!("/m/{at:02}.flac"), &[], &[("TITLE", &title)])
    }))
}

#[gpui_kit::test]
fn tab_reaches_the_rows_and_the_arrows_move_between_them(app: &TestAppContext) {
    let (_calls, cx) = harness(app, two_files(), Answers::default());
    assert_eq!(whole(cx), None, "shown only with the focus");

    key(cx, "tab");

    assert_eq!(heard(cx), "/m/a.flac");
    assert_eq!(whole(cx).as_deref(), Some("/m/a.flac"));
    key(cx, "down");
    assert_eq!(heard(cx), "TITLE: before One, after 1");
    assert_eq!(whole(cx).as_deref(), Some("TITLE: One → 1"));
    key(cx, "up");
    assert_eq!(whole(cx).as_deref(), Some("/m/a.flac"));
}

#[gpui_kit::test]
fn the_last_row_of_a_long_preview_is_reached_with_keys(app: &TestAppContext) {
    let (_calls, cx) = harness(app, fifty_files(), Answers::default());
    key(cx, "tab");

    key(cx, "end");

    assert_eq!(whole(cx).as_deref(), Some("TITLE: none → x49"));
    let drawn = labels(cx);
    assert!(drawn.contains(&"/m/49.flac".to_owned()), "{drawn:?}");
    assert_eq!(heard(cx), "TITLE: before none, after x49");
    key(cx, "down");
    assert_eq!(
        whole(cx).as_deref(),
        Some("TITLE: none → x49"),
        "no further"
    );
    key(cx, "home");
    assert_eq!(whole(cx).as_deref(), Some("/m/00.flac"));
    assert!(labels(cx).contains(&"/m/00.flac".to_owned()));
}

#[gpui_kit::test]
fn page_keys_move_by_the_rows_in_view(app: &TestAppContext) {
    let (_calls, cx) = harness(app, fifty_files(), Answers::default());
    key(cx, "tab");
    key(cx, "down");
    let one_row_down = whole(cx);
    key(cx, "up");

    key(cx, "pagedown");
    let once = whole(cx);
    assert_ne!(once, one_row_down);
    assert_ne!(once.as_deref(), Some("/m/00.flac"));
    assert_ne!(once.as_deref(), Some("TITLE: none → x49"));
    key(cx, "pagedown");
    assert_ne!(whole(cx), once);
    key(cx, "pageup");
    assert_eq!(whole(cx), once);
}

#[gpui_kit::test]
fn coming_back_to_the_rows_by_tab_shows_the_current_one(app: &TestAppContext) {
    for (away, back) in [("tab", "shift-tab"), ("shift-tab", "tab")] {
        let (_calls, cx) = harness(app, fifty_files(), Answers::default());
        crate::testing::settle(cx);
        key(cx, "tab");
        key(cx, "end");
        key(cx, away);
        assert_eq!(whole(cx), None, "{back}: the rows lost the focus");
        let at = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(("preview-row", 99_usize)).bounds().center()
        });
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(100_000.0))),
            ..ScrollEvent::default()
        });
        redraw(cx);
        assert!(labels(cx).contains(&"/m/00.flac".to_owned()), "{back}");

        key(cx, back);

        assert_eq!(whole(cx).as_deref(), Some("TITLE: none → x49"), "{back}");
        let framed = cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("current-row").is_some()
        });
        assert!(framed, "{back}: in view");
    }
}

#[gpui_kit::test]
fn a_click_on_a_row_makes_it_current(app: &TestAppContext) {
    let (_calls, cx) = harness(app, two_files(), Answers::default());
    crate::testing::settle(cx);

    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("preview-row", 2_usize)).bounds().center()
    });
    click(cx, at);
    redraw(cx);
    // The click focused the rows, which is when the current one shows.

    assert_eq!(whole(cx).as_deref(), Some("/m/b.flac"));
}

#[gpui_kit::test]
fn enter_with_the_rows_focused_starts_no_write(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (calls, cx) = harness(app, changes, answers);
    key(cx, "tab");
    assert!(whole(cx).is_some());

    tap(cx, "enter");

    assert_eq!(applies(&calls), 0);
    assert!(dialog_is_open(cx));
}

#[gpui_kit::test]
fn tab_goes_through_the_whole_preview_and_back(app: &TestAppContext) {
    let (_library, changes, answers) = passing();
    let (_calls, cx) = harness(app, changes, answers);

    let stops = tab_round(cx);

    let stops: Vec<(&str, &str)> = stops
        .iter()
        .map(|(role, name)| (role.as_str(), name.as_str()))
        .collect();
    assert_eq!(stops[0].0, "Row");
    assert_eq!(
        stops[1..],
        [
            ("Button", "Cancel"),
            ("Button", "Write 2 files"),
            ("Button", "Close"),
        ]
    );
}

#[gpui_kit::test]
fn the_preview_its_rows_and_their_values_are_named(app: &TestAppContext) {
    let stamp = FileStamp {
        size: 1,
        modified: SystemTime::UNIX_EPOCH,
    };
    let moved =
        FileChange::moved("/m/c.flac".into(), stamp, "/n/c.flac".into()).expect("another path");
    let mut files: Vec<FileChange> = two_files().files().to_vec();
    files.push(moved);
    let (_calls, cx) = harness(app, changes(files), Answers::default());

    let tree = tree(cx);

    let names = |role: &str| -> Vec<&str> {
        of_role(&tree, role)
            .into_iter()
            .map(|aria| aria["label"].as_str().unwrap_or_default())
            .collect()
    };
    assert_eq!(names("Dialog"), ["Preview changes to 3 files"]);
    assert_eq!(names("Grid"), ["Changes"]);
    let mut rows = names("Row");
    rows.sort_unstable();
    assert_eq!(
        rows,
        [
            "/m/a.flac",
            "/m/b.flac",
            "/m/c.flac",
            r"ARTIST: before Ann; Bo, after Cy",
            r"GENRE: before none, after a\nb",
            "TITLE: before One, after 1",
            "To /n/c.flac",
        ]
    );
    let buttons = names("Button");
    assert!(buttons.iter().all(|name| !name.is_empty()), "{buttons:?}");
}

#[gpui_kit::test]
fn the_current_row_stays_when_the_check_puts_notes_above_it(app: &TestAppContext) {
    let (library, changes, _answers) = passing();
    library.make_read_only("a.flac");
    let report = library.check(&changes);
    let calls = Calls::default();
    let commands = Commands::recorded_by(|command| panic!("sent {command:?}")).reviewing(
        None,
        None,
        Rc::clone(&calls),
    );
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    let cx = window_showing_nothing(app);
    let jobs = cx.update(|_, cx| cx.new(|_| Arc::from([])));
    let preview = cx.update(|window, cx| super::open(changes, &commands, &jobs, window, cx));
    redraw(cx);
    key(cx, "tab");
    key(cx, "down");
    key(cx, "down");
    let second_file = whole(cx).expect("a current row");
    assert!(second_file.ends_with("b.mp3"), "{second_file}");

    preview.update(cx, |preview, cx| preview.checked(Some(Ok(report)), cx));
    redraw(cx);

    assert_eq!(whole(cx), Some(second_file));
    key(cx, "up");
    assert!(heard(cx).starts_with("Error: "), "{}", heard(cx));
}

#[gpui_kit::test]
fn a_row_has_no_menu(app: &TestAppContext) {
    let (_calls, cx) = harness(app, two_files(), Answers::default());
    key(cx, "tab");

    key(cx, "shift-f10");

    assert_eq!(heard(cx), "/m/a.flac");
    key(cx, "down");
    assert_eq!(heard(cx), "TITLE: before One, after 1");
}

/// Where the element called `id` is drawn.
fn bounds(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    })
}

#[gpui_kit::test]
fn the_end_of_a_text_taller_than_the_window_is_reached_with_keys(app: &TestAppContext) {
    let lyrics = (0..400)
        .map(|at| format!("line {at} of the song"))
        .collect::<Vec<_>>()
        .join(" ");
    let song = changes([change("/m/a.flac", &[], &[("LYRICS", &lyrics)])]);
    let (_calls, cx) = harness(app, song, Answers::default());
    key(cx, "tab");
    key(cx, "down");
    let start = bounds(cx, "whole-row");
    let accept = bounds(cx, "accept-preview");
    let height = cx.update(|window, _| window.viewport_size().height);
    assert!(start.size.height > height, "{start:?}");
    assert!(accept.bottom() <= height, "the buttons stay in view");

    for _ in 0..100 {
        key(cx, "shift-pagedown");
    }

    let end = bounds(cx, "whole-row");
    assert!(end.bottom() <= accept.top(), "{end:?} {accept:?}");
    assert_eq!(bounds(cx, "accept-preview"), accept);
    let row = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("preview-row", 1_usize)).bounds()
    });
    assert!(
        row.bottom() < accept.top() && row.top() > px(0.0),
        "{row:?}"
    );
    for _ in 0..100 {
        key(cx, "shift-pageup");
    }
    assert_eq!(bounds(cx, "whole-row"), start);
}

#[gpui_kit::test]
fn another_row_shows_its_text_from_the_start(app: &TestAppContext) {
    let lyrics = "la ".repeat(4_000);
    let song = changes([change(
        "/m/a.flac",
        &[],
        &[("LYRICS", &lyrics), ("UNSYNCEDLYRICS", &lyrics)],
    )]);
    let (_calls, cx) = harness(app, song, Answers::default());
    key(cx, "tab");
    key(cx, "down");
    let start = bounds(cx, "whole-row");

    key(cx, "shift-pagedown");
    assert!(bounds(cx, "whole-row").top() < start.top());
    // Straight to another long text: a short one in between would end the scroll by itself.
    key(cx, "down");

    assert_eq!(bounds(cx, "whole-row").top(), start.top());
}

#[gpui_kit::test]
fn a_page_of_a_long_text_keeps_a_line_to_read_on_from(app: &TestAppContext) {
    let lyrics = "la ".repeat(4_000);
    let song = changes([change("/m/a.flac", &[], &[("LYRICS", &lyrics)])]);
    let (_calls, cx) = harness(app, song, Answers::default());
    key(cx, "tab");
    key(cx, "down");
    let start = bounds(cx, "whole-row");

    key(cx, "shift-pagedown");

    let moved = start.top() - bounds(cx, "whole-row").top();
    // The text has at most a fifth of the window, and a page is less than it shows.
    let most = cx.update(|window, _| window.viewport_size().height * 0.2);
    assert!(
        moved > most * 0.5 && moved < most - tokens::SPACE_2,
        "{moved:?} {most:?}"
    );
}
