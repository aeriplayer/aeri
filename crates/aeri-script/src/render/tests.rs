use std::ffi::OsStr;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{Channels, Codec, FieldName, Plays, SampleRate, Source, Track};
use jiff::civil::datetime;
use jiff::tz::TimeZone;
use proptest::prelude::*;

use super::*;
use crate::fallbacks::Fallbacks;

const SONG: &str = "/music/Artist/Album/01 Song.FLAC";

fn track(tags: &[(&str, &str)]) -> Track {
    let mut track = Track::new(Source::File(PathBuf::from(SONG)));
    track.tags = tags
        .iter()
        .map(|(name, value)| (FieldName::from(*name), Arc::<str>::from(*value)))
        .collect();
    track
}

fn at(path: &str) -> Track {
    Track::new(Source::File(PathBuf::from(path)))
}

fn render(format: &str, track: &Track) -> String {
    Format::parse(format, &Fallbacks::default())
        .expect("the format parses")
        .render(track)
}

fn with_length(duration: Duration) -> Track {
    let mut track = at(SONG);
    track.properties.duration = Some(duration);
    track
}

#[test]
fn the_play_count_is_a_property_that_hides_a_tag_of_the_same_name() {
    let mut tagged = track(&[("PLAY_COUNT", "99")]);
    let format = "{play_count}|{raw(play_count)}";
    assert_eq!(render(format, &tagged), "0|99");

    tagged.plays = Some(plays(12));
    assert_eq!(render(format, &tagged), "12|99");
}

/// `count` plays, the latest at 14:03:05 on December 22, 2026.
fn plays(count: u64) -> Plays {
    Plays {
        count: count.try_into().expect("at least one"),
        last: datetime(2026, 12, 22, 14, 3, 5, 700_000_000)
            .to_zoned_datetime(TimeZone::UTC)
            .expect("a time"),
    }
}

#[test]
fn the_last_play_is_a_property_that_hides_a_tag_of_the_same_name() {
    let mut tagged = track(&[("LAST_PLAYED", "1999")]);
    let format = "{last_played}|{raw(last_played)}";
    assert_eq!(render(format, &tagged), "|1999");

    tagged.plays = Some(plays(1));
    assert_eq!(render(format, &tagged), "2026-12-22 14:03:05|1999");
    assert_eq!(
        render(
            "{year(last_played)} {month(last_played)} {day(last_played)}",
            &tagged
        ),
        "2026 12 22"
    );
}

