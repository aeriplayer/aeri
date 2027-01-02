use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aeri_layout::DEFAULT_LAYOUT;
use aeri_player::{BringForward, ConfigEditError, FakeSink, LibraryError, Listener};
use aeri_script::Fallbacks;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::*;
use crate::opened::Opened;
use crate::widgets::REGISTRY;

fn layout_in(directory: &tempfile::TempDir) -> PathBuf {
    directory.path().join("aeri/layout.toml")
}

fn failure_of(source: &str) -> Failure {
    let directory = tempfile::tempdir().expect("a directory");
    let path = layout_in(&directory);
    fs_err::create_dir_all(path.parent().expect("a parent")).expect("the directory is made");
    fs_err::write(&path, source).expect("the layout is written");

    match read_layout(&path, REGISTRY, &Fallbacks::defaults()) {
        Err(failure) => failure,
        Ok(_) => panic!("the layout was accepted:\n{source}"),
    }
}

#[test]
fn a_missing_layout_file_is_written_with_the_default_and_the_default_is_read() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = layout_in(&directory);

    let (loaded, _) =
        read_layout(&path, REGISTRY, &Fallbacks::defaults()).expect("the default loads");

    assert_eq!(
        fs_err::read_to_string(&path).expect("it is written"),
        DEFAULT_LAYOUT
    );
    assert_eq!(loaded.window.width.get(), 1400);
    assert_eq!(loaded.window.height.get(), 900);
}

#[test]
fn a_layout_file_that_is_there_is_read_and_never_written() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = layout_in(&directory);
    fs_err::create_dir_all(path.parent().expect("a parent")).expect("the directory is made");
    let mine =
        "[window]\nwidth = 800\nheight = 600\n[root]\nkind = \"widget\"\nwidget = \"cover\"\n";
    fs_err::write(&path, mine).expect("the layout is written");

    let (loaded, _) = read_layout(&path, REGISTRY, &Fallbacks::defaults()).expect("it loads");

    assert_eq!(loaded.window.width.get(), 800);
    assert_eq!(fs_err::read_to_string(&path).expect("it is there"), mine);
}

#[test]
fn a_layout_file_that_cannot_be_made_is_a_failure_naming_it() {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("file");
    fs_err::write(&file, b"").expect("a file");
    let path = file.join("inside/layout.toml");

    let Err(failure) = read_layout(&path, REGISTRY, &Fallbacks::defaults()) else {
        panic!("a file is in the way");
    };

    assert_eq!(failure.headline, "The layout file cannot be read");
    assert!(failure.detail.contains("inside"), "{}", failure.detail);
}

#[test]
fn text_that_is_not_a_layout_is_a_failure_naming_the_file_the_line_and_how_to_fix_it() {
    let failure = failure_of("[root]\nkind = \"grid\"\n");

    assert_eq!(failure.headline, "The layout file cannot be used");
    assert!(
        failure.detail.contains("layout.toml:2:8: "),
        "{}",
        failure.detail
    );
    assert!(failure.detail.contains("`grid`"), "{}", failure.detail);
    assert!(
        failure
            .detail
            .contains("delete it to get the default layout back"),
        "{}",
        failure.detail
    );
}

#[test]
fn a_widget_that_is_not_in_the_registry_is_named_with_the_ones_that_are() {
    let failure = failure_of("[root]\nkind = \"widget\"\nwidget = \"gadget\"\n");

    assert!(failure.detail.contains("`gadget`"), "{}", failure.detail);
    assert!(failure.detail.contains("`text`"), "{}", failure.detail);
}

#[test]
fn a_widgets_settings_that_do_not_read_are_a_failure_at_its_own_line() {
    let failure = failure_of(
        "[root]\nkind = \"widget\"\nwidget = \"text\"\nsettings = { format = \"{title}\", color = 3 }\n",
    );

    assert!(
        failure.detail.contains("layout.toml:4:"),
        "{}",
        failure.detail
    );
    assert!(failure.detail.contains("text: "), "{}", failure.detail);
    assert!(failure.detail.contains("color"), "{}", failure.detail);
}

