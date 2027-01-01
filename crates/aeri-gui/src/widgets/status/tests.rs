use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::{Job, JobKind, Stopper};
use aeri_script::{Fallbacks, Format};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Entity, Pixels, TestAppContext, VisualTestContext, WindowOptions, px,
    size,
};

use super::Status;
use crate::testing::{
    Rig, Rooted, assert_inside_a_narrow_window, assert_read_to_its_end_by_key, bind_default_keys,
    click, names, opened, playing, playing_a_long_title, redraw, reported_focus, rig, seed, settle,
    tap, tree,
};
use crate::widget::Widget as _;

fn harness(
    app: &mut TestAppContext,
    playback: PlaybackState,
) -> (Rig, Entity<Status>, &mut VisualTestContext) {
    let rig = rig(app, seed().state, playback);
    let models = rig.models.clone();
    let format = Format::parse("{filename} | {length}", &Fallbacks::default()).expect("a format");
    let (view, cx) = app.add_window_view(|window, cx| Status::new(format, &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn drawn(cx: &VisualTestContext, view: &Entity<Status>) -> String {
    cx.read_entity(view, |view, _| view.drawn.clone())
}

#[gpui_kit::test]
fn the_bar_says_what_the_engine_is_doing_and_the_track(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);
    assert_eq!(drawn(cx, &view), "Stopped");

    rig.playback.update(cx, |playback, cx| {
        *playback = playing(5, 125);
        cx.notify();
    });
    redraw(cx);

    assert_eq!(drawn(cx, &view), "Playing  playing | 2:05");
}

#[gpui_kit::test]
fn the_position_moving_does_not_change_what_is_drawn(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, playing(5, 125));
    let before = drawn(cx, &view);

    rig.playback.update(cx, |playback, cx| {
        *playback = playing(6, 125);
        cx.notify();
    });
    redraw(cx);

    assert_eq!(drawn(cx, &view), before);
}

#[gpui_kit::test]
fn an_error_is_shown_until_the_next_command_succeeds(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);

    rig.models.error.update(cx, |error, cx| {
        *error = Some("no such file".into());
        cx.notify();
    });
    redraw(cx);
    let shown = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(shown.as_deref(), Some("no such file"));

    rig.models.error.update(cx, |error, cx| {
        *error = None;
        cx.notify();
    });
    redraw(cx);
    assert!(cx.read_entity(&rig.models.error, |error, _| error.is_none()));
}

#[test]
fn a_format_that_does_not_parse_is_refused_and_a_missing_one_too() {
    let read = |source: &str| {
        let table: toml::Table = source.parse().expect("TOML");
        Status::settings(&table, &Fallbacks::default()).err()
    };

    assert!(read("format = '{codec'").is_some());
    assert!(read("").is_some());
    assert!(read("format = '{codec}'").is_none());
}

fn scanning(done: u64, total: Option<u64>) -> Job {
    let mut job = Job::new(JobKind::Scan {
        root: "/music".into(),
    });
    job.done = done;
    job.total = total;
    job
}

fn list(rig: &Rig, cx: &mut VisualTestContext, jobs: &[Job]) {
    rig.jobs.update(cx, |listed, cx| {
        *listed = jobs.into();
        cx.notify();
    });
    redraw(cx);
}

fn drawn_jobs(cx: &VisualTestContext, view: &Entity<Status>) -> Vec<String> {
    cx.read_entity(view, |view, _| {
        view.drawn_jobs
            .iter()
            .map(|job| job.text.to_string())
            .collect()
    })
}

fn wait(cx: &mut VisualTestContext, milliseconds: u64) {
    cx.executor()
        .advance_clock(Duration::from_millis(milliseconds));
    redraw(cx);
}