#[test]
fn text_renders_as_itself() {
    assert_eq!(render("a — b é", &track(&[])), "a — b é");
    assert_eq!(render("", &track(&[])), "");
    assert_eq!(render(r"\{x\} \[y\] \\", &track(&[])), r"{x} [y] \");
}

#[test]
fn a_backslash_writes_a_literal_delimiter_inside_and_outside_sections() {
    let tagged = track(&[("COUNTRY", "US"), ("MEDIA", "FLAC")]);

    assert_eq!(render(r"[ \[{country}\]]", &tagged), " [US]");
    assert_eq!(render(r"[ \[{country}\]]", &track(&[])), "");
    assert_eq!(render(r"\[{media}\]", &tagged), "[FLAC]");
    assert_eq!(render(r"[\{{media}\} \\]", &tagged), r"{FLAC} \");
}

#[test]
fn a_present_field_renders_its_value_and_a_missing_one_nothing() {
    let tagged = track(&[("TITLE", "Song"), ("ARTIST", "Band")]);

    assert_eq!(render("{artist} — {title}", &tagged), "Band — Song");
    assert_eq!(render("{album}|{artist}|{album}", &tagged), "|Band|");
}

#[test]
fn a_field_name_ignores_case() {
    assert_eq!(
        render("{Title}{TITLE}{title}", &track(&[("title", "x")])),
        "xxx"
    );
}

#[test]
fn several_values_are_joined_with_a_comma_and_a_space() {
    let tagged = track(&[("ARTIST", "A"), ("ARTIST", "B"), ("ARTIST", "C")]);

    assert_eq!(render("{artist}", &tagged), "A, B, C");
}

#[test]
fn a_quoted_name_reads_its_tag() {
    let tagged = track(&[("MUSICBRAINZ ALBUM ID", "abc-123")]);

    assert_eq!(render("{`musicbrainz album id`}", &tagged), "abc-123");
}

#[test]
fn strings_and_numbers_render_as_written() {
    assert_eq!(render(r#"{"a \"b\" \\ é"}"#, &at(SONG)), r#"a "b" \ é"#);
    assert_eq!(render("{42} {-7} {007}", &at(SONG)), "42 -7 7");
}

#[test]
fn the_path_properties_read_the_file_name() {
    let song = at(SONG);

    assert_eq!(render("{path}", &song), SONG);
    assert_eq!(render("{filename}", &song), "01 Song");
    assert_eq!(render("{ext}", &song), "flac");
    assert_eq!(render("{directory}", &song), "Album");
}

#[test]
fn a_path_that_is_not_utf8_is_shown_with_replacement_characters() {
    let track = Track::new(Source::File(PathBuf::from(OsStr::from_bytes(
        b"/m/a\xe9b.flac",
    ))));

    assert_eq!(render("{filename}", &track), "a\u{fffd}b");
    assert_eq!(render("{path}", &track), "/m/a\u{fffd}b.flac");
}

#[test]
fn a_path_property_is_missing_when_the_path_lacks_it() {
    assert_eq!(render("[{ext}]x", &at("/music/README")), "x");
    assert_eq!(render("[{directory}]x", &at("song.flac")), "x");
    assert_eq!(render("[{directory}]x", &at("/song.flac")), "x");
    assert_eq!(render("[{filename}]x", &at("/")), "x");
    assert_eq!(render("{ext}", &at("/music/a.tar.GZ")), "gz");
}

#[test]
fn a_length_is_minutes_and_seconds_and_hours_from_an_hour_up() {
    let cases = [
        (0, "0:00"),
        (5_000, "0:05"),
        (59_499, "0:59"),
        (59_500, "1:00"),
        (61_000, "1:01"),
        (3_599_400, "59:59"),
        (3_599_500, "1:00:00"),
        (3_600_000, "1:00:00"),
        (3_725_000, "1:02:05"),
        (36_000_000, "10:00:00"),
    ];

    for (millis, expected) in cases {
        let track = with_length(Duration::from_millis(millis));
        assert_eq!(render("{length}", &track), expected, "{millis} ms");
    }
}

#[test]
fn a_length_in_seconds_rounds_the_same_way() {
    assert_eq!(
        render(
            "{length_seconds}",
            &with_length(Duration::from_millis(59_499))
        ),
        "59"
    );
    assert_eq!(
        render(
            "{length_seconds}",
            &with_length(Duration::from_millis(59_500))
        ),
        "60"
    );
    assert_eq!(
        render("{length_seconds}", &with_length(Duration::MAX)),
        i64::MAX.to_string()
    );
}

#[test]
fn the_stream_properties_render_as_numbers_and_a_codec_name() {
    let mut track = at(SONG);
    track.properties.sample_rate = SampleRate::new(44_100);
    track.properties.channels = Channels::new(2);
    track.properties.bit_depth = NonZeroU8::new(16);
    track.properties.bitrate_kbps = NonZeroU32::new(320);
    track.properties.codec = Some(Codec::Flac);

    assert_eq!(
        render(
            "{samplerate} {channels} {bitdepth} {bitrate} {codec}",
            &track
        ),
        "44100 2 16 320 FLAC"
    );
    track.properties.codec = Some(Codec::Mp3);
    assert_eq!(render("{codec}", &track), "MP3");
}

#[test]
fn a_property_the_stream_does_not_state_is_missing() {
    let track = at(SONG);

    assert_eq!(
        render(
            "[{length}][{length_seconds}][{samplerate}][{channels}][{bitdepth}][{bitrate}][{codec}]x",
            &track
        ),
        "x"
    );
}

#[test]
fn a_property_wins_over_a_tag_of_the_same_name() {
    let mut track = track(&[("BITRATE", "tag")]);
    track.properties.bitrate_kbps = NonZeroU32::new(128);

    assert_eq!(render("{bitrate}", &track), "128");
    assert_eq!(render("{`bitrate`}", &track), "128");
}

#[test]
fn an_alternative_is_the_first_present_term() {
    let only_album = track(&[("ALBUM", "Record")]);

    assert_eq!(
        render("{title ?? album ?? \"none\"}", &only_album),
        "Record"
    );
    assert_eq!(render("{title ?? artist ?? \"none\"}", &only_album), "none");
    assert_eq!(render("{title ?? artist}", &only_album), "");
    assert_eq!(render("{title ?? filename}", &only_album), "01 Song");
}

#[test]
fn a_section_shows_when_every_expression_in_it_is_present() {
    let both = track(&[("ARTIST", "Band"), ("TITLE", "Song")]);
    let one = track(&[("TITLE", "Song")]);

    assert_eq!(render("[{artist} — ]{title}", &both), "Band — Song");
    assert_eq!(render("[{artist} — ]{title}", &one), "Song");
    assert_eq!(render("[{artist} — {album} — ]{title}", &both), "Song");
}

#[test]
fn a_section_with_an_alternative_shows_when_either_side_is() {
    let tagged = track(&[("ALBUM", "Record")]);

    assert_eq!(render("[{title ?? album}!]", &tagged), "Record!");
    assert_eq!(render("[{title ?? artist}!]", &tagged), "");
    assert_eq!(render("[{title ?? \"\"}!]", &tagged), "!");
}

#[test]
fn a_string_or_a_number_always_shows_its_section() {
    let nothing = track(&[]);

    assert_eq!(render("[<{\"x\"}>][<{1}>]", &nothing), "<x><1>");
}

#[test]
fn a_hidden_nested_section_does_not_hide_the_one_around_it() {
    let tagged = track(&[("ALBUM", "Record")]);

    assert_eq!(render("[{album}[ ({date})]]", &tagged), "Record");
    assert_eq!(
        render(
            "[{album}[ ({date})]]",
            &track(&[("ALBUM", "R"), ("DATE", "1999")])
        ),
        "R (1999)"
    );
}

#[test]
fn a_hidden_section_hides_the_sections_inside_it() {
    let tagged = track(&[("DATE", "1999")]);

    assert_eq!(render("[{album}[ ({date})]]x", &tagged), "x");
}

#[test]
fn a_nested_section_shows_without_the_outer_needing_its_fields() {
    let tagged = track(&[("ALBUM", "R")]);

    assert_eq!(render("[{album}[<{date}>]|{album}]", &tagged), "R|R");
}

#[test]
fn rendering_appends_to_the_buffer_it_is_given() {
    let format: Format =
        Format::parse("[{title}]!", &Fallbacks::default()).expect("the format parses");
    let tagged = track(&[("TITLE", "Song")]);
    let mut out = String::from("row: ");

    format.render_into(&tagged, &mut out);
    format.render_into(&tagged, &mut out);

    assert_eq!(out, "row: Song!Song!");
}

#[test]
fn text_inside_a_hidden_section_is_dropped_with_it() {
    assert_eq!(render("a[b{missing}c]d", &track(&[])), "ad");
}

fn maybe(value: Option<&str>) -> Vec<(&'static str, String)> {
    value
        .map(|text| ("A", text.to_owned()))
        .into_iter()
        .collect()
}

/// `format` with each value it inserts between `<` and `>`.
fn marked(format: &str, track: &Track) -> String {
    Format::parse(format, &Fallbacks::default())
        .expect("the format parses")
        .render_with(track, |value| format!("<{value}>"))
}

#[test]
fn render_with_changes_each_value_and_leaves_the_text_and_the_sections() {
    let song = track(&[("A", "x"), ("B", "y"), ("B", "z")]);

    assert_eq!(
        marked("{a}\t[({b}) ][{missing}!]{missing}.", &song),
        "<x>\t(<y, z>) ."
    );
}

#[test]
fn render_with_changes_what_a_function_gives_and_not_what_it_reads() {
    let song = track(&[("A", "\tab")]);

    assert_eq!(
        marked("{len(a)} {left(a, 2)} {upper(trim(a))}", &song),
        "<3> <\ta> <AB>"
    );
}

proptest! {
    #[test]
    fn an_alternative_renders_the_first_value_present(
        a in prop::option::of("[a-z]{1,4}"),
        b in prop::option::of("[a-z]{1,4}"),
    ) {
        let mut tags = maybe(a.as_deref());
        if let Some(b) = &b {
            tags.push(("B", b.clone()));
        }
        let pairs: Vec<(&str, &str)> = tags.iter().map(|(n, v)| (*n, v.as_str())).collect();

        let expected = a.or(b).unwrap_or_else(|| "none".to_owned());

        prop_assert_eq!(render("{a ?? b ?? \"none\"}", &track(&pairs)), expected);
    }

    #[test]
    fn a_section_renders_as_its_contents_or_as_nothing(a in prop::option::of("[a-z]{1,4}")) {
        let tags = maybe(a.as_deref());
        let pairs: Vec<(&str, &str)> = tags.iter().map(|(n, v)| (*n, v.as_str())).collect();

        let expected = a.map_or_default(|a| format!("x{a}y"));

        prop_assert_eq!(render("[x{ a }y]", &track(&pairs)), expected);
    }

    #[test]
    fn text_without_delimiters_renders_as_itself(text in "[^{}\\[\\]\\\\]{0,48}") {
        prop_assert_eq!(render(&text, &track(&[])), text);
    }

    #[test]
    fn rendering_is_unchanged_by_printing_and_parsing_the_format_again(
        pieces in prop::collection::vec(
            prop::sample::select(vec![
                "a", " ", "é", r"\{", r"\}", r"\[", r"\]", r"\\", "{a}", "{b}", "{a ?? b}", "{\"s\"}", "{7}",
                "{length}", "{ext}", "[{a}]", "[x{b}y[{a}]]", "{`é`}", "{missing ?? a}",
            ]),
            0..12,
        ),
        a in prop::option::of("[a-zé]{1,4}"),
        b in prop::option::of("[a-z]{1,4}"),
    ) {
        let mut tags = maybe(a.as_deref());
        if let Some(b) = &b {
            tags.push(("B", b.clone()));
        }
        let pairs: Vec<(&str, &str)> = tags.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let source = pieces.concat();
        if let Ok(format) = Format::parse(&source, &Fallbacks::default()) {
            let again: Format = Format::parse(&format.to_string(), &Fallbacks::default()).expect("the canonical text parses");

            let song = track(&pairs);

            prop_assert_eq!(format.render(&song), again.render(&song));
        }
    }
}
