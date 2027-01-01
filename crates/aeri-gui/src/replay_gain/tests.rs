//! The scan from its setup dialog to the write of its result.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aeri_core::{Channels, JobKind, PlaybackState, ReplayGain, SampleRate, Source, StreamSpec};
use aeri_player::{FakeDecoder, Opened, open_file};
use aeri_script::{Fallbacks, Format};
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext, WindowOptions, point, px};

use crate::models::Models;
use crate::testing::{
    Library, Rooted, assert_inside_a_narrow_window, browse_rig, button, click, click_id, labels,
    playing_a_long_title, redraw, reported_focus, rig_with_library, seed, settle, stored_position,
    tap, tree, window_showing_nothing,
};
use crate::tokens;
use crate::widget::Widget as _;
use crate::widgets::playlist::PlaylistView;
use crate::widgets::status::Status;

/// The files of `catalog` with these names, as "Believe/1-Believe".
fn files(names: &[&str]) -> Vec<PathBuf> {
    names
        .iter()
        .map(|name| format!("/m/{name}.flac").into())
        .collect()
}

#[gpui_kit::test]
fn the_dialog_counts_the_albums_other_tracks_and_not_with_track_gain_only(app: &TestAppContext) {
    let rig = browse_rig(app);
    let cx = window_showing_nothing(app);
    let models = rig.models;

    cx.update(|window, cx| {
        super::dialog::open(files(&["Believe/1-Believe"]), &models, window, cx);
    });
    redraw(cx);
    assert!(labels(cx).contains(&"2 tracks and 1 album will be measured".to_owned()));

    click_id(cx, "track-only");

    assert!(labels(cx).contains(&"1 track will be measured".to_owned()));
}

#[gpui_kit::test]
fn the_key_in_the_playlist_view_asks_about_the_tracks_selected(app: &TestAppContext) {
    let state = seed().state;
    let tracks = state.playlists[0]
        .entries()
        .iter()
        .map(|entry| Arc::clone(&entry.track))
        .collect();
    let rig = rig_with_library(app, state, PlaybackState::Stopped, tracks);
    crate::testing::bind_default_keys(app);
    let table = r#"columns = [{ title = "Title", format = "{title}" }]"#
        .parse()
        .expect("TOML");
    let settings = PlaylistView::settings(&table, &Fallbacks::default()).expect("they read");
    let models = rig.models;
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let view = cx.new(|cx| PlaylistView::new(settings, &models, window, cx));
        cx.new(|cx| Rooted::new(view.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);

    // The first track's row, under the column headers.
    click(cx, point(px(100.0), px(33.0)));
    redraw(cx);
    cx.simulate_keystrokes(&crate::keys::spelled("secondary-g"));
    redraw(cx);

    assert!(labels(cx).contains(&"3 tracks and 1 album will be measured".to_owned()));
}

fn dialog_is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

/// How long a test waits for the player's threads.
const PATIENCE: Duration = Duration::from_secs(30);

/// `status` over a real player of copies of one fixture, in a window dialogs open over.
struct Bench<'a> {
    models: Models,
    cx: &'a mut VisualTestContext,
    directory: tempfile::TempDir,
    paths: Vec<PathBuf>,
}

/// Copies of fixtures, scanned by a player that measures the real files.
fn measurable(files: &[(&str, &str)]) -> Library {
    Library::opening(files, open_file)
}

/// A bench over `library`, whose files at `names` are scanned from it.
fn bench<'a>(app: &'a TestAppContext, library: Library, names: &[&str]) -> Bench<'a> {
    // The answers come from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    app.update(|cx| {
        gpui_kit::init(cx);
        tokens::install(cx);
    });
    crate::testing::bind_default_keys(app);
    let paths = names.iter().map(|name| library.path(name)).collect();
    let Library {
        directory, player, ..
    } = library;
    let models = app.update(|cx| Models::new(player, cx));
    let held = models.clone();
    let window = crate::testing::opened(app, WindowOptions::default(), move |window, cx| {
        let format = Format::parse("{title}", &Fallbacks::default()).expect("a format");
        let status = cx.new(|cx| Status::new(format, &held, window, cx));
        cx.new(|cx| Rooted::new(status.into(), window, cx))
    });
    let cx = VisualTestContext::from_window(window, app).into_mut();
    redraw(cx);
    Bench {
        models,
        cx,
        directory,
        paths,
    }
}

