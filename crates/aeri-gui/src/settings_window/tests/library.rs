//! The page of library folders over a real player and real files, with the folder dialog
//! simulated.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aeri_player::{Job, on_read_under};
use gpui_kit::{OwnedMenuItem, TestAppContext, VisualTestContext};

use super::{Aeri, click_label, shows};
use crate::testing::{click, click_id, names, redraw, tab_to, tap, tree};

mod first_run;

/// A folder of music outside aeri's own files, with its path as the library has it.
struct Music {
    root: PathBuf,
    _directory: tempfile::TempDir,
}

impl Music {
    fn new(files: &[&str]) -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        let root = fs_err::canonicalize(directory.path()).expect("there");
        let music = Self {
            root,
            _directory: directory,
        };
        for file in files {
            music.put(file);
        }
        music
    }

    fn put(&self, name: &str) {
        let to = self.root.join(name);
        fs_err::create_dir_all(to.parent().expect("a folder")).expect("made");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/custom-field.flac");
        fs_err::copy(fixture, to).expect("copied");
    }
}

/// Holds every read of a file under a folder until it is released, which dropping it does.
struct Held(Arc<AtomicBool>);

impl Held {
    fn new(folder: &Path) -> Self {
        let released = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&released);
        on_read_under(folder, move |_| {
            while !held.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self(released)
    }

    fn release(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.release();
    }
}

impl<'a> Aeri<'a> {
    fn open_library(&self) -> &'a mut VisualTestContext {
        let cx = self.open();
        click_label(cx, "Library");
        cx
    }

    /// Each folder and the number of tracks under it.
    fn folders(&self) -> Vec<(PathBuf, usize)> {
        self.app.update(|cx| {
            let rows = self.models.folders.read(cx).rows();
            rows.iter()
                .map(|row| (row.path.clone(), row.tracks))
                .collect()
        })
    }

    fn jobs(&self) -> Arc<[Job]> {
        self.app.update(|cx| Arc::clone(self.models.jobs.read(cx)))
    }

    fn said(&self) -> Option<String> {
        self.app.update(|cx| {
            let said = self.models.folders.read(cx).said();
            said.map(|said| said.to_string())
        })
    }

    fn command_error(&self) -> Option<String> {
        self.app.update(|cx| {
            let error = self.models.error.read(cx).as_ref();
            error.map(ToString::to_string)
        })
    }

    fn until_folders(&self, expected: &[(&Path, usize)]) {
        let expected: Vec<(PathBuf, usize)> = expected
            .iter()
            .map(|(path, tracks)| (path.to_path_buf(), *tracks))
            .collect();
        self.until(&format!("the folders are {expected:?}"), || {
            self.folders() == expected
        });
    }

    /// Until no scan is running. The row of one takes room above `Add folder…`, which moves up
    /// when the scan ends, so a click aimed at the button before that misses it.
    fn until_scans_end(&self) {
        self.until("the scans end", || self.jobs().is_empty());
    }

    fn until_shows(&self, cx: &mut VisualTestContext, part: &str) {
        self.until(part, || {
            redraw(cx);
            shows(cx, part)
        });
    }
}

fn choose(cx: &mut VisualTestContext, picked: &[&Path]) {
    click_id(cx, "add-folder");
    answer(cx, picked);
}

fn answer(cx: &VisualTestContext, picked: &[&Path]) {
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && options.multiple);
        Some(picked.iter().map(|path| path.to_path_buf()).collect())
    });
}

/// Clicks the control a row of the page calls `name`.
fn press_slot(cx: &mut VisualTestContext, name: &'static str) {
    redraw(cx);
    let at = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("no {name}"))
        .center();
    click(cx, at);
    redraw(cx);
}

#[gpui_kit::test]
fn adding_one_folder_and_several_lists_and_scans_them(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let first = Music::new(&["a.flac"]);
    let second = Music::new(&["b.flac", "c.flac"]);
    let third = Music::new(&[]);
    let cx = aeri.open_library();

    choose(cx, &[&first.root]);
    aeri.until_folders(&[(&first.root, 1)]);
    aeri.until_scans_end();
    choose(cx, &[&second.root, &third.root]);

    aeri.until_folders(&[(&first.root, 1), (&second.root, 2), (&third.root, 0)]);
    aeri.until_shows(cx, "2 tracks");
    assert!(shows(cx, &second.root.display().to_string()));
    // Each folder's row is a group named by its path, with its buttons named by what they do.
    let tree = tree(cx);
    let groups = names(&tree, "Group");
    assert!(
        groups.contains(&second.root.display().to_string()),
        "{groups:?}"
    );
    let buttons = names(&tree, "Button");
    for name in ["Add folder…", "Rescan", "Remove"] {
        assert!(buttons.iter().any(|button| button == name), "{buttons:?}");
    }
    assert_eq!(aeri.said(), None);
}

