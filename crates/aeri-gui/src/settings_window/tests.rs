//! The settings window over a real player and a real settings file.

use std::cell::Cell;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use aeri_player::{ConfigEditError, FakeSink, Player, PlayerError, Settings, SettingsChange};
use gpui_kit::component::GlobalState;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Empty, Entity, Focusable as _, OwnedMenuItem, TestAppContext,
    VisualTestContext, WindowOptions, px, size,
};

use super::{Key, SettingsView, SettingsWindow};
use crate::actions::{OpenSettings, Quit};
use crate::models::Models;
use crate::testing::{Rooted, bind_default_keys, click_id, opened, redraw};
use crate::{menu, tokens};

mod by_key;
mod fallbacks;
mod keys;
mod library;

/// aeri's main window stood in for by an empty one, over a real player, with what the settings
/// window needs installed as aeri installs it.
struct Aeri<'a> {
    app: &'a TestAppContext,
    models: Models,
    main: AnyWindowHandle,
    quit: Rc<Cell<bool>>,
    settings: PathBuf,
    _directory: tempfile::TempDir,
}

impl<'a> Aeri<'a> {
    fn new(app: &'a TestAppContext) -> Self {
        Self::over(app, None)
    }

    /// With `config` in the settings file, when there is one to put there.
    fn over(app: &'a TestAppContext, config: Option<&str>) -> Self {
        // The player's threads answer, which the test scheduler does not run.
        app.executor().allow_parking();
        app.update(|cx| {
            gpui_kit::init(cx);
            tokens::install(cx);
            cx.on_window_closed(super::window_closed).detach();
        });
        bind_default_keys(app);
        let directory = tempfile::tempdir().expect("a directory");
        let settings = directory.path().join("config.toml");
        if let Some(config) = config {
            fs_err::write(&settings, config).expect("written");
        }
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        let player = Player::with_fake_sink_and_settings(
            sink,
            7,
            &directory.path().join("library.db"),
            &settings,
        )
        .expect("the player opens");
        let quit = Rc::new(Cell::new(false));
        let asked = Rc::clone(&quit);
        let models = app.update(|cx| {
            let models = Models::new(player, cx);
            super::install(&models, cx);
            crate::folders::install(&models, cx);
            menu::install(move |_| asked.set(true), cx);
            models.commands.release_on_quit(cx);
            models
        });
        // With the context the keys of the window itself need, as aeri's main window has.
        let main = opened(app, WindowOptions::default(), |window, cx| {
            let view = cx.new(|_| Empty);
            cx.new(|cx| Rooted::new(view.into(), window, cx))
        });
        Self {
            app,
            models,
            main,
            quit,
            settings,
            _directory: directory,
        }
    }

    fn file(&self) -> String {
        fs_err::read_to_string(&self.settings).expect("it reads")
    }

