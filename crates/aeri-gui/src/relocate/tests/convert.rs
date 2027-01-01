//! Convert in the dialog, through its preview to the report, with programs that stand in for an
//! encoder.

use std::cell::Cell;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{TestAppContext, VisualTestContext};

use super::{
    click_label, example, first_track, open, retype, rig_over, type_folder, window_over,
    window_over_models,
};
use crate::models::Models;
use crate::signals;
use crate::testing::{Library, button, click_id, labels, redraw};

/// A script that makes the fixture at `fixture`, a path from the crates' folder, its copy.
fn makes(fixture: &str) -> String {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(fixture);
    format!("cp '{}' \"$2\"", fixture.display())
}

fn encodes() -> String {
    makes("aeri-library/tests/fixtures/no-tags.mp3")
}

/// Writes part of the copy, and runs until it is ended. The process it starts is in `started`,
/// beside the script.
const HANGS: &str = "here=$(dirname \"$0\"); echo part > \"$2\"\n\
                     sleep 60 & echo $! >> \"$here/started\"; wait";

/// A FLAC and an MP3 file, in one playlist.
const MIXED: [(&str, &str); 2] = [("a.flac", "no-tags.flac"), ("b.mp3", "no-tags.mp3")];

fn library(files: &[(&str, &str)], profiles: &[(&str, &str, String)]) -> Library {
    let library = Library::converting(files, profiles);
    let names: Vec<_> = files.iter().map(|&(name, _)| name).collect();
    library.hold(&names);
    library
}

/// The dialog over `files`, which a player with `profiles` answers before each call returns.
fn harness<'a>(
    app: &'a TestAppContext,
    files: &[(&str, &str)],
    profiles: &[(&str, &str, String)],
) -> (Library, &'a mut VisualTestContext) {
    let library = library(files, profiles);
    let mut rig = rig_over(app, &library);
    rig.models.commands = rig.models.commands.clone().moving_files(&library.player);
    let convert = library.player.settings().borrow().running.convert.clone();
    app.update(|cx| {
        rig.models
            .settings
            .update(cx, |settings, _| settings.running.convert = convert);
    });
    let cx = window_over(app, &rig);
    (library, cx)
}

/// A folder beside the library, which nothing has made yet.
fn out(library: &Library) -> PathBuf {
    let beside = library.directory.path().canonicalize().expect("there");
    beside.join("out")
}

/// Opens the dialog on `count` tracks, and asks to convert them into `folder`, each under its
/// own file name.
fn ask(cx: &mut VisualTestContext, count: u8, folder: &Path) {
    open(cx, count);
    retype(cx, "{filename}");
    click_label(cx, "Convert");
    type_folder(cx, folder);
}

/// Whether `rows` are drawn one after another.
fn drawn_together(drawn: &[String], rows: &[&str]) -> bool {
    drawn.windows(rows.len()).any(|texts| texts == rows)
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

#[gpui_kit::test]
fn the_profiles_offered_are_those_of_the_settings(app: &TestAppContext) {
    let profiles = [("phone", "mp3", encodes()), ("player", "flac", encodes())];
    let (library, cx) = harness(app, &MIXED, &profiles);

    ask(cx, 1, &out(&library));

    let offered = |cx: &mut VisualTestContext, name| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find_by_label(name).is_some()
        })
    };
    assert!(offered(cx, "phone") && offered(cx, "player"));
    assert!(!offered(cx, "mp3"));
}

#[gpui_kit::test]
fn the_example_path_follows_the_profile_and_its_extension(app: &TestAppContext) {
    let profiles = [("small", "mp3", encodes()), ("same", "flac", encodes())];
    let (library, cx) = harness(app, &MIXED, &profiles);
    let out = out(&library);

    ask(cx, 1, &out);

    assert_eq!(example(cx), Some(first_track(&out.join("a.mp3"))));
    click_label(cx, "same");
    assert_eq!(example(cx), Some(first_track(&out.join("a.flac"))));
    click_label(cx, "small");
    assert_eq!(example(cx), Some(first_track(&out.join("a.mp3"))));
}

#[gpui_kit::test]
fn a_conversion_needs_a_folder(app: &TestAppContext) {
    let (_library, cx) = harness(app, &MIXED, &[("mp3", "mp3", encodes())]);
    open(cx, 1);

    click_label(cx, "Convert");

    assert_eq!(
        example(cx).as_deref(),
        Some("Give the folder to convert to")
    );
}

