use proptest::prelude::*;

use super::*;
use crate::player::{Player, PlayerConfig};
use aeri_core::{Codec, FieldName, Source, Track};
use aeri_script::Format;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn directory() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

fn read(path: &Path) -> String {
    fs_err::read_to_string(path).expect("the file reads")
}

#[test]
fn the_default_text_holds_the_defaults_in_full() {
    let table = parse(Path::new("config.toml"), &default_text())
        .expect("it parses")
        .fallbacks;

    assert_eq!(table, Fallbacks::defaults());
    assert!(default_text().contains("[fallbacks]\n"));
    assert!(default_text().contains("artist = [\"albumartist\", \"composer\", \"performer\"]\n"));
    assert!(default_text().contains("title = [\"filename\"]\n"));
    assert!(default_text().contains("\n[output]\n"));
}

#[test]
fn a_first_run_writes_the_defaults_and_the_language_uses_them() {
    let directory = directory();
    let path = directory.path().join("nested/aeri/config.toml");

    let table = load(&path).expect("the settings load").parsed.fallbacks;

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

    let table = load(&path).expect("the settings load").parsed.fallbacks;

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

    let table = load(&path).expect("the settings load").parsed.fallbacks;

    let mut expected = Fallbacks::default();
    expected.insert("artist", &["albumartist"]);
    assert_eq!(table, expected);
    assert_eq!(read(&path), edited);
}

/// What a player opened on a settings file holding `text` hands out; the file is left as it was.
fn fallbacks_of_a_player_over(text: &str) -> Fallbacks {
    let directory = directory();
    let settings = directory.path().join("config.toml");
    fs_err::write(&settings, text).expect("the file is written");

    let player = Player::open(PlayerConfig::new(
        directory.path().join("library.db"),
        settings.clone(),
    ))
    .expect("the player opens");

    assert_eq!(read(&settings), text);
    player.fallbacks()
}

#[test]
fn a_file_without_a_fallbacks_section_gives_the_default_fallbacks() {
    for text in ["", "# nothing\n"] {
        assert_eq!(
            fallbacks_of_a_player_over(text),
            Fallbacks::defaults(),
            "{text:?}"
        );
    }
}

#[test]
fn an_empty_fallbacks_section_switches_them_all_off() {
    assert_eq!(
        fallbacks_of_a_player_over("[fallbacks]\n"),
        Fallbacks::default()
    );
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
        ("[playback]\nfade_ms = 151\n", 2),
        ("[playback]\n\nfade_ms = -1\n", 3),
        ("[playback]\nfade_ms = \"short\"\n", 2),
        ("[playback]\nfade_ms = 0\nfade = 1\n", 3),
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
fn an_empty_name_is_refused_with_its_line() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    for (text, line) in [
        ("[fallbacks]\n\"\" = [\"a\"]\n", 2),
        ("[fallbacks]\ntitle = [\"a\"]\nartist = [\"\"]\n", 3),
        ("[fallbacks]\nartist = [\n  \"a\",\n  \"\",\n]\n", 4),
    ] {
        fs_err::write(&path, text).expect("the file is written");

        let error = load(&path).expect_err("an empty name is no field");

        assert!(
            matches!(error, SettingsError::EmptyName { line: found, .. } if found == line),
            "{text:?}: {error:?}"
        );
        assert!(
            error
                .to_string()
                .starts_with(&format!("{}:{line}:", path.display())),
            "{error}"
        );
    }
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

        prop_assert_eq!(again.fallbacks, table);
    }

    #[test]
    fn no_text_makes_parsing_panic(text in "\\PC{0,60}") {
        let _ = parse(Path::new("config.toml"), &text);
    }
}

#[test]
fn opening_a_player_creates_the_settings_file_before_anything_else() {
    let directory = directory();
    let blocker = directory.path().join("blocker");
    fs_err::write(&blocker, "").expect("the file is written");
    let settings = directory.path().join("aeri/config.toml");

    let opened = Player::open(PlayerConfig::new(
        blocker.join("library.db"),
        settings.clone(),
    ));

    assert!(opened.is_err(), "no database can be in a file");
    assert_eq!(read(&settings), default_text());
}