    /// Runs the app until `done`, which the player's threads have a part in.
    fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.app.run_until_parked();
            if done() {
                return;
            }
            assert!(Instant::now() < deadline, "never: {what}");
            std::thread::yield_now();
        }
    }

    fn view(&self) -> Option<Entity<SettingsView>> {
        self.app.update(|cx| match cx.try_global()? {
            SettingsWindow::Open(_, view) => view.upgrade(),
            SettingsWindow::Opening => None,
        })
    }

    /// Asks for the settings from the main window, and returns theirs once it is drawn.
    fn open(&self) -> &'a mut VisualTestContext {
        let mut main = VisualTestContext::from_window(self.main, self.app);
        main.dispatch_action(OpenSettings);
        self.settings_window()
    }

    /// The settings window, once it is open and drawn.
    fn settings_window(&self) -> &'a mut VisualTestContext {
        self.until("the settings open", || self.view().is_some());
        let window = self.app.update(|cx| match cx.global() {
            SettingsWindow::Open(window, _) => *window,
            SettingsWindow::Opening => unreachable!("it has just been seen open"),
        });
        let cx = VisualTestContext::from_window(window, self.app).into_mut();
        cx.update(|window, _| window.activate_window());
        redraw(cx);
        cx
    }

    /// What the box of `key` holds.
    fn text(&self, key: Key) -> String {
        let view = self.view().expect("the settings are open");
        self.app.update(|cx| {
            let input = &view.read(cx).fields[key as usize].input;
            input.read(cx).value().to_string()
        })
    }

    fn mistake(&self, key: Key) -> Option<String> {
        let view = self.view().expect("the settings are open");
        self.app.update(|cx| {
            let mistake = view.read(cx).fields[key as usize].mistake.as_ref();
            mistake.map(ToString::to_string)
        })
    }

    fn notice(&self) -> Option<String> {
        let view = self.view().expect("the settings are open");
        self.app
            .update(|cx| view.read(cx).notice.said().map(ToString::to_string))
    }

    /// Replaces what the box of `key` holds with `text`, by typing.
    fn type_into(&self, cx: &mut VisualTestContext, key: Key, text: &str) {
        show(cx, key);
        let view = self.view().expect("the settings are open");
        cx.update(|window, cx| {
            let input = view.read(cx).fields[key as usize].input.clone();
            input.focus_handle(cx).focus(window, cx);
        });
        redraw(cx);
        cx.simulate_keystrokes(&crate::keys::spelled("secondary-a"));
        cx.simulate_input(text);
        redraw(cx);
    }

    /// Waits until the file has `line`.
    fn until_file_has(&self, line: &str) {
        self.until(line, || self.file().contains(line));
    }
}

/// Turns to the page `key` is on.
fn show(cx: &mut VisualTestContext, key: Key) {
    let page = if key == Key::FilesFormat {
        "Files"
    } else {
        "Playback"
    };
    click_label(cx, page);
}

fn click_label(cx: &mut VisualTestContext, label: &'static str) {
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    let at = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label(label).bounds().center()
    });
    crate::testing::click(cx, at);
    redraw(cx);
}

fn texts(cx: &mut VisualTestContext) -> Vec<String> {
    use gpui_kit::test::TestWindowExt as _;
    cx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|text| text.visible())
            .map(|text| text.text().to_owned())
            .collect()
    })
}

fn shows(cx: &mut VisualTestContext, part: &str) -> bool {
    texts(cx).iter().any(|text| text.contains(part))
}

#[gpui_kit::test]
fn each_setting_changed_in_the_window_is_then_in_the_file(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    aeri.type_into(cx, Key::Fade, "90");
    aeri.until_file_has("fade_ms = 90");
    aeri.type_into(cx, Key::Crossfade, "4");
    aeri.until_file_has("crossfade_seconds = 4");
    aeri.type_into(cx, Key::FilesFormat, "{album}/{title}");
    cx.simulate_keystrokes("enter");

    aeri.until_file_has("{album}/{title}");
    assert_eq!(aeri.text(Key::Fade), "90");
}

#[gpui_kit::test]
fn a_changed_fade_and_crossfade_take_effect_without_a_restart(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    aeri.type_into(cx, Key::Fade, "90");
    aeri.type_into(cx, Key::Crossfade, "4");

    let settings = &aeri.models.settings;
    aeri.until("the player goes by them", || {
        app.read(|cx| {
            let running = &settings.read(cx).running;
            running.fade_ms == 90 && running.crossfade_seconds == 4
        })
    });
}

#[gpui_kit::test]
fn each_setting_can_be_put_back_to_its_default(app: &TestAppContext) {
    let aeri = Aeri::over(
        app,
        Some("[files]\nformat = \"{title}\"\n[playback]\nfade_ms = 10\ncrossfade_seconds = 3\n"),
    );
    let cx = aeri.open();

    click_id(cx, "reset-fade");
    aeri.until_file_has("fade_ms = 120");
    click_id(cx, "reset-crossfade");
    aeri.until_file_has("crossfade_seconds = 0");
    show(cx, Key::FilesFormat);
    click_id(cx, "reset-format");

    aeri.until_file_has(&Settings::default().files_format);
}

