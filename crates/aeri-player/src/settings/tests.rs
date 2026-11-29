use proptest::prelude::*;

use super::*;
use aeri_script::Format;

fn directory() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

fn read(path: &Path) -> String {
    fs_err::read_to_string(path).expect("the file reads")
}

#[test]
fn the_default_text_holds_the_defaults_in_full() {
    let table = parse(Path::new("config.toml"), &default_text()).expect("it parses");

    assert_eq!(table, Fallbacks::defaults());
    assert!(default_text().contains("[fallbacks]\n"));
    assert!(default_text().contains("artist = [\"albumartist\", \"composer\", \"performer\"]\n"));
    assert!(default_text().contains("title = [\"filename\"]\n"));
}

#[test]
fn a_first_run_writes_the_defaults_and_the_language_uses_them() {
    let directory = directory();
    let path = directory.path().join("nested/aeri/config.toml");

    let table = load(&path).expect("the settings load");

    assert_eq!(table, Fallbacks::defaults());
    assert_eq!(read(&path), default_text());
    let format = Format::parse("<{artist}>", &table).expect("the format parses");
    assert_eq!(
        format.to_string(),
        "<{raw(ARTIST) ?? raw(ALBUMARTIST) ?? raw(COMPOSER) ?? raw(PERFORMER)}>"
    );
}

#[test]
fn an_edited_file_is_what_the_language_uses() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    fs_err::write(
        &path,
        "[fallbacks]\nartist = [\"composer\"]\ngenre = [\"style\", \"filename\"]\n\"my field\" = [\"other\"]\n",
    )
    .expect("the file is written");

    let table = load(&path).expect("the settings load");

    let mut expected = Fallbacks::default();
    expected.insert("artist", &["composer"]);
    expected.insert("genre", &["style", "filename"]);
    expected.insert("my field", &["other"]);
    assert_eq!(table, expected);
}

#[test]
fn a_deleted_entry_stays_deleted_and_the_file_is_not_written_again() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let edited = "[fallbacks]\nartist = [\"albumartist\"]\n";
    fs_err::write(&path, edited).expect("the file is written");

    let table = load(&path).expect("the settings load");

    let mut expected = Fallbacks::default();
    expected.insert("artist", &["albumartist"]);
    assert_eq!(table, expected);
    assert_eq!(read(&path), edited);
}

#[test]
fn an_empty_file_or_one_without_fallbacks_switches_them_all_off() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    for text in ["", "# nothing\n", "[fallbacks]\n"] {
        fs_err::write(&path, text).expect("the file is written");

        assert_eq!(
            load(&path).expect("the settings load"),
            Fallbacks::default(),
            "{text:?}"
        );
        assert_eq!(read(&path), text);
    }
}

#[test]
fn a_file_that_cannot_be_read_names_its_path() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    fs_err::create_dir(&path).expect("a directory in its place");

    let error = load(&path).expect_err("a directory is not settings");

    assert!(matches!(error, SettingsError::Read { .. }), "{error:?}");
    assert!(
        error.to_string().contains(&path.display().to_string()),
        "{error}"
    );
}

#[test]
fn a_parent_that_is_a_file_cannot_hold_the_settings() {
    let directory = directory();
    let blocker = directory.path().join("blocker");
    fs_err::write(&blocker, "").expect("the file is written");

    let error = load(&blocker.join("config.toml")).expect_err("nothing can be read there");

    assert!(matches!(error, SettingsError::Read { .. }), "{error:?}");
    assert!(error.to_string().contains("config.toml"), "{error}");
}

#[test]
fn defaults_that_cannot_be_written_are_an_error_naming_the_path() {
    let directory = directory();
    let dangling = directory.path().join("dangling");
    std::os::unix::fs::symlink(directory.path().join("nowhere"), &dangling)
        .expect("a symbolic link");
    let path = dangling.join("config.toml");

    let error = load(&path).expect_err("the directory cannot be made");

    assert!(matches!(error, SettingsError::Create { .. }), "{error:?}");
    assert!(error.to_string().contains("config.toml"), "{error}");
}