#[test]
fn the_default_format_gives_the_path_the_feature_shows() {
    let mut track = Track::new(Source::File("/in/x.flac".into()));
    track.properties.codec = Some(Codec::Flac);
    track.tags = [
        ("ALBUMARTIST", "Nails"),
        ("DATE", "2024"),
        ("ALBUM", "Every Bridge Burning"),
        ("TRACKNUMBER", "1"),
        ("TOTALDISCS", "1"),
        ("DISCNUMBER", "1"),
        ("TITLE", "Imposing Will"),
    ]
    .into_iter()
    .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
    .collect();
    let written = parse(Path::new("config.toml"), &default_text()).expect("it parses");
    let absent = parse(Path::new("config.toml"), "").expect("it parses");

    for settings in [written, absent] {
        assert_eq!(
            settings.files.render_path(&track),
            Ok(PathBuf::from(
                "Nails/(2024) Every Bridge Burning [FLAC]/01 Imposing Will.flac"
            ))
        );
    }
}

#[test]
fn a_player_fades_for_as_long_as_the_playback_section_says() {
    let defaults = default_text();
    for (text, millis) in [
        ("", 120),
        ("[playback]\n", 120),
        ("[playback]\nfade_ms = 0\n", 0),
        ("[playback]\nfade_ms = 150\n", 150),
        (defaults.as_str(), 120),
    ] {
        let directory = directory();
        let settings = directory.path().join("config.toml");
        fs_err::write(&settings, text).expect("the file is written");

        let player = Player::open(PlayerConfig::new(
            directory.path().join("library.db"),
            settings,
        ))
        .expect("the player opens");

        assert_eq!(player.fade(), Duration::from_millis(millis), "{text:?}");
    }
    assert!(default_text().contains("[playback]\n"));
    assert!(default_text().contains("fade_ms = 120\n"));
}

#[test]
fn a_player_crossfades_for_as_long_as_the_playback_section_says_and_else_not_at_all() {
    let defaults = default_text();
    for (text, seconds) in [
        ("", 0),
        ("[playback]\nfade_ms = 120\n", 0),
        ("[playback]\ncrossfade_seconds = 0\n", 0),
        ("[playback]\ncrossfade_seconds = 12\n", 12),
        (defaults.as_str(), 0),
    ] {
        let directory = directory();
        let settings = directory.path().join("config.toml");
        fs_err::write(&settings, text).expect("the file is written");

        let player = Player::open(PlayerConfig::new(
            directory.path().join("library.db"),
            settings,
        ))
        .expect("the player opens");

        assert_eq!(player.crossfade(), Duration::from_secs(seconds), "{text:?}");
    }
    assert!(default_text().contains("crossfade_seconds = 0\n"));
}

#[test]
fn a_player_refuses_a_playback_section_it_cannot_follow() {
    for (text, line, why) in [
        (
            "[playback]\nfade_ms = 151\n",
            2,
            "`fade_ms` is 0 to 150, not 151",
        ),
        (
            "[playback]\nfade_ms = 0\ncrossfade_seconds = 13\n",
            3,
            "`crossfade_seconds` is 0 to 12, not 13",
        ),
        (
            "[playback]\nfade_ms = 0\nfade = 1\n",
            3,
            "unknown field `fade`",
        ),
    ] {
        let directory = directory();
        let settings = directory.path().join("config.toml");
        fs_err::write(&settings, text).expect("the file is written");

        let Err(error) = Player::open(PlayerConfig::new(
            directory.path().join("library.db"),
            settings.clone(),
        )) else {
            panic!("{text:?} opened a player");
        };

        let shown = std::error::Error::source(&error)
            .map_or_else(|| error.to_string(), ToString::to_string);
        assert!(
            shown.starts_with(&format!("{}:{line}: {why}", settings.display())),
            "{shown}"
        );
    }
}

#[test]
fn a_format_of_the_files_section_is_the_one_used() {
    let settings =
        parse(Path::new("config.toml"), "[files]\nformat = 'x/{title}'\n").expect("it parses");

    assert_eq!(
        settings.files,
        Format::parse("x/{title}", &Fallbacks::defaults()).expect("a format")
    );
}