#[gpui_kit::test]
fn a_scan_is_shown_with_its_progress_once_it_has_run_for_a_second(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);
    let mut job = scanning(0, None);

    list(&rig, cx, std::slice::from_ref(&job));
    wait(cx, 999);
    assert_eq!(drawn_jobs(cx, &view), Vec::<String>::new());
    wait(cx, 1);
    assert_eq!(drawn_jobs(cx, &view), ["Scanning /music"]);

    job.total = Some(300);
    job.done = 256;
    list(&rig, cx, std::slice::from_ref(&job));
    assert_eq!(drawn_jobs(cx, &view), ["Scanning /music: 256 of 300"]);

    list(&rig, cx, &[]);
    assert_eq!(drawn_jobs(cx, &view), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_scan_that_ends_within_its_first_second_is_never_shown(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);

    list(&rig, cx, &[scanning(0, None)]);
    wait(cx, 500);
    list(&rig, cx, &[]);
    // The next one does not inherit the first one's time.
    list(&rig, cx, &[scanning(0, None)]);
    wait(cx, 500);

    assert_eq!(drawn_jobs(cx, &view), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_scan_running_when_the_bar_is_made_is_shown_after_a_second(app: &mut TestAppContext) {
    let rig = rig(app, seed().state, PlaybackState::Stopped);
    app.update_entity(&rig.jobs, |listed, _| {
        *listed = vec![scanning(1, Some(2))].into();
    });
    let models = rig.models.clone();
    let format = Format::parse("{codec}", &Fallbacks::default()).expect("a format");
    let (view, cx) = app.add_window_view(|window, cx| Status::new(format, &models, window, cx));
    redraw(cx);

    wait(cx, 1000);

    assert_eq!(drawn_jobs(cx, &view), ["Scanning /music: 1 of 2"]);
}

#[gpui_kit::test]
fn stop_is_drawn_for_a_scan_a_caller_started_and_stops_it(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);
    let stopper = Stopper::default();
    let automatic = scanning(0, None);
    let mut asked_for = scanning(0, None);
    asked_for.stopper = Some(stopper.clone());
    // The bounds of a drawn element are looked up by a `&'static str`.
    let button = |job: &Job| -> &'static str { format!("stop-job-{}", job.id.number()).leak() };
    let (none, one) = (button(&automatic), button(&asked_for));

    list(&rig, cx, &[automatic, asked_for]);
    wait(cx, 1000);

    assert!(
        cx.debug_bounds(none).is_none(),
        "none for an automatic scan"
    );
    let at = cx.debug_bounds(one).expect("a button").center();
    assert!(!stopper.stop_requested());
    click(cx, at);
    assert!(stopper.stop_requested());
}

#[gpui_kit::test]
fn a_replaygain_scan_is_shown_with_a_stop_button_that_stops_it(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);
    let stopper = Stopper::default();
    let mut job = Job::new(JobKind::ReplayGain);
    (job.done, job.total) = (3, Some(12));
    job.stopper = Some(stopper.clone());
    // The bounds of a drawn element are looked up by a `&'static str`.
    let button: &'static str = format!("stop-job-{}", job.id.number()).leak();

    list(&rig, cx, &[job]);
    wait(cx, 1000);

    assert_eq!(drawn_jobs(cx, &view), ["Measuring loudness: 3 of 12"]);
    let at = cx.debug_bounds(button).expect("a button").center();
    click(cx, at);
    assert!(stopper.stop_requested());
}

#[gpui_kit::test]
fn a_check_of_the_files_is_shown_with_how_far_it_is(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app, PlaybackState::Stopped);
    let mut job = Job::new(JobKind::FileCheck);
    (job.done, job.total) = (3, Some(12));
    job.stopper = Some(Stopper::default());

    list(&rig, cx, &[job]);
    wait(cx, 1000);

    assert_eq!(drawn_jobs(cx, &view), ["Checking files: 3 of 12"]);
}

const LONG: &str = "/private/tmp/look/A Very Long Folder Name For An Album A Very Long Folder Name For \
    An Album A Very Long Folder Name For An Album A Very Long Folder Name For An Album/music";

