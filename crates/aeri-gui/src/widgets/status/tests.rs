use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_player::{Job, JobKind, Stopper};
use aeri_script::{Fallbacks, Format};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::Status;
use crate::testing::{Rig, click, playing, redraw, rig, seed};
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