#[gpui_kit::test]
fn a_number_out_of_range_shows_the_range_and_is_not_saved(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    aeri.type_into(cx, Key::Crossfade, "1.5");

    assert_eq!(
        aeri.mistake(Key::Crossfade).as_deref(),
        Some("A whole number from 0 to 12")
    );
    // Only the digit typed before the point was a number.
    aeri.until_file_has("crossfade_seconds = 1");
}

#[gpui_kit::test]
fn a_format_with_a_mistake_shows_it_and_is_not_saved(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    let before = aeri.file();

    aeri.type_into(cx, Key::FilesFormat, "{album");
    cx.simulate_keystrokes("enter");
    redraw(cx);

    let mistake = aeri.mistake(Key::FilesFormat).expect("a mistake");
    assert!(shows(cx, &mistake), "{mistake}");
    assert_eq!(aeri.file(), before);
}

#[gpui_kit::test]
fn a_half_typed_format_is_not_saved_until_it_is_done_with(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    aeri.type_into(cx, Key::FilesFormat, "{title}");
    // The player makes changes in the order asked, so once this one is in the file, anything
    // the typing had sent would be there too. It is asked for without leaving the box.
    app.update(|cx| {
        let change = SettingsChange::FadeMs(90);
        aeri.models.commands.change_setting(change, cx).detach();
    });
    aeri.until_file_has("fade_ms = 90");
    assert!(
        !aeri.file().contains("format = \"{title}\""),
        "not left yet"
    );

    // Turning to the other page leaves the box.
    show(cx, Key::Fade);
    aeri.until_file_has("format = \"{title}\"");
}

#[gpui_kit::test]
fn closing_the_window_saves_the_format_typed(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    aeri.type_into(cx, Key::FilesFormat, "{album}");

    assert!(cx.simulate_close());

    aeri.until_file_has("format = \"{album}\"");
}

#[gpui_kit::test]
fn quitting_saves_the_format_typed(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    aeri.type_into(cx, Key::FilesFormat, "{album}");

    // What quitting runs, before the process ends.
    app.update(gpui_kit::App::shutdown);

    assert!(aeri.file().contains("format = \"{album}\""));
}

#[gpui_kit::test]
fn asking_twice_gives_one_window(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let mut main = VisualTestContext::from_window(aeri.main, app);

    // Twice before the first is there, and once when it is.
    main.update(|window, cx| {
        window.dispatch_action(Box::new(OpenSettings), cx);
        window.dispatch_action(Box::new(OpenSettings), cx);
    });
    let cx = aeri.settings_window();
    cx.dispatch_action(OpenSettings);
    app.run_until_parked();

    assert_eq!(app.update(|cx| cx.windows().len()), 2);
}

#[gpui_kit::test]
fn a_window_that_was_closed_opens_again(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    cx.update(|window, _| window.remove_window());
    app.run_until_parked();
    assert!(aeri.view().is_none());

    aeri.open();

    assert_eq!(app.update(|cx| cx.windows().len()), 2);
}

#[gpui_kit::test]
fn closing_the_main_window_leaves_none(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    aeri.open();

    app.update(|cx| {
        aeri.main
            .update(cx, |_, window, _| window.remove_window())
            .expect("it is open");
    });
    app.run_until_parked();

    assert_eq!(app.update(|cx| cx.windows().len()), 0);
}

#[gpui_kit::test]
fn the_keys_open_the_settings_and_quit_from_a_text_box_too(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    show(cx, Key::FilesFormat);
    let view = aeri.view().expect("open");
    cx.update(|window, cx| {
        let input = view.read(cx).fields[Key::FilesFormat as usize]
            .input
            .clone();
        input.focus_handle(cx).focus(window, cx);
    });
    redraw(cx);

    cx.simulate_keystrokes(&crate::keys::spelled("secondary-q"));

    assert!(aeri.quit.get());
}