impl Bench<'_> {
    /// Waits until `wanted` is so, which the player's threads bring about.
    fn wait_for(&mut self, what: &str, wanted: impl Fn(&mut Self) -> bool) {
        let patience = Instant::now() + PATIENCE;
        loop {
            redraw(self.cx);
            if wanted(self) {
                return;
            }
            assert!(Instant::now() < patience, "{what}: {:?}", labels(self.cx));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_label(&mut self, text: &str) {
        self.wait_for(text, |bench| {
            labels(bench.cx).iter().any(|label| label == text)
        });
    }

    fn open_dialog(&mut self) {
        let (paths, models) = (self.paths.clone(), self.models.clone());
        self.cx
            .update(|window, cx| super::dialog::open(paths, &models, window, cx));
        redraw(self.cx);
    }

    /// Asks for a scan of the files, from the dialog.
    fn scan(&mut self) {
        self.open_dialog();
        click_id(self.cx, "start-replay-gain");
    }

    fn has(&mut self, button_id: &'static str) -> bool {
        button(self.cx, button_id).is_some()
    }

    /// What the pointer is told over the line in `status`.
    fn detail(&self) -> Option<String> {
        self.cx.read(|cx| {
            let (said, _) = self.models.replay_gain.read(cx).ended()?;
            said.detail.clone()
        })
    }

    fn blocked(&self) -> Option<&'static str> {
        self.cx
            .read(|cx| self.models.replay_gain.read(cx).blocked())
    }

    /// The track gain the library has for each file.
    fn gains(&self) -> Vec<Option<String>> {
        let library = self.cx.read(|cx| Arc::clone(self.models.library.read(cx)));
        self.paths
            .iter()
            .map(|path| {
                let track = library.get(path)?;
                let gain = track.tags.first("REPLAYGAIN_TRACK_GAIN")?;
                Some(gain.to_owned())
            })
            .collect()
    }

    /// Opens the preview of the result, and waits for its check.
    fn review(&mut self) {
        click_id(self.cx, "review-replay-gain");
        self.wait_for("the check passes", |bench| {
            button(bench.cx, "accept-preview").is_some()
                && bench.cx.update(|window, cx| {
                    window.render_frame(cx);
                    window.find("accept-preview").disabled() != Some(true)
                })
        });
    }
}

/// A tone that measures, among the analysis crate's fixtures.
const SONG: &str = "../../../aeri-analysis/tests/fixtures/stereo.flac";

fn two_songs(app: &TestAppContext) -> Bench<'_> {
    bench(
        app,
        measurable(&[("a.flac", SONG), ("b.flac", SONG)]),
        &["a.flac", "b.flac"],
    )
}

#[gpui_kit::test]
fn a_finished_scan_writes_nothing_until_accepted_and_cancel_keeps_it(app: &TestAppContext) {
    let mut bench = two_songs(app);

    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));
    assert!(labels(bench.cx).contains(&"Measured 2 tracks".to_owned()));
    assert_eq!(bench.gains(), [None, None]);

    bench.review();
    assert_eq!(bench.gains(), [None, None]);
    click_id(bench.cx, "cancel-preview");

    assert!(!dialog_is_open(bench.cx));
    assert!(bench.has("review-replay-gain"));
    assert_eq!(bench.gains(), [None, None]);
    assert_eq!(
        bench.blocked(),
        Some("Review or dismiss the last ReplayGain scan first.")
    );
}

