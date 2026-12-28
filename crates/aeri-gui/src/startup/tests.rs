use std::io;
use std::path::PathBuf;

use aeri_layout::DEFAULT_LAYOUT;
use aeri_player::{ConfigEditError, LibraryError};
use aeri_script::Fallbacks;

use super::*;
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

    let loaded = read_layout(&path, REGISTRY, &Fallbacks::defaults()).expect("the default loads");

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

    let loaded = read_layout(&path, REGISTRY, &Fallbacks::defaults()).expect("it loads");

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

    let Err(failure) = prepare(&locations, REGISTRY) else {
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