#[test]
fn a_format_in_a_widgets_settings_that_does_not_parse_is_a_failure_before_any_window() {
    let failure = failure_of(
        "[root]\nkind = \"widget\"\nwidget = \"text\"\nsettings = { format = \"{title\" }\n",
    );

    assert!(
        failure.detail.contains("layout.toml:4:"),
        "{}",
        failure.detail
    );
    assert!(
        failure.detail.contains("`format` does not parse"),
        "{}",
        failure.detail
    );
}

#[test]
fn a_text_widget_without_its_format_is_a_failure() {
    let failure = failure_of("[root]\nkind = \"widget\"\nwidget = \"text\"\n");

    assert!(failure.detail.contains("format"), "{}", failure.detail);
}

#[test]
fn the_layout_sits_beside_the_settings() {
    let locations = Locations {
        database: PathBuf::from("/data/aeri/library.db"),
        settings: PathBuf::from("/config/aeri/config.toml"),
        layout: PathBuf::from("/config/aeri/config.toml").with_file_name(LAYOUT_FILE),
        keys: PathBuf::from("/config/aeri/config.toml").with_file_name(KEYS_FILE),
    };

    assert_eq!(locations.layout, PathBuf::from("/config/aeri/layout.toml"));
    assert_eq!(locations.keys, PathBuf::from("/config/aeri/keys.toml"));
}

#[test]
fn a_data_folder_that_cannot_be_made_is_a_failure_naming_it_and_the_reason() {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("file");
    fs_err::write(&file, b"").expect("a file");
    let data = file.join("aeri");
    let locations = Locations {
        database: data.join("library.db"),
        settings: directory.path().join("config.toml"),
        layout: directory.path().join("layout.toml"),
        keys: directory.path().join("keys.toml"),
    };

    let Err(failure) = start(&locations, &Opened::default()) else {
        panic!("a file is in the way");
    };

    assert_eq!(failure.headline, "aeri cannot find its files");
    assert!(
        failure.detail.contains(&data.display().to_string()),
        "{}",
        failure.detail
    );
    assert!(
        failure.detail.contains("Not a directory"),
        "{}",
        failure.detail
    );
}

/// An aeri that is already running, over `directory`, and listening.
struct Running {
    locations: Locations,
    player: Player,
    _listener: Listener,
}

impl Running {
    fn start(directory: &tempfile::TempDir, window: Option<UnboundedSender<BringForward>>) -> Self {
        let database = directory.path().join("library.db");
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        sink.observer().hold();
        let player = Player::with_fake_sink_opening(sink, 7, &database, aeri_player::open_file)
            .expect("the player opens");
        let listener = window.map_or_else(
            || Listener::start(player.clone()),
            |window| Listener::start_with_window(player.clone(), window),
        );
        Self {
            locations: Locations {
                database,
                settings: directory.path().join("config.toml"),
                layout: directory.path().join("layout.toml"),
                keys: directory.path().join("keys.toml"),
            },
            player,
            _listener: listener.expect("it listens"),
        }
    }

