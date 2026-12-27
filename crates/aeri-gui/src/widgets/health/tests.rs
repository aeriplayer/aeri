use std::sync::Arc;

use aeri_core::PlaybackState;
use aeri_player::{Job, JobKind, Stopper};
use aeri_script::{Fallbacks, Query};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::{Health, Row};
use crate::browse::Part;
use crate::commands::Commands;
use crate::models::Viewed;
use crate::testing::{Library, Rig, click_id, labels, redraw, rig, seed};
use crate::widget::Widget as _;

const FIXTURE: &str = "cover-embedded.flac";

/// A health tab over what `library` holds now.
fn harness<'a>(
    app: &'a mut TestAppContext,
    library: &Library,
    commands: impl FnOnce(Commands) -> Commands,
) -> (Rig, Entity<Health>, &'a mut VisualTestContext) {
    let mut rig = rig(app, seed().state, PlaybackState::Stopped);
    publish(app, &rig, library);
    rig.models.commands = commands(rig.models.commands.clone());
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| Health::new((), &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

/// Makes the rig's library what `library`'s player now holds.
fn publish(app: &mut TestAppContext, rig: &Rig, library: &Library) {
    let snapshot = library.player.library().borrow().clone();
    rig.library.update(app, |held, cx| {
        *held = snapshot;
        cx.notify();
    });
}

/// The headings and the labels under them, in order.
fn rows(cx: &VisualTestContext, view: &Entity<Health>) -> Vec<String> {
    cx.read_entity(view, |view, _| {
        view.rows
            .iter()
            .flatten()
            .map(|row| match row {
                Row::Heading(title) => title.to_string(),
                Row::Finding(listed) => format!("  {}", listed.label),
            })
            .collect()
    })
}

fn choose(cx: &mut VisualTestContext, view: &Entity<Health>, label: &str) {
    view.update(cx, |view, cx| {
        let listed = view
            .rows
            .iter()
            .flatten()
            .find_map(|row| match row {
                Row::Finding(listed) if listed.label.contains(label) => Some(listed.clone()),
                _ => None,
            })
            .expect("the finding is listed");
        view.choose(Some(listed), cx);
    });
    redraw(cx);
}

fn chosen(cx: &VisualTestContext, rig: &Rig) -> Option<Vec<String>> {
    cx.read_entity(&rig.browse, |browse, _| {
        browse.chosen().map(|tracks| {
            tracks
                .iter()
                .filter_map(|track| track.source.file()?.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect()
        })
    })
}

/// Two tracks of one album, alike but for their dates.
fn two_dates() -> Library {
    let library = Library::new(&[("x/a.flac", FIXTURE), ("x/b.flac", FIXTURE)]);
    for (name, title, number, date) in [
        ("x/a.flac", "A", "1", "1999"),
        ("x/b.flac", "B", "2", "2000"),
    ] {
        let fields = [
            ("TITLE", title),
            ("ARTIST", "Artist"),
            ("ALBUM", "Album"),
            ("TRACKNUMBER", number),
            ("DATE", date),
        ];
        library.apply(&library.edit(&[name], &fields));
    }
    library
}

#[gpui_kit::test]
fn what_is_wrong_in_the_tags_is_listed_under_its_kind(app: &mut TestAppContext) {
    let library = two_dates();

    let (_, view, cx) = harness(app, &library, |commands| commands);

    assert_eq!(
        rows(cx, &view),
        ["One album, several dates (1)", "  x: “1999”, “2000”"]
    );
    assert!(labels(cx).contains(&"x: “1999”, “2000”".to_owned()));
}

#[gpui_kit::test]
fn a_chosen_finding_chooses_its_tracks_until_it_is_chosen_again(app: &mut TestAppContext) {
    let library = two_dates();
    let (rig, view, cx) = harness(app, &library, |commands| commands);

    choose(cx, &view, "“1999”");
    assert_eq!(
        chosen(cx, &rig),
        Some(vec!["a.flac".to_owned(), "b.flac".to_owned()])
    );

    choose(cx, &view, "“1999”");
    assert_eq!(chosen(cx, &rig), None);
}

#[gpui_kit::test]
fn a_finding_is_gone_once_the_tags_are_fixed_and_its_tracks_stay_chosen(app: &mut TestAppContext) {
    let library = two_dates();
    let (rig, view, cx) = harness(app, &library, |commands| commands);
    choose(cx, &view, "“1999”");

    library.apply(&library.edit(&["x/b.flac"], &[("DATE", "1999")]));
    publish(cx, &rig, &library);
    redraw(cx);

    assert_eq!(rows(cx, &view), Vec::<String>::new());
    assert!(labels(cx).contains(&"No problems found in the tags".to_owned()));
    assert_eq!(chosen(cx, &rig).map(|files| files.len()), Some(2));

    click_id(cx, "health-clear");
    assert_eq!(chosen(cx, &rig), None);
}

#[gpui_kit::test]
fn the_button_checks_the_files_and_a_leftover_shows_its_path_and_chooses_nothing(
    app: &mut TestAppContext,
) {
    app.executor().allow_parking();
    let library = two_dates();
    let leftover = library.path("x/.a.flac.q1w2e3.aeri-tmp");
    fs_err::write(&leftover, b"half").expect("written");
    let (rig, view, cx) = harness(app, &library, |commands| commands);
    // The real player checks; the rig's commands only record.
    let error = cx.update(|_, cx| cx.new(|_| None));
    let made = cx.update(|_, cx| cx.new(|_| None));
    let player = Commands::to(library.player, error, made);
    view.update(cx, |view, _| view.commands = player);

    click_id(cx, "health-check");
    let checking = view.update(cx, |view, _| view.checking.take());
    cx.foreground_executor()
        .clone()
        .block_test(checking.expect("a check is running"));
    redraw(cx);

    let path = leftover.display().to_string();
    assert!(
        rows(cx, &view).contains(&format!("  {path}")),
        "{:?}",
        rows(cx, &view)
    );
    assert!(labels(cx).contains(&"Files checked just now".to_owned()));
    choose(cx, &view, &path);
    assert_eq!(chosen(cx, &rig), None);
}

#[gpui_kit::test]
fn the_stop_button_stops_the_running_check(app: &mut TestAppContext) {
    let library = two_dates();
    let (rig, _, cx) = harness(app, &library, Commands::checking_forever);
    click_id(cx, "health-check");
    let stopper = Stopper::default();
    let mut job = Job::new(JobKind::FileCheck);
    job.stopper = Some(stopper.clone());
    rig.jobs.update(cx, |jobs, cx| {
        *jobs = Arc::from([job]);
        cx.notify();
    });
    redraw(cx);

    click_id(cx, "health-stop");

    assert!(stopper.stop_requested());
}

#[gpui_kit::test]
fn choosing_nothing_when_nothing_is_chosen_leaves_the_playlist_on_screen(app: &mut TestAppContext) {
    let library = two_dates();
    let (rig, view, cx) = harness(app, &library, |commands| commands);
    let elsewhere = Query::parse("title:a", &Fallbacks::default()).expect("a query");
    rig.browse.update(cx, |browse, cx| {
        browse.set(Part::Search, Some(elsewhere), cx);
    });
    redraw(cx);
    rig.viewed
        .update(cx, |viewed, _| *viewed = Viewed::default());

    view.update(cx, |view, cx| view.choose(None, cx));
    redraw(cx);

    assert_eq!(
        cx.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::default()
    );
}
