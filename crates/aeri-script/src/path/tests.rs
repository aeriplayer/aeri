use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use aeri_core::{Codec, FieldName, Source, Track, nfc};
use proptest::prelude::*;

use super::*;
use crate::fallbacks::Fallbacks;

fn track(file: &str, tags: &[(&str, &str)]) -> Track {
    let mut track = Track::new(Source::File(PathBuf::from(file)));
    track.tags = tags
        .iter()
        .map(|(name, value)| (FieldName::from(*name), Arc::<str>::from(*value)))
        .collect();
    track
}

fn format(source: &str) -> Format {
    Format::parse(source, &Fallbacks::default()).expect("the format parses")
}

fn path(source: &str, tags: &[(&str, &str)]) -> Result<PathBuf, EmptyName> {
    format(source).render_path(&track("/in/a.flac", tags))
}

#[test]
fn a_slash_typed_in_the_format_makes_a_folder_and_the_extension_is_kept() {
    let found = path(
        "{artist}/[{date} ]{title}",
        &[("ARTIST", "A"), ("TITLE", "T")],
    );

    assert_eq!(found, Ok(PathBuf::from("A/T.flac")));
}

#[test]
fn a_slash_from_a_tag_or_from_braces_makes_no_folder() {
    let found = path(r#"{artist}{"/"}x"#, &[("ARTIST", "AC/DC")]);

    assert_eq!(found, Ok(PathBuf::from("AC_DC_x.flac")));
}

#[test]
fn a_slash_in_a_hidden_section_makes_no_folder() {
    assert_eq!(
        path("[{genre}/]{title}", &[("TITLE", "T")]),
        Ok(PathBuf::from("T.flac"))
    );
}

#[test]
fn what_a_disk_refuses_becomes_an_underscore() {
    for (name, safe) in [
        ("What's Going On?", "What's Going On_"),
        (r#"a\b:c*d?e"f<g>h|i"#, "a_b_c_d_e_f_g_h_i"),
        ("a\0b\nc\u{7f}d\u{9b}", "a_b_c_d_"),
        (".hidden", "_hidden"),
        ("...And Justice", "_..And Justice"),
        ("CON", "_"),
        ("con", "_"),
        ("Com7", "_"),
        ("LPT\u{b9}", "_"),
        ("NUL.live", "_.live"),
        ("AUX .x", "_.x"),
        ("CONCERT", "CONCERT"),
        ("COM10", "COM10"),
    ] {
        let found = path("{title}/x", &[("TITLE", name)]).expect("a folder");

        assert_eq!(found, Path::new(safe).join("x.flac"), "{name:?}");
    }
}

#[test]
fn a_folder_cannot_end_in_a_dot_or_a_space_but_a_file_has_its_extension_after_it() {
    let found = path("{album}/{title}", &[("ALBUM", "Etc."), ("TITLE", "Mr. T.")]);

    assert_eq!(found, Ok(PathBuf::from("Etc_/Mr. T..flac")));
    assert_eq!(
        path("{album}/x", &[("ALBUM", "a ")]),
        Ok(PathBuf::from("a_/x.flac"))
    );
    assert_eq!(
        format("{title}").render_file_name(&track("/in/noext", &[("TITLE", "Etc.")])),
        Ok(OsString::from("Etc_"))
    );
}

#[test]
fn dots_typed_as_folders_cannot_leave_the_folder() {
    assert_eq!(path("../x", &[]), Ok(PathBuf::from("__/x.flac")));
}

#[test]
fn names_are_composed() {
    assert_eq!(
        path("{title}", &[("TITLE", "o\u{308}")]),
        Ok(PathBuf::from("\u{f6}.flac"))
    );
}

#[test]
fn a_long_name_is_cut_at_a_character_before_the_extension() {
    let long = "é".repeat(200);

    let found = path("{title}/{title}", &[("TITLE", &long)]).expect("names");

    let names: Vec<_> = found.iter().collect();
    assert_eq!(names[0], OsStr::new(&"é".repeat(127)));
    assert_eq!(
        names[1],
        OsString::from(format!("{}.flac", "é".repeat(125)))
    );
}

#[test]
fn an_empty_folder_or_file_name_is_refused() {
    assert_eq!(
        path("{artist}/{title}", &[("TITLE", "T")]),
        Err(EmptyName::Folder)
    );
    assert_eq!(path("/{title}", &[("TITLE", "T")]), Err(EmptyName::Folder));
    assert_eq!(
        path("{title}//x", &[("TITLE", "T")]),
        Err(EmptyName::Folder)
    );
    assert_eq!(
        path("{artist}/{title}", &[("ARTIST", "A")]),
        Err(EmptyName::File)
    );
}

#[test]
fn a_file_name_needs_no_folders() {
    let found = format("{artist}/{title}").render_file_name(&track("/in/a.mp3", &[("TITLE", "T")]));

    assert_eq!(found, Ok(OsString::from("T.mp3")));
}

/// Text that is often hostile to a file name, and sometimes very long.
fn hostile() -> impl Strategy<Value = String> {
    let special = prop::sample::select(vec![
        "/", "\\", ":", "*", "?", "\"", "<", ">", "|", ".", "..", " ", "\0", "\n", "CON", "nul",
        "é", "e\u{301}", "\u{338}", "漢",
    ]);
    let piece = prop_oneof![
        special.prop_map(str::to_owned),
        any::<char>().prop_map(String::from),
        "[a-z]{60,90}",
    ];
    prop::collection::vec(piece, 0..8).prop_map(|pieces| pieces.concat())
}

fn assert_safe(name: &OsStr) {
    let name = name.to_str().expect("UTF-8");
    assert!(!name.is_empty(), "an empty name");
    assert!(name.len() <= 255, "{} bytes", name.len());
    assert!(!name.starts_with('.'), "{name:?}");
    assert!(!name.ends_with(['.', ' ']), "{name:?}");
    assert!(
        !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']),
        "{name:?}"
    );
    assert!(!name.chars().any(char::is_control), "{name:?}");
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    assert!(
        !["CON", "NUL"]
            .iter()
            .any(|taken| stem.eq_ignore_ascii_case(taken)),
        "{name:?}"
    );
    assert_eq!(nfc(name), name);
}

proptest! {
    #[test]
    fn a_path_stays_in_its_folder_and_every_name_is_safe(
        band in hostile(),
        song in hostile(),
        extension in prop::sample::select(vec!["flac", "mp3", "FLAC"]),
    ) {
        let mut track = track(&format!("/in/a.{extension}"), &[("ARTIST", &band), ("TITLE", &song)]);
        track.properties.codec = Some(Codec::Flac);

        if let Ok(found) = format("{artist}/{artist} - {title}/{title}").render_path(&track) {
            prop_assert_eq!(found.components().count(), 3, "{:?}", &found);
            for component in found.components() {
                prop_assert!(matches!(component, Component::Normal(_)), "{:?}", &found);
                assert_safe(component.as_os_str());
            }
            prop_assert_eq!(found.extension(), Some(OsStr::new(extension)));
        }
    }

    #[test]
    fn cleaning_a_clean_name_changes_nothing(song in hostile()) {
        let once = path("{title}/{title}", &[("TITLE", &song)]);

        if let Ok(once) = once {
            let folder = once.iter().next().and_then(OsStr::to_str).expect("a folder");
            let file = once.file_stem().and_then(OsStr::to_str).expect("a file");

            let folder_again = path("{title}/x", &[("TITLE", folder)]).expect("a folder");
            let file_again = format("{title}").render_file_name(&track("/in/a.flac", &[("TITLE", file)]));

            prop_assert_eq!(folder_again.iter().next(), Some(OsStr::new(folder)));
            prop_assert_eq!(file_again, Ok(once.file_name().expect("a file").to_owned()));
        }
    }
}

#[test]
fn an_extension_that_is_not_text_is_kept_as_it_is() {
    let file = PathBuf::from(OsString::from_vec(b"/in/a.\xff".to_vec()));
    let mut track = track("/in/x", &[("TITLE", "T")]);
    track.source = Source::File(file);

    let found = format("{title}").render_file_name(&track).expect("a name");

    assert_eq!(found.as_bytes(), b"T.\xff");
}