    /// The names of the files in the playlist called `play`.
    fn opened(&self) -> Vec<String> {
        let state = self.player.subscribe().borrow().clone();
        state
            .playlists
            .iter()
            .filter(|list| list.name() == "play")
            .flat_map(|list| list.entries())
            .filter_map(|entry| entry.track.source.file()?.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect()
    }
}

/// A file the player can open, as `name` in `directory`.
fn audio(directory: &tempfile::TempDir, name: &str) -> PathBuf {
    let from = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../aeri-library/tests/fixtures/no-tags.flac");
    let to = directory.path().join(name);
    fs_err::copy(from, &to).expect("the fixture is copied");
    to
}

/// A request to open `paths`.
fn of(paths: &[PathBuf]) -> Opened {
    Opened {
        paths: paths.to_vec(),
        ..Opened::default()
    }
}

fn handed_over(running: &Running, paths: &[PathBuf]) {
    match start(&running.locations, &of(paths)) {
        Ok(None) => {}
        Ok(Some(_)) => panic!("the database was free"),
        Err(failure) => panic!("{}: {}", failure.headline, failure.detail),
    }
}

fn shown(running: &Running, paths: &[PathBuf]) -> Failure {
    match start(&running.locations, &of(paths)) {
        Err(failure) => failure,
        Ok(_) => panic!("nothing to show"),
    }
}

#[test]
fn a_second_aeri_hands_its_files_to_the_window_that_is_open() {
    let directory = tempfile::tempdir().expect("a directory");
    let (window, mut asked) = unbounded_channel();
    let running = Running::start(&directory, Some(window));

    handed_over(&running, &[audio(&directory, "one.flac")]);

    assert_eq!(running.opened(), ["one.flac"]);
    assert_eq!(
        asked.try_recv(),
        Ok(BringForward {
            problems: Vec::new()
        })
    );
}

#[test]
fn a_second_aeri_without_files_only_asks_the_window_to_come_forward() {
    let directory = tempfile::tempdir().expect("a directory");
    let (window, mut asked) = unbounded_channel();
    let running = Running::start(&directory, Some(window));

    handed_over(&running, &[]);

    assert_eq!(running.opened(), [""; 0]);
    assert_eq!(
        asked.try_recv(),
        Ok(BringForward {
            problems: Vec::new()
        })
    );
}

#[test]
fn what_could_not_be_opened_is_for_the_open_window_to_say() {
    let directory = tempfile::tempdir().expect("a directory");
    let (window, mut asked) = unbounded_channel();
    let running = Running::start(&directory, Some(window));
    let list = directory.path().join("list.m3u8");
    audio(&directory, "one.flac");
    fs_err::write(&list, "one.flac\nhttp://example.com/stream\n").expect("written");

    handed_over(&running, &[list]);
    handed_over(&running, &[directory.path().join("gone.flac")]);

    assert_eq!(running.opened(), ["one.flac"]);
    let left_out = asked.try_recv().expect("the first is told").problems;
    assert!(left_out[0].contains("list.m3u8"), "{left_out:?}");
    let failed = asked.try_recv().expect("the second is told").problems;
    assert!(failed[0].contains("gone.flac"), "{failed:?}");
}

#[test]
fn what_is_no_file_is_for_the_open_window_to_say() {
    let directory = tempfile::tempdir().expect("a directory");
    let (window, mut asked) = unbounded_channel();
    let running = Running::start(&directory, Some(window));
    let opened = Opened {
        paths: vec![audio(&directory, "one.flac")],
        left_out: vec!["https://example.com cannot be opened".to_owned()],
    };

    assert!(matches!(start(&running.locations, &opened), Ok(None)));

    assert_eq!(running.opened(), ["one.flac"]);
    let problems = asked.try_recv().expect("the window is told").problems;
    assert_eq!(problems, opened.left_out);
}

#[test]
fn files_play_in_a_running_aeri_that_has_no_window() {
    let directory = tempfile::tempdir().expect("a directory");
    let running = Running::start(&directory, None);

    handed_over(&running, &[audio(&directory, "one.flac")]);

    assert_eq!(running.opened(), ["one.flac"]);
}

#[test]
fn with_no_window_to_say_it_in_what_could_not_be_opened_is_shown_here() {
    let directory = tempfile::tempdir().expect("a directory");
    let running = Running::start(&directory, None);

    let failure = shown(&running, &[directory.path().join("gone.flac")]);

    assert_eq!(failure.headline, "aeri could not open everything");
    assert!(failure.detail.contains("gone.flac"), "{}", failure.detail);
}

#[test]
fn with_no_window_and_no_files_aeri_is_said_to_be_open_already() {
    let directory = tempfile::tempdir().expect("a directory");
    let running = Running::start(&directory, None);

    let failure = shown(&running, &[]);

    assert_eq!(failure.headline, "aeri is already open");
}

#[test]
fn another_aeri_holding_the_database_is_said_in_plain_words_with_its_path() {
    let locations = Locations {
        database: PathBuf::from("/data/aeri/library.db"),
        settings: PathBuf::from("/config/aeri/config.toml"),
        layout: PathBuf::from("/config/aeri/layout.toml"),
        keys: PathBuf::from("/config/aeri/keys.toml"),
    };

    let failure = player_failure(
        &PlayerError::InUse {
            database: PathBuf::from("/data/aeri/library.db"),
        },
        &locations,
    );

    assert_eq!(failure.headline, "aeri is already open");
    assert!(
        failure.detail.contains("/data/aeri/library.db"),
        "{}",
        failure.detail
    );
}

#[test]
fn any_other_player_error_is_shown_with_its_causes_and_the_settings_path() {
    let locations = Locations {
        database: PathBuf::from("/data/aeri/library.db"),
        settings: PathBuf::from("/config/aeri/config.toml"),
        layout: PathBuf::from("/config/aeri/layout.toml"),
        keys: PathBuf::from("/config/aeri/keys.toml"),
    };
    let error = PlayerError::Io(io::Error::other("the disk is full"));

    let failure = player_failure(&error, &locations);

    assert_eq!(failure.headline, "aeri cannot start");
    assert!(
        failure.detail.contains("the disk is full"),
        "{}",
        failure.detail
    );
    assert!(
        failure.detail.contains("/config/aeri/config.toml"),
        "{}",
        failure.detail
    );
}

#[test]
fn a_database_that_cannot_be_opened_names_aeri_restore() {
    let locations = Locations {
        database: PathBuf::from("/data/aeri/library.db"),
        settings: PathBuf::from("/config/aeri/config.toml"),
        layout: PathBuf::from("/config/aeri/layout.toml"),
        keys: PathBuf::from("/config/aeri/keys.toml"),
    };
    let error = PlayerError::Library(LibraryError::NewerSchema {
        path: locations.database.clone(),
        found: 9,
        supported: 5,
    });

    let failure = player_failure(&error, &locations);

    assert!(
        failure.detail.contains("schema version 9") && failure.detail.contains("`aeri restore`"),
        "{}",
        failure.detail
    );
}

#[test]
fn the_keys_file_is_written_once_with_the_default_keys_and_then_left_alone() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("aeri").join("keys.toml");