#[gpui_kit::test]
fn a_write_forgets_the_result_and_another_scan_can_start(app: &TestAppContext) {
    let mut bench = two_songs(app);
    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));

    bench.review();
    click_id(bench.cx, "accept-preview");
    bench.wait_for("the files are written", |bench| {
        bench.gains().iter().all(Option::is_some)
    });
    bench.wait_for("the result is gone", |bench| bench.blocked().is_none());
    click_id(bench.cx, "cancel-preview");

    assert!(!bench.has("review-replay-gain"));
    assert!(!bench.has("dismiss-replay-gain"));
}

#[gpui_kit::test]
fn dismiss_forgets_the_result_and_another_scan_can_start(app: &TestAppContext) {
    let mut bench = two_songs(app);
    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));
    bench.open_dialog();
    assert!(
        labels(bench.cx).contains(&"Review or dismiss the last ReplayGain scan first.".to_owned())
    );
    click_id(bench.cx, "cancel-replay-gain");

    click_id(bench.cx, "dismiss-replay-gain");

    assert!(!bench.has("review-replay-gain"));
    assert_eq!(bench.blocked(), None);
    assert_eq!(bench.gains(), [None, None]);
}

#[gpui_kit::test]
fn a_file_that_cannot_be_measured_is_named(app: &TestAppContext) {
    let mut bench = two_songs(app);
    fs_err::write(&bench.paths[1], b"not audio").expect("written");

    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("dismiss-replay-gain"));

    assert!(labels(bench.cx).contains(&"Measured 1 track; 1 failed: b.flac".to_owned()));
    let detail = bench.detail().expect("why it failed");
    let failed = format!("{}: ", bench.paths[1].display());
    assert!(detail.starts_with(&failed), "{detail}");
}

#[gpui_kit::test]
fn a_scan_that_measured_nothing_says_that_and_not_that_nothing_would_change(app: &TestAppContext) {
    let mut bench = bench(app, measurable(&[("a.flac", SONG)]), &["a.flac"]);
    fs_err::write(&bench.paths[0], b"not audio").expect("written");

    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("dismiss-replay-gain"));

    assert!(labels(bench.cx).contains(&"Measured 0 tracks; 1 failed: a.flac".to_owned()));
}

#[gpui_kit::test]
fn a_scan_with_nothing_to_measure_says_so_and_blocks_nothing(app: &TestAppContext) {
    let library = measurable(&[("a.flac", SONG)]);
    let changes = library.edit(&["a.flac"], &[("REPLAYGAIN_TRACK_GAIN", "-1.00 dB")]);
    library.apply(&changes);
    let mut bench = bench(app, library, &["a.flac"]);
    bench.open_dialog();
    click_id(bench.cx, "track-only");
    assert!(labels(bench.cx).contains(&"Nothing needs measuring".to_owned()));

    click_id(bench.cx, "start-replay-gain");

    assert!(labels(bench.cx).contains(&"Nothing needs measuring".to_owned()));
    assert!(!bench.has("review-replay-gain"));
    assert_eq!(bench.blocked(), None);
}

#[gpui_kit::test]
fn a_scan_that_would_change_nothing_says_so_and_offers_no_review(app: &TestAppContext) {
    let mut bench = two_songs(app);
    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));
    bench.review();
    click_id(bench.cx, "accept-preview");
    bench.wait_for("the result is gone", |bench| bench.blocked().is_none());
    click_id(bench.cx, "cancel-preview");
    bench.wait_for("the library has read the values", |bench| {
        bench.gains().iter().all(Option::is_some)
    });

    bench.open_dialog();
    click_id(bench.cx, "again");
    click_id(bench.cx, "start-replay-gain");
    bench.wait_for_label("Nothing would change");

    assert!(!bench.has("review-replay-gain"));
    assert_eq!(bench.blocked(), None);
}