#[gpui_kit::test]
fn a_folder_dialog_that_is_canceled_adds_nothing(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open_library();

    click_id(cx, "add-folder");
    cx.simulate_path_prompt_response(|_| None);
    redraw(cx);

    assert_eq!(aeri.folders(), []);
    assert_eq!(aeri.said(), None);
    assert!(aeri.jobs().is_empty());
}

#[gpui_kit::test]
fn an_error_from_the_folder_dialog_is_shown(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open_library();

    // GPUI's test platform answers a dialog only with a choice, so the failure is handed in.
    app.update(|cx| {
        aeri.models.folders.update(cx, |folders, cx| {
            folders.picked(Err("cannot open the file dialog: no portal".to_owned()), cx);
        });
    });

    aeri.until_shows(cx, "no portal");
    assert_eq!(
        aeri.command_error().as_deref(),
        Some("cannot open the file dialog: no portal")
    );
}

#[gpui_kit::test]
fn an_error_from_a_scan_is_shown(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&[]);
    let cx = aeri.open_library();

    choose(cx, &[&music.root.join("nowhere")]);

    aeri.until_shows(cx, "cannot scan");
    assert!(aeri.command_error().is_some());
    assert_eq!(aeri.folders(), []);
}

#[gpui_kit::test]
fn adding_a_directory_inside_a_folder_says_so_and_rescans_it(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["inner/a.flac"]);
    let cx = aeri.open_library();
    choose(cx, &[&music.root]);
    aeri.until_folders(&[(&music.root, 1)]);
    aeri.until_scans_end();
    // Held, so that the scan asked for is still there to be seen.
    let held = Held::new(&music.root);
    music.put("inner/b.flac");

    choose(cx, &[&music.root.join("inner")]);

    aeri.until_shows(cx, "is inside the library folder");
    let inner = music.root.join("inner");
    aeri.until_shows(cx, &format!("Scanning {}", inner.display()));
    held.release();
    aeri.until_folders(&[(&music.root, 2)]);
}

#[gpui_kit::test]
fn a_row_shows_the_progress_of_its_scan_and_stop_ends_it(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac", "b.flac"]);
    let held = Held::new(&music.root);
    let cx = aeri.open_library();
    choose(cx, &[&music.root]);
    aeri.until_shows(cx, &format!("Scanning {}: 0 of 2", music.root.display()));
    let stopper = aeri.jobs()[0].stopper.clone().expect("asked for");
    let stop: &'static str = format!("stop-scan-{}", aeri.jobs()[0].id.number()).leak();

    press_slot(cx, stop);

    assert!(stopper.stop_requested());
    held.release();
    aeri.until_scans_end();
    redraw(cx);
    assert!(!shows(cx, "Scanning"));
    assert_eq!(aeri.said(), None);
}

#[gpui_kit::test]
fn an_automatic_rescan_shows_no_stop(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac"]);
    let cx = aeri.open_library();
    choose(cx, &[&music.root]);
    aeri.until_folders(&[(&music.root, 1)]);
    aeri.until_scans_end();
    let held = Held::new(&music.root);

    // The library watches the folder, and scans it by itself.
    music.put("b.flac");

    aeri.until_shows(cx, "Scanning");
    let stop: &'static str = format!("stop-scan-{}", aeri.jobs()[0].id.number()).leak();
    assert_eq!(cx.debug_bounds(stop), None);
    held.release();
}

#[gpui_kit::test]
fn a_folder_that_is_not_there_says_so_until_a_rescan_finds_it(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac"]);
    let cx = aeri.open_library();
    choose(cx, &[&music.root]);
    aeri.until_folders(&[(&music.root, 1)]);
    let away = music.root.with_extension("away");
    fs_err::rename(&music.root, &away).expect("moved away");

    press_slot(cx, "rescan-folder-0");

    aeri.until_shows(cx, "not available");
    aeri.until_shows(cx, "is not there");
    fs_err::rename(&away, &music.root).expect("moved back");
    press_slot(cx, "rescan-folder-0");
    aeri.until("it is found", || {
        redraw(cx);
        !shows(cx, "not available")
    });
    assert_eq!(aeri.said(), None);
    assert_eq!(aeri.command_error(), None);
}