    let first = read_keymap(&path).expect("the default keys are used");
    assert_eq!(
        fs_err::read_to_string(&path).expect("written"),
        DEFAULT_KEYS
    );
    fs_err::write(&path, "").expect("emptied by the user");
    let second = read_keymap(&path).expect("an empty file is no bindings");

    assert_ne!(first.bindings.len(), 0);
    assert_eq!(second.bindings.len(), 0, "reading it writes nothing");
}

#[test]
fn a_keys_file_with_an_unknown_action_is_a_failure_naming_file_line_and_column() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("keys.toml");
    fs_err::write(
        &path,
        "[[binding]]\nkey = \"x\"\naction = \"fly\"\ncontext = \"global\"\n",
    )
    .expect("written");

    let failure = read_keymap(&path).expect_err("a failure");

    assert_eq!(failure.headline, "The keys file cannot be used");
    assert!(
        failure.detail.contains("keys.toml:3:"),
        "{}",
        failure.detail
    );
    assert!(failure.detail.contains("fly"), "{}", failure.detail);
}

/// Edits the default file, with a comment on every line that starts a value, and returns what was
/// written beside what was expected: one line changed.
fn one_line_changed(
    default: &str,
    change: impl FnOnce(&mut toml::Table),
    check: impl Fn(&str) -> Result<(), io::Error>,
    was: &str,
    is: &str,
) -> (String, String) {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("file.toml");
    let mine = format!("# mine\n\n{}", default.replace(",\n", ", # kept\n"));
    fs_err::write(&path, &mine).expect("the file is written");
    let mut file = ConfigFile::open(&path, default).expect("it opens");

    file.edit(change, check).expect("it is saved");

    assert_eq!(mine.matches(was).count(), 1, "{was} names one place");
    (
        fs_err::read_to_string(&path).expect("it is there"),
        mine.replace(was, is),
    )
}