/// Opens the real decoder, but one that never ends for a file called `endless.flac`, and holds
/// `held` for as long as anything can still open a file.
fn endless_opener(held: Arc<()>) -> impl Fn(&Source) -> Opened + Send + Sync + 'static {
    move |source| {
        std::hint::black_box(&held);
        if source.file().and_then(Path::file_name) == Some("endless.flac".as_ref()) {
            let spec = StreamSpec {
                sample_rate: SampleRate::new(44_100).expect("non-zero"),
                channels: Channels::new(2).expect("non-zero"),
            };
            return Ok(Box::new(FakeDecoder::new(
                spec,
                u64::MAX,
                ReplayGain::default(),
            )));
        }
        open_file(source)
    }
}

/// A scan of one album of two files, the second of which never ends, once the first is measured.
fn scanning_forever<'a>(
    app: &'a TestAppContext,
    held: &Arc<()>,
    tags: &[(&str, &str)],
) -> Bench<'a> {
    let names = ["a.flac", "endless.flac"];
    let library = Library::opening(
        &names.map(|name| (name, SONG)),
        endless_opener(Arc::clone(held)),
    );
    let changes = library.edit(&names, tags);
    library.apply(&changes);
    let mut bench = bench(app, library, &names);
    bench.scan();
    bench.wait_for("the first file is measured", |bench| {
        let jobs = bench.cx.read(|cx| Arc::clone(bench.models.jobs.read(cx)));
        jobs.iter()
            .any(|job| job.kind == JobKind::ReplayGain && job.done == 1)
    });
    bench
}

#[gpui_kit::test]
fn a_running_scan_lets_no_other_start(app: &TestAppContext) {
    let held = Arc::new(());
    let mut bench = scanning_forever(app, &held, &[("ALBUM", "Live")]);

    bench.open_dialog();

    assert!(labels(bench.cx).contains(&"A ReplayGain scan is already running.".to_owned()));
    bench.cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("start-replay-gain").disabled(), Some(true));
    });
    bench.models.commands.release();
}

#[gpui_kit::test]
fn a_stopped_scan_can_be_reviewed(app: &TestAppContext) {
    let held = Arc::new(());
    let mut bench = scanning_forever(app, &held, &[("ALBUM", "Live")]);

    let jobs = bench.cx.read(|cx| Arc::clone(bench.models.jobs.read(cx)));
    let stopper = jobs.iter().find_map(|job| job.stopper.clone());
    stopper.expect("a caller started it").stop();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));

    assert!(
        labels(bench.cx)
            .contains(&"Scan stopped. Measured 1 track; no album values: Live".to_owned())
    );
    let folder = bench.paths[0]
        .parent()
        .expect("a folder")
        .display()
        .to_string();
    assert_eq!(
        bench.detail(),
        Some(format!("No album values: Live ({folder})"))
    );
    bench.review();
}

#[gpui_kit::test]
fn an_album_left_without_values_is_told_apart_by_its_artist(app: &TestAppContext) {
    let held = Arc::new(());
    let tags = [("ALBUM", "Live"), ("ALBUMARTIST", "Band")];
    let mut bench = scanning_forever(app, &held, &tags);

    let jobs = bench.cx.read(|cx| Arc::clone(bench.models.jobs.read(cx)));
    let stopper = jobs.iter().find_map(|job| job.stopper.clone());
    stopper.expect("a caller started it").stop();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));

    assert_eq!(
        bench.detail(),
        Some("No album values: Live (Band)".to_owned())
    );
}