#[gpui_kit::test]
fn the_preview_tells_converted_from_copied_and_nothing_is_written_before_accepting(
    app: &TestAppContext,
) {
    let (library, cx) = harness(app, &MIXED, &[("mp3", "mp3", encodes())]);
    let out = out(&library);
    ask(cx, 2, &out);

    click_id(cx, "preview-relocate");

    let drawn = labels(cx);
    assert!(
        drawn.contains(&"Preview conversion of 2 files".to_owned()),
        "{drawn:?}"
    );
    for (to, how) in [("a.mp3", "converted to MP3"), ("b.mp3", "copied unchanged")] {
        let to = shown(&out.join(to));
        assert!(drawn_together(&drawn, &["→", &to, how]), "{drawn:?}");
    }
    assert_eq!(
        button(cx, "accept-preview").as_deref(),
        Some("Convert 2 files")
    );
    assert!(!out.exists());

    click_id(cx, "accept-preview");

    assert!(out.join("a.mp3").exists() && out.join("b.mp3").exists());
    assert!(library.path("a.flac").exists() && library.path("b.mp3").exists());
    let drawn = labels(cx);
    assert!(
        drawn.contains(&"1 file converted, 1 copied".to_owned()),
        "{drawn:?}"
    );
}

#[gpui_kit::test]
fn the_report_lists_the_failures_and_the_copies_of_another_shape(app: &TestAppContext) {
    let files = [
        ("a.flac", "no-tags.flac"),
        ("b.flac", "no-tags.flac"),
        ("c.mp3", "no-tags.mp3"),
    ];
    let script = format!(
        "case \"$1\" in *b.flac) echo broken >&2; exit 1;; esac\n{}",
        makes("aeri-player/tests/convert_audio/mono-48k.mp3")
    );
    let (library, cx) = harness(app, &files, &[("mp3", "mp3", script)]);
    ask(cx, 3, &out(&library));
    click_id(cx, "preview-relocate");
    // After the check, so that the copy fails and does not block the conversion.
    let unreadable = std::fs::Permissions::from_mode(0o000);
    fs_err::set_permissions(library.path("c.mp3"), unreadable).expect("permissions");

    click_id(cx, "accept-preview");

    let drawn = labels(cx);
    assert!(drawn.contains(&shown(&library.path("c.mp3"))), "{drawn:?}");
    let failed = shown(&library.path("b.flac"));
    let reason = format!("\"sh\" failed on {failed} (exit status: 1): broken");
    let reshaped = shown(&library.path("a.flac"));
    assert!(
        drawn_together(
            &drawn,
            &[
                "1 file converted",
                "1 file could not be converted and 1 file could not be copied",
                &failed,
                &reason,
            ]
        ),
        "{drawn:?}"
    );
    assert!(
        drawn_together(
            &drawn,
            &[
                &reshaped,
                "the copy has 48000 Hz, 1 channel; the original has 44100 Hz, 2 channels",
            ]
        ),
        "{drawn:?}"
    );
}

/// Draws until `done`, while the player's threads and the programs they run get on with it.
fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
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

/// The processes the [`HANGS`] scripts of `library` have started.
fn started(library: &Path) -> Vec<String> {
    let started = fs_err::read_to_string(library.join("started")).unwrap_or_default();
    started.lines().map(str::to_owned).collect()
}

fn runs(process: &str) -> bool {
    let signaled = Command::new("kill")
        .args(["-0", process])
        .output()
        .expect("kill runs");
    signaled.status.success()
}

/// A conversion of one file that does not end by itself, under way in the preview, on a player
/// that answers as it does outside tests.
fn hanging(app: &TestAppContext) -> (Library, Models, &mut VisualTestContext) {
    // The player's threads answer, which the test scheduler does not run.
    app.executor().allow_parking();
    app.update(gpui_kit::init);
    let library = library(&MIXED, &[("mp3", "mp3", HANGS.to_owned())]);
    let models = app.update(|cx| Models::new(library.player.clone(), cx));
    let cx = window_over_models(app, &models);
    let (beside, out) = (library.directory.path().to_owned(), out(&library));
    // The library arrives after the window is made.
    wait_until(cx, |cx| {
        cx.read(|cx| models.library.read(cx).tracks().len() == 2)
    });
    ask(cx, 1, &out);
    let example = first_track(&out.join("a.mp3"));
    wait_until(cx, |cx| self::example(cx).as_ref() == Some(&example));
    click_id(cx, "preview-relocate");
    wait_until(cx, |cx| {
        click_id(cx, "accept-preview");
        !started(&beside).is_empty()
    });
    (library, models, cx)
}

#[gpui_kit::test]
fn the_window_stays_while_converting_and_stop_ends_the_programs(app: &TestAppContext) {
    let (library, models, cx) = hanging(app);
    let programs = started(library.directory.path());

    assert!(!cx.simulate_close());
    wait_until(cx, |cx| {
        labels(cx).contains(&"Converting: 0 of 1".to_owned())
    });
    wait_until(cx, |cx| {
        let drawn = labels(cx);
        if drawn.contains(&"Not attempted:".to_owned()) {
            return true;
        }
        if button(cx, "cancel-preview").as_deref() == Some("Stop") {
            click_id(cx, "cancel-preview");
        }
        false
    });

    wait_until(cx, |_| !programs.iter().any(|program| runs(program)));
    assert!(!out(&library).exists());
    assert!(cx.simulate_close());
    models.commands.release();
}