#[test]
fn a_file_that_is_not_settings_names_its_path_and_line() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let cases = [
        ("[fallbacks]\nartist = [\"a\"\n", 2),
        ("[fallbacks]\n\nartist = \"composer\"\n", 3),
        ("[fallbacks]\nartist = [1]\n", 2),
        ("[fallback]\nartist = [\"a\"]\n", 1),
        ("[fallbacks]\nartist = [\"a\"]\n\nunknown = 1\n", 4),
        ("not toml at all", 1),
    ];

    for (text, line) in cases {
        fs_err::write(&path, text).expect("the file is written");

        let error = load(&path).expect_err("the file is not settings");

        let shown = error.to_string();
        assert!(
            matches!(error, SettingsError::Parse { line: found, .. } if found == line),
            "{text:?}: {shown}"
        );
        assert!(
            shown.starts_with(&format!("{}:{line}:", path.display())),
            "{shown}"
        );
        assert!(
            shown.contains("delete it to get the defaults back"),
            "{shown}"
        );
        assert_eq!(read(&path), text);
    }
}

#[test]
fn an_empty_name_is_refused() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    for text in [
        "[fallbacks]\n\"\" = [\"a\"]\n",
        "[fallbacks]\nartist = [\"\"]\n",
    ] {
        fs_err::write(&path, text).expect("the file is written");

        let error = load(&path).expect_err("an empty name is no field");

        assert!(
            matches!(error, SettingsError::EmptyName { .. }),
            "{text:?}: {error:?}"
        );
        assert!(
            error.to_string().starts_with(&path.display().to_string()),
            "{error}"
        );
    }
}

#[test]
fn a_file_created_between_the_check_and_the_write_is_left_as_it_is() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let theirs = "[fallbacks]\ngenre = [\"style\"]\n";

    let table = load_after(&path, || {
        fs_err::write(&path, theirs).expect("the file is written");
    })
    .expect("the settings load");

    let mut expected = Fallbacks::default();
    expected.insert("genre", &["style"]);
    assert_eq!(table, expected);
    assert_eq!(read(&path), theirs);
}

#[test]
fn creating_the_defaults_never_replaces_a_file() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    fs_err::write(&path, "mine").expect("the file is written");

    create_defaults(&path).expect("an existing file is not an error");

    assert_eq!(read(&path), "mine");
}

#[test]
fn a_path_with_no_directory_part_is_created_where_it_is() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    create_defaults(&path).expect("it is created");
    assert_eq!(read(&path), default_text());
    assert!(create_defaults(Path::new("")).is_err());
}

#[test]
fn keys_are_bare_when_they_can_be_and_quoted_otherwise() {
    assert_eq!(key("artist"), "artist");
    assert_eq!(key("album_artist-2"), "album_artist-2");
    assert_eq!(key("my field"), "\"my field\"");
    assert_eq!(key(""), "\"\"");
    assert_eq!(key("é"), "\"é\"");
    assert_eq!(
        quoted("a\"b\\c\nd\te\r\u{1}"),
        "\"a\\\"b\\\\c\\nd\\te\\r\\u0001\""
    );
}

fn names() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "a",
        "b",
        "my field",
        "é",
        "q\"uote",
        "back\\slash",
        "tab\t",
        "new\nline",
        "x-y_z",
        "Dødheimsgard",
        "filename",
        "length",
    ])
}

proptest! {
    #[test]
    fn a_table_written_out_is_read_back(
        entry in prop::collection::vec((names(), prop::collection::vec(names(), 0..4)), 0..5),
    ) {
        let mut table = Fallbacks::default();
        for (name, chain) in &entry {
            table.insert(name, chain);
        }
        let text = format!("[fallbacks]\n{}", table_text(&table));

        let again = parse(Path::new("config.toml"), &text).expect("the written table parses");

        prop_assert_eq!(again, table);
    }

    #[test]
    fn no_text_makes_parsing_panic(text in "\\PC{0,60}") {
        let _ = parse(Path::new("config.toml"), &text);
    }
}