#[gpui_kit::test]
fn quitting_during_a_scan_ends_it_and_releases_the_player(app: &TestAppContext) {
    let held = Arc::new(());
    let bench = scanning_forever(app, &held, &[("ALBUM", "Live")]);

    bench.models.commands.release();

    // It opens only once the last handle on the player is gone.
    assert_eq!(stored_position(bench.directory.path()), None);
    // The scan's threads hold the opener until they end, which an endless file never lets them
    // do by themselves.
    let patience = Instant::now() + PATIENCE;
    while Arc::strong_count(&held) > 1 {
        assert!(Instant::now() < patience, "the scan goes on");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn the_buttons_stay_in_the_window_however_much_failed(app: &TestAppContext) {
    let names: Vec<String> = (0..40)
        .map(|at| format!("a-long-file-name-{at}.flac"))
        .collect();
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), SONG)).collect();
    let library = measurable(&files);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut bench = bench(app, library, &names);
    for path in &bench.paths[1..] {
        fs_err::write(path, b"not audio").expect("written");
    }

    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));

    bench.cx.update(|window, cx| {
        window.render_frame(cx);
        let width = window.viewport_size().width;
        for id in ["review-replay-gain", "dismiss-replay-gain"] {
            let bounds = window.find(id).bounds();
            assert!(bounds.right() <= width, "{id}: {bounds:?} in {width:?}");
            assert!(bounds.size.width > px(30.0), "{id}: {bounds:?}");
        }
    });
}

#[gpui_kit::test]
fn only_the_first_few_failures_and_albums_are_named(app: &TestAppContext) {
    let names: Vec<String> = (0..8).map(|at| format!("{at}.flac")).collect();
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), SONG)).collect();
    let library = measurable(&files);
    for (at, name) in names.iter().enumerate() {
        let title = format!("Album {at}");
        let changes = library.edit(&[name], &[("ALBUM", &title)]);
        library.apply(&changes);
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut bench = bench(app, library, &names);
    for path in &bench.paths[1..] {
        fs_err::write(path, b"not audio").expect("written");
    }

    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));

    let summary = "Measured 1 track; \
        7 failed: 1.flac, 2.flac, 3.flac, 4.flac, 5.flac and 2 more; \
        no album values: Album 1, Album 2, Album 3, Album 4, Album 5 and 2 more";
    let shown = labels(bench.cx);
    assert!(shown.contains(&summary.to_owned()), "{shown:?}");
    let detail = bench.detail().expect("why they failed");
    let lines: Vec<_> = detail.lines().collect();
    assert_eq!(lines.len(), 12, "{detail}");
    assert_eq!(lines[5], "and 2 more files failed");
    assert_eq!(lines[11], "and 2 more albums without values");
    // The tooltip shows it to the pointer alone.
    assert_eq!(crate::testing::names(&tree(bench.cx), "Group"), [detail]);
}

#[gpui_kit::test]
fn what_a_scan_left_out_is_read_by_key(app: &TestAppContext) {
    let library = measurable(&[("1.flac", SONG), ("2.flac", SONG)]);
    let mut bench = bench(app, library, &["1.flac", "2.flac"]);
    fs_err::write(&bench.paths[1], b"not audio").expect("written");
    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));
    let detail = bench.detail().expect("why it failed");

    tap(bench.cx, "tab");
    assert_eq!(reported_focus(&tree(bench.cx))["label"], "Details");
    tap(bench.cx, "enter");
    settle(bench.cx);

    assert_eq!(reported_focus(&tree(bench.cx))["label"], "ReplayGain scan");
    let shown = labels(bench.cx);
    assert!(
        shown.iter().any(|label| label.ends_with(&detail)),
        "{shown:?}"
    );
}

#[gpui_kit::test]
fn a_long_track_text_leaves_the_buttons_of_a_scan_inside_the_bar(app: &TestAppContext) {
    let library = measurable(&[("1.flac", SONG), ("2.flac", SONG)]);
    let mut bench = bench(app, library, &["1.flac", "2.flac"]);
    fs_err::write(&bench.paths[1], b"not audio").expect("written");
    bench.scan();
    bench.wait_for("the scan ends", |bench| bench.has("review-replay-gain"));
    // The dialog the scan was asked from is gone, and a track plays.
    settle(bench.cx);
    bench.models.playback.update(bench.cx, |playback, cx| {
        *playback = playing_a_long_title();
        cx.notify();
    });
    redraw(bench.cx);

    assert_inside_a_narrow_window(
        bench.cx,
        &[
            "read-replay-gain",
            "review-replay-gain",
            "dismiss-replay-gain",
        ],
    );
}