/// Where the text `wanted` was last drawn, if it is drawn as a text of its own. Without a window
/// root nothing forgets the texts of earlier frames, so the last one is the one on screen.
fn text_at(cx: &mut VisualTestContext, wanted: &str) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .rfind(|text| text.text() == wanted)
            .map(gpui_kit::base::test_support::TextSnapshot::bounds)
    })
}

/// Lists a scan of `root` with a Stop button in a bar of `width`, and checks that its count and its
/// button are drawn whole, side by side, inside the bar.
fn assert_count_and_stop_are_whole(
    rig: &Rig,
    cx: &mut VisualTestContext,
    root: &str,
    width: Pixels,
) {
    let mut job = Job::new(JobKind::Scan { root: root.into() });
    (job.done, job.total) = (256, Some(2000));
    job.stopper = Some(Stopper::default());
    // The bounds of a drawn element are looked up by a `&'static str`.
    let button: &'static str = format!("stop-job-{}", job.id.number()).leak();
    list(rig, cx, &[job]);
    wait(cx, 1000);

    cx.simulate_resize(size(px(4000.0), px(24.0)));
    redraw(cx);
    let whole = text_at(cx, ": 256 of 2000").expect("the count is a text of its own");
    let whole_stop = cx.debug_bounds(button).expect("a button");
    cx.simulate_resize(size(width, px(24.0)));
    redraw(cx);
    let count = text_at(cx, ": 256 of 2000").expect("the count is drawn");
    let stop = cx.debug_bounds(button).expect("a button");

    assert_eq!(count.size.width, whole.size.width, "the count is cut");
    assert_eq!(stop.size.width, whole_stop.size.width, "the button is cut");
    assert!(count.left() >= px(0.0), "{count:?}");
    assert!(count.right() <= stop.left(), "{count:?} {stop:?}");
    assert!(stop.right() <= width, "{stop:?} is past {width:?}");
}

#[gpui_kit::test]
fn a_long_folder_path_leaves_the_count_and_stop_of_its_scan_whole(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);

    assert_count_and_stop_are_whole(&rig, cx, LONG, px(500.0));
}

#[gpui_kit::test]
fn a_long_error_leaves_the_count_and_stop_of_a_scan_whole(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);
    rig.models.error.update(cx, |error, cx| {
        *error = Some("a file could not be read ".repeat(20).into());
        cx.notify();
    });

    assert_count_and_stop_are_whole(&rig, cx, "/music", px(500.0));
}

#[gpui_kit::test]
fn a_long_track_text_leaves_the_count_and_stop_of_a_scan_whole(app: &mut TestAppContext) {
    let rig = rig(app, seed().state, playing(5, 125));
    let models = rig.models.clone();
    let format = Format::parse(&"{filename} ".repeat(30), &Fallbacks::default()).expect("a format");
    let (_, cx) = app.add_window_view(|window, cx| Status::new(format, &models, window, cx));

    assert_count_and_stop_are_whole(&rig, cx, LONG, px(500.0));
}

#[gpui_kit::test]
fn a_long_folder_path_leaves_what_the_engine_is_doing_whole(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);
    let whole = text_at(cx, "Stopped").expect("the state is drawn");

    assert_count_and_stop_are_whole(&rig, cx, LONG, px(500.0));

    let state = text_at(cx, "Stopped").expect("the state is drawn");
    assert_eq!(state.size.width, whole.size.width, "the state is cut");
}

#[gpui_kit::test]
fn a_long_track_text_has_the_bar_to_itself_while_no_job_runs(app: &mut TestAppContext) {
    let rig = rig(app, seed().state, playing(5, 125));
    let format = Format::parse(&"{filename} ".repeat(5), &Fallbacks::default()).expect("a format");
    let (view, cx) = app.add_window_view(|window, cx| Status::new(format, &rig.models, window, cx));
    let drawn = drawn(cx, &view);
    cx.simulate_resize(size(px(4000.0), px(24.0)));
    redraw(cx);
    let whole = text_at(cx, &drawn).expect("the track is drawn").size.width;

    cx.simulate_resize(size(whole + px(40.0), px(24.0)));
    redraw(cx);

    let track = text_at(cx, &drawn).expect("the track is drawn");
    assert_eq!(track.size.width, whole, "the track is cut");
}