#[gpui_kit::test]
fn the_menus_hold_the_same_items_for_the_system_and_the_row(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let names = |menus: &[gpui_kit::OwnedMenu]| -> Vec<String> {
        let items = menus.iter().flat_map(|menu| &menu.items);
        items
            .filter_map(|item| match item {
                OwnedMenuItem::Action { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect()
    };

    let system = app.update(|cx| cx.get_menus()).expect("set");
    let row = app.update(|cx| GlobalState::global(cx).app_menus().to_vec());

    assert_eq!(
        names(&system),
        ["Add folder…", "Settings…", "Quit aeri", "Edit layout"]
    );
    assert_eq!(
        names(&row),
        ["Add folder…", "Settings…", "Quit aeri", "Edit layout"]
    );
    drop(aeri);
}

#[gpui_kit::test]
fn the_row_of_menus_opens_the_settings(app: &TestAppContext) {
    use gpui_kit::component::menu::AppMenuBar;

    let aeri = Aeri::new(app);
    let row = opened(app, WindowOptions::default(), |_, cx| AppMenuBar::new(cx));
    let mut cx = VisualTestContext::from_window(row, app);
    redraw(&mut cx);

    click_label(&mut cx, "aeri");
    click_label(&mut cx, "Settings…");

    aeri.settings_window();
}

#[gpui_kit::test]
fn an_outside_edit_shows_when_the_window_regains_focus(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    cx.deactivate_window();
    let edited = aeri.file().replace("fade_ms = 120", "fade_ms = 30");
    fs_err::write(&aeri.settings, edited).expect("written");

    cx.update(|window, _| window.activate_window());

    aeri.until("the edit shows", || {
        redraw(cx);
        aeri.text(Key::Fade) == "30"
    });
}

#[gpui_kit::test]
fn a_save_onto_a_file_changed_outside_shows_the_files_values(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    // Answered after the reload made on opening, which would else take the edit in.
    aeri.type_into(cx, Key::Fade, "8");
    aeri.until_file_has("fade_ms = 8");
    let edited = aeri
        .file()
        .replace("crossfade_seconds = 0", "crossfade_seconds = 7");
    fs_err::write(&aeri.settings, &edited).expect("written");

    aeri.type_into(cx, Key::Fade, "9");

    aeri.until("the file's values show", || {
        redraw(cx);
        aeri.text(Key::Fade) == "8" && aeri.text(Key::Crossfade) == "7"
    });
    assert_eq!(aeri.file(), edited);
    let notice = aeri.notice().expect("it says so");
    assert!(notice.contains("changed outside aeri"), "{notice}");
}

#[gpui_kit::test]
fn a_refused_save_keeps_its_notice_when_an_earlier_saves_success_is_taken_later(
    app: &TestAppContext,
) {
    let aeri = Aeri::new(app);
    aeri.open();
    let view = aeri.view().expect("the settings are open");
    let refused = PlayerError::SettingsNotSaved(ConfigEditError::Changed {
        path: aeri.settings.clone(),
    });

    app.update(|cx| {
        view.update(cx, |view, cx| {
            let earlier = view.notice.ask();
            let later = view.notice.ask();
            view.report(later, Some(Err(refused)), cx);
            view.report(earlier, Some(Ok(())), cx);
        });
    });

    assert!(aeri.notice().is_some(), "it says so");
}

#[gpui_kit::test]
fn a_save_that_fails_says_why_and_puts_the_number_back(app: &TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let aeri = Aeri::new(app);
    let cx = aeri.open();
    let directory = aeri.settings.parent().expect("a directory");
    let allow = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        fs_err::set_permissions(directory, permissions).expect("set");
    };
    allow(0o500);

    aeri.type_into(cx, Key::Fade, "9");

    aeri.until("the failure shows", || {
        redraw(cx);
        aeri.notice().is_some() && aeri.text(Key::Fade) == "120"
    });
    allow(0o700);
    let notice = aeri.notice().expect("seen");
    assert!(notice.contains("cannot write"), "{notice}");
    assert!(shows(cx, "Not saved"));
}

#[gpui_kit::test]
fn a_file_that_is_not_valid_shows_the_line_and_nothing_can_be_edited(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    cx.deactivate_window();
    let broken = "[playback]\nfade_ms = 900\n";
    fs_err::write(&aeri.settings, broken).expect("written");

    cx.update(|window, _| window.activate_window());

    aeri.until("the problem shows", || {
        redraw(cx);
        shows(cx, "config.toml:2:")
    });
    assert!(shows(cx, "written anew only when aeri is next started"));
    aeri.type_into(cx, Key::Fade, "9");
    cx.simulate_keystrokes("enter");
    click_id(cx, "reset-crossfade");
    assert_eq!(aeri.text(Key::Fade), "120", "what was there before");
    assert_eq!(aeri.file(), broken);
}

#[gpui_kit::test]
fn a_file_that_was_deleted_says_when_it_is_written_again(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    cx.deactivate_window();
    fs_err::remove_file(&aeri.settings).expect("removed");

    cx.update(|window, _| window.activate_window());

    aeri.until("the problem shows", || {
        redraw(cx);
        shows(cx, "cannot read the settings file")
    });
    assert!(shows(cx, "written anew only when aeri is next started"));
}

#[gpui_kit::test]
fn the_keys_reach_the_settings_from_the_main_window(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let mut main = VisualTestContext::from_window(aeri.main, app);
    main.update(|window, _| window.activate_window());
    redraw(&mut main);

    main.simulate_keystrokes(&crate::keys::spelled("secondary-,"));
    aeri.settings_window();
    main.dispatch_action(Quit);

    assert!(aeri.quit.get());
    assert_eq!(
        aeri.models
            .settings
            .read_with(app, |state, _| state.saved.fade_ms),
        120
    );
}

#[gpui_kit::test]
fn the_window_opens_at_its_own_size(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    let opened = cx.update(|window, _| window.bounds().size);

    assert_eq!(opened, size(px(super::WIDTH), px(super::HEIGHT)));
}

#[gpui_kit::test]
fn a_window_has_a_row_of_menus_only_where_the_system_draws_none(app: &TestAppContext) {
    let aeri = Aeri::new(app);

    let row = app.update(menu::row);

    assert_eq!(row.is_some(), cfg!(not(target_os = "macos")));
    drop(aeri);
}

#[gpui_kit::test]
fn each_setting_is_found_by_its_title_and_by_what_is_said_of_it(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    let titles = ["Fade length", "Crossfade", "Format for file names"];

    for (said, title) in [
        ("milliseconds", "Fade length"),
        ("gapless", "Crossfade"),
        ("makes a folder", "Format for file names"),
    ] {
        click_label(cx, "Search...");
        cx.simulate_keystrokes(&crate::keys::spelled("secondary-a"));
        cx.simulate_input(said);
        redraw(cx);

        let shown = texts(cx);
        let found: Vec<&str> = titles
            .into_iter()
            .filter(|title| shown.iter().any(|text| text == title))
            .collect();
        assert_eq!(found, [title], "searching for {said:?}");
    }
}

/// Whether the button `id` can be clicked.
fn enabled(cx: &mut VisualTestContext, id: &'static str) -> bool {
    use gpui_kit::test::TestWindowExt as _;
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(id).disabled() != Some(true)
    })
}