#[gpui_kit::test]
fn remove_takes_the_folder_and_its_tracks_away(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac"]);
    let cx = aeri.open_library();
    choose(cx, &[&music.root]);
    aeri.until_folders(&[(&music.root, 1)]);

    press_slot(cx, "remove-folder-0");

    aeri.until_folders(&[]);
    assert!(
        aeri.app
            .update(|cx| aeri.models.library.read(cx).tracks().is_empty())
    );
    assert_eq!(aeri.said(), None);
}

#[gpui_kit::test]
fn remove_during_a_scan_of_the_folder_takes_it_away(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac"]);
    let held = Held::new(&music.root);
    let cx = aeri.open_library();
    choose(cx, &[&music.root]);
    aeri.until_shows(cx, "Scanning");

    press_slot(cx, "remove-folder-0");
    held.release();

    aeri.until_folders(&[]);
    aeri.until_scans_end();
    assert!(
        aeri.app
            .update(|cx| aeri.models.library.read(cx).tracks().is_empty())
    );
    assert_eq!(aeri.said(), None);
}

#[gpui_kit::test]
fn the_menu_item_adds_a_folder_with_the_settings_closed(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac"]);
    let action = app
        .update(|cx| cx.get_menus())
        .expect("set")
        .into_iter()
        .flat_map(|menu| menu.items)
        .find_map(|item| match item {
            OwnedMenuItem::Action { name, action, .. } if name == "Add folder…" => Some(action),
            _ => None,
        })
        .expect("in the menu bar");
    let mut main = VisualTestContext::from_window(aeri.main, app);

    main.update(|window, cx| window.dispatch_action(action, cx));
    main.run_until_parked();
    answer(&main, &[&music.root]);

    aeri.until_folders(&[(&music.root, 1)]);
    assert!(aeri.view().is_none(), "the settings stay closed");
}

#[gpui_kit::test]
fn the_library_page_is_walked_by_tab_while_a_folder_is_scanned(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let (first, second) = (Music::new(&["a.flac"]), Music::new(&["b.flac"]));
    let cx = aeri.open();
    super::by_key::choose_page(cx, "Library");
    tab_to(cx, "Button", "Add folder…");
    tap(cx, "space");
    answer(cx, &[&first.root, &second.root]);
    aeri.until_folders(&[(&first.root, 1), (&second.root, 1)]);
    let held = Held::new(&first.root);
    first.put("c.flac");
    aeri.models.folders.update(&mut app.clone(), |folders, cx| {
        folders.rescan(first.root.clone(), cx);
    });
    aeri.until("the scan runs", || !aeri.jobs().is_empty());
    redraw(cx);

    let stops = super::by_key::walk_settings(cx);

    let names: Vec<&str> = stops.iter().map(|(_, name)| name.as_str()).collect();
    for name in ["Rescan", "Remove", "Stop scan 1", "Add folder…"] {
        assert!(names.contains(&name), "{name:?} in {stops:?}");
    }
    held.release();
}

#[gpui_kit::test]
fn the_library_folders_are_changed_with_keys_alone(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&["a.flac"]);
    let cx = aeri.open();
    super::by_key::choose_page(cx, "Library");

    tab_to(cx, "Button", "Add folder…");
    tap(cx, "space");
    answer(cx, &[&music.root]);
    aeri.until_folders(&[(&music.root, 1)]);
    redraw(cx);
    let held = Held::new(&music.root);
    music.put("b.flac");
    tab_to(cx, "Button", "Rescan");
    tap(cx, "space");
    aeri.until("the scan runs", || !aeri.jobs().is_empty());
    redraw(cx);
    tab_to(cx, "Button", "Stop scan 1");
    tap(cx, "space");
    held.release();
    aeri.until("the scan ends", || aeri.jobs().is_empty());
    redraw(cx);
    tab_to(cx, "Button", "Remove");
    tap(cx, "space");

    aeri.until_folders(&[]);
}