#[test]
fn one_value_of_the_default_layout_changes_and_nothing_else() {
    let (after, expected) = one_line_changed(
        DEFAULT_LAYOUT,
        |table| {
            let sizes = table["root"]["children"][1]["children"][2]["sizes"].as_array();
            let mut sizes = sizes.expect("the sizes").clone();
            sizes[1] = 8.into();
            let root = table["root"].as_table_mut().expect("the root");
            let columns = root["children"].as_array_mut().expect("columns");
            let right = columns[1].as_table_mut().expect("the right column");
            let rows = right["children"].as_array_mut().expect("rows");
            let bar = rows[2].as_table_mut().expect("the bar");
            bar.insert("sizes".to_owned(), sizes.into());
        },
        |text| {
            load(text, REGISTRY, &Fallbacks::defaults())
                .map(drop)
                .map_err(|error| io::Error::other(error.message))
        },
        "            6, # kept\n",
        "            8, # kept\n",
    );

    assert_eq!(after, expected);
}

#[test]
fn one_value_of_the_default_keys_changes_and_nothing_else() {
    let (after, expected) = one_line_changed(
        DEFAULT_KEYS,
        |table| {
            let bindings = table["binding"].as_array_mut().expect("bindings");
            let first = bindings[0].as_table_mut().expect("a binding");
            first.insert("key".to_owned(), "k".into());
        },
        |text| {
            Keymap::parse(text, &crate::actions::ids(), &crate::keys::CONTEXTS)
                .map(drop)
                .map_err(io::Error::other)
        },
        "key     = \"space\"",
        "key     = \"k\"",
    );

    assert_eq!(after, expected);
}

#[test]
fn a_layout_that_would_not_load_is_not_saved() {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("layout.toml");
    let mut file = ConfigFile::open(&path, DEFAULT_LAYOUT).expect("it is created");

    let error = file
        .edit(
            |table| drop(table.remove("root")),
            |text| {
                load(text, REGISTRY, &Fallbacks::defaults())
                    .map(drop)
                    .map_err(|error| io::Error::other(error.message))
            },
        )
        .expect_err("a layout needs a root");

    assert!(
        matches!(error, ConfigEditError::Rejected { .. }),
        "{error:?}"
    );
    assert_eq!(
        fs_err::read_to_string(&path).expect("it is there"),
        DEFAULT_LAYOUT
    );
}

#[test]
fn a_queue_column_that_does_not_parse_is_a_failure_naming_the_file_and_the_line() {
    let failure = failure_of(
        "[root]\nkind = \"widget\"\nwidget = \"queue\"\nsettings = { columns = [{ title = \"T\", format = \"{title\" }] }\n",
    );

    assert!(
        failure.detail.contains("layout.toml:4:"),
        "{}",
        failure.detail
    );
    assert!(
        failure.detail.contains("queue: `format` does not parse"),
        "{}",
        failure.detail
    );
}

/// The files of the library's snapshot once there are `count` of them.
fn files_once(player: &Player, count: usize) -> Vec<PathBuf> {
    let started = Instant::now();
    loop {
        let snapshot = player.library().borrow().clone();
        if snapshot.tracks().len() == count {
            return snapshot
                .tracks()
                .iter()
                .filter_map(|track| track.source.file().map(Path::to_owned))
                .collect();
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{count} tracks"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn preparing_the_window_notices_what_changed_while_aeri_was_closed() {
    let directory = tempfile::tempdir().expect("a directory");
    let music = directory
        .path()
        .canonicalize()
        .expect("it resolves")
        .join("music");
    fs_err::create_dir(&music).expect("made");
    let running = Running::start(&directory, None);
    crate::testing::block_on(running.player.scan(music)).expect("scanned");
    let locations = running.locations.clone();
    drop(running);
    let added = audio(&directory, "music/added.flac");
    let added = added.canonicalize().expect("it resolves");
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let player = Player::with_fake_sink(sink, 7, &locations.database).expect("the player opens");

    let Ok(ready) = prepare(&locations, player, REGISTRY) else {
        panic!("the layout and the keys load");
    };

    assert_eq!(files_once(&ready.player, 1), [added]);
}