#[gpui_kit::test]
fn a_setting_at_its_default_has_nothing_to_put_back(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();

    assert!(!enabled(cx, "reset-fade"));
    assert!(!enabled(cx, "reset-crossfade"));
    show(cx, Key::FilesFormat);
    assert!(!enabled(cx, "reset-format"));
}

#[gpui_kit::test]
fn a_box_that_was_emptied_can_be_put_back(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open();
    // An empty box is not saved, so the file still has the default.
    aeri.type_into(cx, Key::Fade, "");
    cx.simulate_keystrokes("backspace");
    redraw(cx);
    assert_eq!(aeri.text(Key::Fade), "");

    assert!(enabled(cx, "reset-fade"));
    click_id(cx, "reset-fade");

    assert_eq!(
        aeri.text(Key::Fade),
        Settings::default().fade_ms.to_string()
    );
}

#[gpui_kit::test]
fn a_format_that_fails_to_save_stays_and_is_saved_when_asked_again(app: &TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let aeri = Aeri::new(app);
    let cx = aeri.open();
    let directory = aeri.settings.parent().expect("a directory");
    let allow = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        fs_err::set_permissions(directory, permissions).expect("set");
    };
    allow(0o500);
    aeri.type_into(cx, Key::FilesFormat, "{album}");
    cx.simulate_keystrokes("enter");
    aeri.until("the failure shows", || aeri.notice().is_some());
    redraw(cx);
    assert_eq!(aeri.text(Key::FilesFormat), "{album}");
    allow(0o700);

    cx.simulate_keystrokes("enter");

    aeri.until_file_has("format = \"{album}\"");
}

