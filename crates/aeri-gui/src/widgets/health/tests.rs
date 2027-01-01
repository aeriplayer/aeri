use std::cell::Cell;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::PlaybackState;
use aeri_player::{AlbumField, FileProblem, Finding, FindingKind, Job, JobKind, Snapshot, Stopper};
use aeri_script::{Fallbacks, Query};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::listing::listing;
use super::{AGE_EVERY, Health, Row, is_chosen, page_over};
use crate::browse::Part;
use crate::commands::Commands;
use crate::models::Viewed;
use crate::testing::{
    FAILURE, Library, Rig, block_on, catalog, click_id, labels, redraw, rig, seed, snapshot,
};
use crate::widget::Widget as _;

pub(super) const FIXTURE: &str = "cover-embedded.flac";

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
pub(super) fn publish(app: &mut TestAppContext, rig: &Rig, library: &Library) {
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

pub(super) fn chosen(cx: &VisualTestContext, rig: &Rig) -> Option<Vec<String>> {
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
fn a_check_of_the_files_that_fails_says_why(app: &mut TestAppContext) {
    let library = two_dates();
    let (rig, _, cx) = harness(app, &library, Commands::failing_to_check_files);

    click_id(cx, "health-check");

    let error = cx.read_entity(&rig.models.error, |error, _| error.clone());
    assert_eq!(error.as_deref(), Some(FAILURE));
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

/// The headings and labels `listing` gives `findings` over the tracks of `library`.
fn listed(findings: &[Finding], library: &Snapshot) -> Vec<String> {
    listing(findings, library)
        .into_iter()
        .map(|row| match row {
            Row::Heading(title) => title.to_string(),
            Row::Finding(listed) => format!("  {}", listed.label),
        })
        .collect()
}

#[test]
fn each_thing_wrong_on_disk_has_a_heading_and_a_track_is_named_with_its_folder() {
    let on = |path: &str, problem| Finding {
        kind: FindingKind::File(problem),
        paths: Box::from([PathBuf::from(path)]),
    };
    let reason = || Box::from("denied");
    let findings = [
        on("/m/p", FileProblem::Panicked { reason: reason() }),
        on("/m/.o.aeri-tmp", FileProblem::Leftover),
        on(
            "/m/Believe/2-Love.flac",
            FileProblem::Damaged {
                reason: "cut short",
            },
        ),
        on("/m/n", FileProblem::NotAudio),
        on("/m/g", FileProblem::FolderGone),
        on("/m/d", FileProblem::CannotReadFolder { reason: reason() }),
        on("/m/f", FileProblem::CannotReadFile { reason: reason() }),
    ];
    let said = |path: &str, problem: &FileProblem| format!("  {path}: {problem}");

    assert_eq!(
        listed(&findings, &snapshot(catalog())),
        [
            "Files that cannot be read (1)".to_owned(),
            said("/m/f", &FileProblem::CannotReadFile { reason: reason() }),
            "Folders that cannot be read (1)".to_owned(),
            said("/m/d", &FileProblem::CannotReadFolder { reason: reason() }),
            "Library folders that are not there (1)".to_owned(),
            "  /m/g".to_owned(),
            "Not FLAC or MP3 (1)".to_owned(),
            "  /m/n".to_owned(),
            "Damaged files (1)".to_owned(),
            said(
                "Believe/2-Love.flac",
                &FileProblem::Damaged {
                    reason: "cut short"
                }
            ),
            "Left by a write that did not finish (1)".to_owned(),
            "  /m/.o.aeri-tmp".to_owned(),
            "Files the check failed on (1)".to_owned(),
            said("/m/p", &FileProblem::Panicked { reason: reason() }),
        ]
    );
}

#[test]
fn a_disc_whose_tracks_disagree_on_the_total_is_named() {
    let finding = Finding {
        kind: FindingKind::Differs {
            field: AlbumField::TrackTotal {
                disc: NonZeroU64::MIN,
            },
            versions: Box::from([Box::from([Arc::from("9")]), Box::from([Arc::from("10")])]),
        },
        paths: Box::from([PathBuf::from("/m/Believe/1-Believe.flac")]),
    };

    assert_eq!(
        listed(&[finding], &snapshot(catalog())),
        [
            "One disc, several track totals (1)",
            "  Believe, disc 1: “9”, “10”"
        ]
    );
}

#[gpui_kit::test]
fn a_file_a_write_would_refuse_is_listed_as_one(app: &TestAppContext) {
    app.executor().allow_parking();
    let library = Library::new(&[("x/twice.mp3", "no-tags.mp3")]);
    // A second tag behind the first: a write would leave it in the file.
    let path = library.path("x/twice.mp3");
    let tag = b"ID3\x04\0\0\0\0\0\0";
    let audio = fs_err::read(&path).expect("it reads");
    fs_err::write(&path, [&tag[..], tag, &audio].concat()).expect("written");

    let report = block_on(library.player.check_files()).expect("checked");

    let rows = listed(&report.findings, &library.player.library().borrow());
    assert_eq!(rows[0], "Tags cannot be saved to the file (1)");
    assert!(rows[1].starts_with("  x/twice.mp3: "), "{rows:?}");
}

#[test]
fn only_the_chosen_finding_is_marked() {
    let finding = |field: &str| Finding {
        kind: FindingKind::Missing(field.into()),
        paths: Box::default(),
    };

    assert!(is_chosen(Some(&finding("DATE")), &finding("DATE")));
    assert!(!is_chosen(Some(&finding("DATE")), &finding("TITLE")));
    assert!(!is_chosen(None, &finding("DATE")));
}

#[test]
fn a_page_counts_the_headings_and_moves_by_one_finding_at_least() {
    // Headings are in rows 0, 3 and 5.
    let findings = [1, 2, 4, 6, 7, 8];
    let on = |from, page| page_over(&findings, from, page, true);
    let back = |from, page| page_over(&findings, from, page, false);

    assert_eq!([on(0, 3), on(0, 5), on(2, 2), on(3, 9)], [2, 3, 3, 5]);
    assert_eq!(
        [back(5, 2), back(5, 4), back(2, 3), back(1, 9)],
        [3, 2, 0, 0]
    );
    // A page that a heading fills.
    assert_eq!([on(1, 1), back(2, 1)], [2, 1]);
    assert_eq!(back(0, 3), 0, "no further than the first");
}

#[gpui_kit::test]
fn the_tab_takes_no_settings(app: &TestAppContext) {
    let table: toml::Table = "kind = 'all'".parse().expect("TOML");

    let read = app.read(|_| Health::settings(&table, &Fallbacks::default()));

    assert!(read.is_err());
}

#[gpui_kit::test]
fn when_the_files_were_checked_is_said_again_each_minute(app: &mut TestAppContext) {
    let library = two_dates();
    let (_, view, cx) = harness(app, &library, |commands| commands);
    let drawn = Rc::new(Cell::new(0));
    let count = Rc::clone(&drawn);
    let _counting = cx.update(|_, cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
    view.update(cx, |view, cx| view.age(cx));

    cx.executor().advance_clock(AGE_EVERY * 2);
    cx.run_until_parked();

    assert_eq!(drawn.get(), 2);
}