#[test]
fn a_player_gives_the_files_format_as_the_settings_write_it() {
    for (text, written) in [
        ("[files]\nformat = 'x/{artist}'\n", "x/{artist}"),
        ("", DEFAULT_FILES_FORMAT),
    ] {
        let directory = directory();
        let settings = directory.path().join("config.toml");
        fs_err::write(&settings, text).expect("the file is written");

        let player = Player::open(PlayerConfig::new(
            directory.path().join("library.db"),
            settings,
        ))
        .expect("the player opens");

        assert_eq!(player.files_format_text(), written);
        assert_eq!(
            Format::parse(&player.files_format_text(), &player.fallbacks()),
            Ok(player.files_format())
        );
    }
}

#[test]
fn a_files_section_that_is_not_one_names_its_line() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    for (text, line, why) in [
        ("[files]\nformat = '{title'\n", 2, "never closed"),
        ("[files]\n", 1, "format"),
        ("[files]\nformat = 'a'\nother = 1\n", 3, "other"),
    ] {
        fs_err::write(&path, text).expect("the file is written");

        let shown = load(&path).expect_err("not settings").to_string();

        assert!(
            shown.starts_with(&format!("{}:{line}:", path.display())),
            "{shown}"
        );
        assert!(shown.contains(why), "{shown}");
    }
}

#[test]
fn the_default_settings_are_what_a_new_file_holds() {
    let parsed = parse(Path::new("config.toml"), &default_text()).expect("valid");

    assert_eq!(parsed.values, Settings::default());
}

#[test]
fn a_convert_section_is_the_whole_truth_and_a_missing_one_is_the_default() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let parsed = |text: &str| parse(&path, text).expect("it parses").values.convert;

    let missing = parsed("");
    let written = parsed(
        "[convert]\nprofile = \"small\"\n[convert.profiles.small]\nextension = \"MP3\"\n\
         command = [\"lame\", \"{in}\", \"{out}\"]\n",
    );

    assert_eq!(missing, ConvertSettings::default());
    assert_eq!(parsed(&default_text()), ConvertSettings::default());
    let default = missing.converter(None).expect("the default profile");
    assert_eq!((default.program(), default.extension()), ("ffmpeg", "mp3"));
    assert!(default_text().contains("[convert.profiles.mp3]\n"));
    assert_eq!(missing.default_profile(), "mp3");
    assert_eq!(written.default_profile(), "small");
    assert_eq!(written.profiles().collect::<Vec<_>>(), ["small"]);
    assert_eq!(written.converter(Some("mp3")), None);
    let small = written.converter(None).expect("the default profile");
    assert_eq!((small.program(), small.extension()), ("lame", "MP3"));
}

#[test]
fn a_bad_convert_section_is_an_error_with_its_line() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let profile = |extension: &str, command: &str| {
        format!(
            "[convert]\nprofile = \"mp3\"\n[convert.profiles.mp3]\nextension = {extension}\n\
             command = {command}\n"
        )
    };
    let good = r#"["enc", "{in}", "{out}"]"#;

    for (text, line, why) in [
        (profile("\"opus\"", good), 4, "is not an extension"),
        (profile("\"mp3\"", "[]"), 5, "the program to run"),
        (profile("\"mp3\"", r#"["enc", "{out}"]"#), 5, "`{in}`"),
        (profile("\"mp3\"", "\"enc {in} {out}\""), 5, "expected"),
        (
            profile("\"mp3\"", good).replace("profile = \"mp3\"", "profile = \"ogg\""),
            2,
            "no profile \"ogg\"",
        ),
        (
            format!("{}shell = true\n", profile("\"mp3\"", good)),
            6,
            "shell",
        ),
        ("[convert]\nprofile = \"mp3\"\n".to_owned(), 1, "profiles"),
    ] {
        let error = parse(&path, &text).expect_err(why).to_string();

        assert!(
            error.contains(&format!("config.toml:{line}: ")),
            "{text}: {error}"
        );
        assert!(error.contains(why), "{text}: {error}");
    }
}

#[test]
fn the_device_the_default_text_shows_is_read_once_its_comment_mark_is_taken_off() {
    let text = default_text().replace("# device = {", "device = {");

    let parsed = parse(Path::new("config.toml"), &text).expect("it parses");

    assert_eq!(
        parsed.values.output_device.map(|device| device.id),
        Some(DeviceId::new("..."))
    );
}