/// Changes are made in the order asked, so a save the window had sent before this one is in the
/// file too once this is.
fn after_every_save(aeri: &Aeri<'_>) {
    aeri.app.update(|cx| {
        let change = SettingsChange::FadeMs(90);
        aeri.models.commands.change_setting(change, cx).detach();
    });
    aeri.until_file_has("fade_ms = 90");
}

/// A view that is in no window's tree, so that no frame is drawn and its boxes are filled only
/// when a test does it.
fn undrawn(aeri: &Aeri<'_>) -> (Entity<SettingsView>, VisualTestContext) {
    let mut main = VisualTestContext::from_window(aeri.main, aeri.app);
    let receiver = aeri.models.commands.settings().expect("a player");
    let view = main
        .update(|window, cx| cx.new(|cx| SettingsView::new(&aeri.models, receiver, window, cx)));
    (view, main)
}

#[gpui_kit::test]
fn quitting_before_the_first_frame_saves_no_format(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let before = aeri.file();
    let (view, _main) = undrawn(&aeri);

    app.update(|cx| view.update(cx, SettingsView::commit));

    after_every_save(&aeri);
    assert_eq!(aeri.file(), before.replace("fade_ms = 120", "fade_ms = 90"));
}

#[gpui_kit::test]
fn a_commit_before_an_outside_edit_is_drawn_does_not_undo_it(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some("[files]\nformat = \"{album}\"\n"));
    let (view, mut main) = undrawn(&aeri);
    let receiver = aeri.models.commands.settings().expect("a player");
    main.update(|window, cx| {
        let saved = receiver.borrow().saved.clone();
        view.update(cx, |view, cx| view.follow(&saved, window, cx));
    });
    fs_err::write(&aeri.settings, "[files]\nformat = \"{title}\"\n").expect("written");
    app.update(|cx| aeri.models.commands.reload_settings(cx).detach());
    aeri.until("the edit is read", || {
        receiver.borrow().saved.files_format == "{title}"
    });

    // A save refused because of the edit, answered only now that the edit has been read.
    app.update(|cx| {
        view.update(cx, |view, cx| {
            let changed = ConfigEditError::Changed {
                path: aeri.settings.clone(),
            };
            let save = view.notice.ask();
            view.report(save, Some(Err(PlayerError::SettingsNotSaved(changed))), cx);
            view.commit(cx);
        });
    });

    after_every_save(&aeri);
    let file = aeri.file();
    assert!(file.contains("format = \"{title}\""), "{file}");
}

#[gpui_kit::test]
fn a_box_not_yet_filled_can_still_be_put_back(app: &TestAppContext) {
    let aeri = Aeri::over(app, Some("[files]\nformat = \"{album}\"\n"));
    let (view, mut main) = undrawn(&aeri);

    main.update(|window, cx| {
        view.update(cx, |view, cx| view.reset(Key::FilesFormat, window, cx));
    });

    aeri.until_file_has(&Settings::default().files_format);
}