#[gpui_kit::test]
fn the_bar_its_jobs_and_its_error_have_roles_and_names(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app, PlaybackState::Stopped);
    list(&rig, cx, &[scanning(0, None)]);
    rig.models.error.update(cx, |error, cx| {
        *error = Some("no such file".into());
        cx.notify();
    });
    wait(cx, 1_000);

    let tree = tree(cx);

    assert_eq!(names(&tree, "Status"), ["Status"]);
    assert_eq!(names(&tree, "Alert"), ["Error"]);
    assert_eq!(
        names(&tree, "Label"),
        ["/music", "Scanning ", "Stopped", "no such file"]
    );
}

/// The bar in a window dialogs open over, with the default keys bound.
fn rooted<'a>(app: &'a TestAppContext, rig: &Rig) -> &'a mut VisualTestContext {
    bind_default_keys(app);
    let models = rig.models.clone();
    let format = Format::parse("{title}", &Fallbacks::default()).expect("a format");
    let window = opened(app, WindowOptions::default(), move |window, cx| {
        let status = cx.new(|cx| Status::new(format, &models, window, cx));
        cx.new(|cx| Rooted::new(status.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    cx
}

#[gpui_kit::test]
fn a_status_error_longer_than_the_line_is_read_to_its_end_by_key(app: &TestAppContext) {
    let rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = rooted(app, &rig);
    let message = format!("{}the end of it", "a file could not be read. ".repeat(600));
    rig.models.error.update(cx, |error, cx| {
        *error = Some(message.clone().into());
        cx.notify();
    });
    redraw(cx);

    tap(cx, "tab");
    assert_eq!(reported_focus(&tree(cx))["label"], "Full error");
    tap(cx, "enter");
    settle(cx);

    assert_read_to_its_end_by_key(cx, "reading", "reading-text");
    assert_eq!(reported_focus(&tree(cx))["label"], "Error");
    assert!(names(&tree(cx), "Label").contains(&message));
    assert_eq!(names(&tree(cx), "Dialog"), ["Error"]);
    tap(cx, "escape");
    settle(cx);
    assert_eq!(reported_focus(&tree(cx))["label"], "Full error");
}

#[gpui_kit::test]
fn in_any_window_the_end_of_an_error_stays_above_the_dialogs_buttons(app: &TestAppContext) {
    let rig = rig(app, seed().state, PlaybackState::Stopped);
    let cx = rooted(app, &rig);
    rig.models.error.update(cx, |error, cx| {
        *error = Some("a file could not be read. ".repeat(600).into());
        cx.notify();
    });
    redraw(cx);
    tap(cx, "tab");
    tap(cx, "enter");
    settle(cx);

    for height in [200.0, 900.0] {
        cx.simulate_resize(size(px(640.0), px(height)));
        redraw(cx);

        tap(cx, "end");

        let (text, close) = cx.update(|window, cx| {
            window.render_frame(cx);
            let text = window.find("reading-text").bounds();
            (text, window.find("close-reading").bounds())
        });
        assert!(text.bottom() <= close.top(), "{text:?} {close:?}");
        assert!(close.bottom() <= px(height), "{close:?}");
    }
}

#[gpui_kit::test]
fn a_long_track_text_leaves_the_button_of_an_error_inside_the_bar(app: &TestAppContext) {
    let rig = rig(app, seed().state, playing_a_long_title());
    let cx = rooted(app, &rig);
    rig.models.error.update(cx, |error, cx| {
        *error = Some("a file could not be read ".repeat(20).into());
        cx.notify();
    });
    redraw(cx);

    assert_inside_a_narrow_window(cx, &["read-error"]);
}