#[gpui_kit::test]
fn quitting_ends_the_programs_and_removes_what_they_wrote(app: &TestAppContext) {
    let (library, models, _) = hanging(app);
    app.update(|cx| models.commands.release_on_quit(cx));
    let Library {
        directory, player, ..
    } = library;
    // The window's is then the last handle, as it is outside tests.
    drop(player);
    let programs = started(directory.path());
    let out = directory.path().join("out");
    assert!(out.exists());

    // As from the Dock or on logging out, which asks no window.
    app.quit();

    // The player has stopped once it is released, so the copy being made has gone.
    assert!(!out.exists());
    wait_until_ended(&programs);
}

fn wait_until_ended(programs: &[String]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while programs.iter().any(|program| runs(program)) {
        assert!(Instant::now() < deadline, "{programs:?} still run");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Names the folder the process a signal is sent to reports in, and marks it as that process.
const REPORT: &str = "AERI_SIGNALED_REPORT";

/// What the signaled process does: converts until it is asked to quit, then quits.
fn convert_until_quit(app: &TestAppContext, report: &Path) {
    let (library, models, _) = hanging(app);
    let asked = Rc::new(Cell::new(false));
    app.update(|cx| {
        models.commands.release_on_quit(cx);
        let asked = Rc::clone(&asked);
        signals::follow(move |_| asked.set(true), cx).expect("listened for");
    });
    let Library {
        directory, player, ..
    } = library;
    // The window's is then the last handle, as it is outside tests.
    drop(player);
    // Renamed into place, so that it is never read half written.
    let written = report.join("written");
    fs_err::write(&written, shown(directory.path())).expect("written");
    fs_err::rename(written, report.join("library")).expect("renamed");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !asked.get() {
        assert!(Instant::now() < deadline, "not asked to quit");
        app.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    // The test platform's `App::quit` does nothing, so quit as that does elsewhere.
    app.quit();
}

/// A process that is converting, and asks itself to quit when a signal does.
struct Converting {
    process: Child,
    /// Where it keeps its library.
    library: PathBuf,
    programs: Vec<String>,
    /// Holds the library too, which the process does not remove if it is killed.
    _folder: tempfile::TempDir,
}

impl Converting {
    /// Starts one from `command`, which runs this test binary.
    fn start(mut command: Command) -> Self {
        let module = module_path!().split_once("::").expect("in the crate").1;
        let name =
            format!("{module}::a_signal_to_quit_ends_the_programs_and_removes_what_they_wrote");
        let folder = tempfile::tempdir().expect("a folder");
        let process = command
            .args(["--exact", &name])
            .env(REPORT, folder.path())
            .env("TMPDIR", folder.path())
            .spawn()
            .expect("started");
        let report = folder.path().join("library");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !report.exists() {
            assert!(Instant::now() < deadline, "nothing is converting");
            std::thread::sleep(Duration::from_millis(10));
        }
        let library = PathBuf::from(fs_err::read_to_string(report).expect("read"));
        let programs = started(&library);
        assert!(library.join("out").exists());
        Self {
            process,
            library,
            programs,
            _folder: folder,
        }
    }

    fn signal(&self, signal: &str) {
        let sent = Command::new("kill")
            .args([format!("-{signal}"), self.process.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success());
    }

    /// Checks that `signal` makes it quit, leaving nothing of the conversion.
    fn quits_on(mut self, signal: &str) {
        self.signal(signal);
        let status = self.process.wait().expect("ends");

        assert!(!self.library.join("out").exists(), "SIG{signal}: {status}");
        wait_until_ended(&self.programs);
        assert!(status.success(), "SIG{signal}: {status}");
    }
}

/// Holds unless the tests are themselves run with SIGHUP or SIGINT ignored.
#[gpui_kit::test]
fn a_signal_to_quit_ends_the_programs_and_removes_what_they_wrote(app: &TestAppContext) {
    if let Some(report) = std::env::var_os(REPORT) {
        return convert_until_quit(app, Path::new(&report));
    }
    for signal in ["INT", "TERM", "HUP"] {
        let test = std::env::current_exe().expect("this test");
        Converting::start(Command::new(test)).quits_on(signal);
    }
}

#[gpui_kit::test]
fn a_signal_ignored_at_start_stays_ignored(_: &TestAppContext) {
    for ignored in ["HUP", "INT"] {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", &format!("trap '' {ignored}; exec \"$0\" \"$@\"")])
            .arg(std::env::current_exe().expect("this test"));
        let mut converting = Converting::start(command);

        converting.signal(ignored);
        // Long enough for a signal that was listened for to have been acted on.
        std::thread::sleep(Duration::from_millis(500));

        assert_eq!(
            converting.process.try_wait().expect("asked"),
            None,
            "SIG{ignored}"
        );
        assert!(converting.library.join("out").exists(), "SIG{ignored}");
        converting.quits_on("TERM");
    }
}
