use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use aeri_core::Codec;

use super::*;

fn fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "fixtures", name]
        .iter()
        .collect()
}

fn decode_fixture(name: &str) -> PathBuf {
    [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "aeri-decode",
        "tests",
        "fixtures",
        name,
    ]
    .iter()
    .collect()
}

fn read(name: &str) -> TrackRead {
    read_track(&fixture(name)).expect("the fixture is a track")
}

fn fields(read: &TrackRead) -> Vec<(String, Vec<String>)> {
    read.track
        .tags
        .iter()
        .map(|(field, values)| {
            (
                field.as_str().to_owned(),
                values.iter().map(|value| (**value).to_owned()).collect(),
            )
        })
        .collect()
}

/// The bitrate of a fixture holding 0.1 s of audio after `skipped` bytes of headers, worked out
/// from the file's size.
fn kbps_of_audio(name: &str, skipped: u64) -> u32 {
    let len = fs_err::metadata(fixture(name))
        .expect("the fixture exists")
        .len();
    u32::try_from(((len - skipped) * 80 + 500) / 1000).expect("a small number")
}

fn expected<const N: usize>(fields: [(&str, &[&str]); N]) -> Vec<(String, Vec<String>)> {
    let mut fields: Vec<_> = fields
        .into_iter()
        .map(|(name, values)| {
            (
                name.to_owned(),
                values.iter().map(|value| (*value).to_owned()).collect(),
            )
        })
        .collect();
    fields.sort();
    fields
}

#[test]
fn a_flac_without_tags_has_properties_and_no_tags() {
    let read = read("no-tags.flac");

    assert_eq!(fields(&read), expected([]));
    assert!(read.tags.is_empty());
    let properties = &read.track.properties;
    assert_eq!(properties.codec, Some(Codec::Flac));
    assert_eq!(properties.duration, Some(Duration::from_millis(100)));
    assert_eq!(properties.sample_rate.map(SampleRate::get), Some(44_100));
    assert_eq!(properties.channels.map(Channels::get), Some(2));
    assert_eq!(properties.bit_depth.map(NonZeroU8::get), Some(16));
    assert_eq!(
        properties.bitrate_kbps.map(NonZeroU32::get),
        Some(kbps_of_audio("no-tags.flac", 4 + 4 + 34))
    );
    assert_eq!(read.track.source, Source::File(fixture("no-tags.flac")));
}

#[test]
fn a_flac_bitrate_counts_the_bytes_after_all_of_its_metadata_blocks() {
    for (name, skipped) in [
        ("custom-field.flac", 166),
        ("flac-repeated-artist.flac", 235),
        ("invalid-utf8.flac", 120),
    ] {
        assert_eq!(
            read(name)
                .track
                .properties
                .bitrate_kbps
                .map(NonZeroU32::get),
            Some(kbps_of_audio(name, skipped)),
            "{name}"
        );
    }
}

#[test]
fn an_mp3_without_tags_has_properties_and_no_tags() {
    let read = read("no-tags.mp3");

    assert_eq!(fields(&read), expected([]));
    let properties = &read.track.properties;
    assert_eq!(properties.codec, Some(Codec::Mp3));
    assert_eq!(properties.duration, Some(Duration::from_millis(100)));
    assert_eq!(properties.sample_rate.map(SampleRate::get), Some(44_100));
    assert_eq!(properties.channels.map(Channels::get), Some(2));
    assert_eq!(properties.bit_depth, None);
    assert_eq!(
        properties.bitrate_kbps.map(NonZeroU32::get),
        Some(kbps_of_audio("no-tags.mp3", 0))
    );
}

#[test]
fn an_id3v1_tag_is_not_read_but_the_file_is_still_a_track() {
    let read = read("id3v1-only.mp3");

    assert_eq!(fields(&read), expected([]));
    assert_eq!(read.track.properties.codec, Some(Codec::Mp3));
    assert_eq!(
        read.track.properties.duration,
        Some(Duration::from_millis(100))
    );
}

#[test]
fn an_id3v23_tag_in_utf16_is_read_and_its_pairs_split() {
    let read = read("id3v23-utf16.mp3");

    assert_eq!(
        fields(&read),
        expected([
            ("TITLE", &["Café Ünïcode ♪"]),
            ("ARTIST", &["Björk"]),
            ("ALBUM", &["Médúlla"]),
            ("ALBUMARTIST", &["Björk"]),
            ("DATE", &["2004"]),
            ("TRACKNUMBER", &["3"]),
            ("TOTALTRACKS", &["12"]),
            ("DISCNUMBER", &["1"]),
            ("TOTALDISCS", &["2"]),
            ("GENRE", &["Electronic"]),
            ("REPLAYGAIN_TRACK_GAIN", &["-4.20 dB"]),
        ])
    );
}

#[test]
fn an_id3v24_tag_gives_several_values_and_names_what_lost_and_what_is_custom() {
    let read = read("id3v24-multi-artist.mp3");

    assert_eq!(
        fields(&read),
        expected([
            ("ARTIST", &["A", "B", "C"]),
            ("TITLE", &["Trio"]),
            ("ALBUM", &["Album"]),
            ("ALBUMARTIST", &["Various Artists"]),
            ("TXXX:ALBUMARTIST", &["Other Artists"]),
            ("DATE", &["2020-05-17"]),
            ("TRACKNUMBER", &["5"]),
            ("MOOD", &["calm"]),
            ("COMMENT", &["a plain comment"]),
            ("ITUNNORM", &["-7.1 dB"]),
        ])
    );
}

#[test]
fn an_id3v23_tags_date_frames_and_genre_references_read_as_id3v24_would_hold_them() {
    let read = read("id3v23-legacy.mp3");

    assert_eq!(
        fields(&read),
        expected([
            ("DATE", &["1999-04-03T12:30"]),
            ("GENRE", &["Rock", "Trance"]),
            ("TSOP", &["Sort Artist"]),
            ("TRDA", &["4th March"]),
            ("TSIZ", &["4096"]),
        ])
    );
    let date = read
        .tags
        .iter()
        .find(|entry| entry.field.as_str() == "DATE");
    assert_eq!(date.map(|entry| &*entry.source_key), Some("TYER"));
}

#[test]
fn an_id3v22_tags_frames_fill_the_same_fields_as_their_four_letter_successors() {
    let read = read("id3v22.mp3");

    assert_eq!(
        fields(&read),
        expected([
            ("ALBUM", &["Old Album"]),
            ("ALBUMARTIST", &["Old Band"]),
            ("ARTIST", &["Old Artist"]),
            ("COMMENT", &["an old comment"]),
            ("DATE", &["1999-04-03T12:30"]),
            ("DISCNUMBER", &["1"]),
            ("GENRE", &["Rock"]),
            ("MOOD", &["calm"]),
            ("TDOR", &["1980"]),
            ("TITLE", &["Old Title"]),
            ("TOTALDISCS", &["2"]),
            ("TOTALTRACKS", &["10"]),
            ("TRACKNUMBER", &["3"]),
            ("USLT", &["la la"]),
        ])
    );
    let title = read
        .tags
        .iter()
        .find(|entry| entry.field.as_str() == "TITLE");
    assert_eq!(title.map(|entry| &*entry.source_key), Some("TIT2"));
}

#[test]
fn a_three_letter_frame_id_takes_its_id3v23_name() {
    for (old, new) in [
        ("TYE", "TYER"),
        ("TDA", "TDAT"),
        ("TIM", "TIME"),
        ("TOR", "TORY"),
        ("TRD", "TRDA"),
        ("TSI", "TSIZ"),
        ("IPL", "IPLS"),
        ("EQU", "EQUA"),
        ("RVA", "RVAD"),
        ("TT2", "TIT2"),
        ("ZZZ", "ZZZ"),
        ("TYER", "TYER"),
    ] {
        assert_eq!(four_letter_id(old), new, "{old}");
    }
}

#[test]
fn each_value_of_a_genre_frame_is_resolved_on_its_own() {
    assert_eq!(
        fields(&read("id3v24-genres.mp3")),
        expected([("GENRE", &["Rock", "Eurodisco", "Synthwave"])])
    );
}

/// What the date rules leave of a tag holding `frames`: each key, the key it was spelled as, and
/// its value.
fn upgraded(frames: &[(&str, &str)]) -> Vec<(String, String, String)> {
    let mut raws: Vec<Raw> = frames
        .iter()
        .map(|(key, value)| Raw::spelled(key, value, Origin::of(key), 0))
        .collect();
    upgrade_dates(&mut raws);
    raws.into_iter()
        .map(|raw| (raw.key, raw.source, raw.value))
        .collect()
}

fn kept<const N: usize>(frames: [(&str, &str); N]) -> Vec<(String, String, String)> {
    frames
        .into_iter()
        .map(|(key, value)| (key.to_owned(), key.to_owned(), value.to_owned()))
        .collect()
}

#[test]
fn a_year_a_date_and_a_time_join_whatever_order_they_come_in() {
    assert_eq!(
        upgraded(&[("TIME", "2359"), ("TDAT", "3112"), ("TYER", "1999")]),
        kept([("TYER", "1999-12-31T23:59")])
    );
    assert_eq!(
        upgraded(&[("TYER", "1999"), ("TDAT", "0101"), ("TIME", "0000")]),
        kept([("TYER", "1999-01-01T00:00")])
    );
}

#[test]
fn a_year_and_a_date_join_without_a_time() {
    assert_eq!(
        upgraded(&[("TYER", "1999"), ("TDAT", "0304")]),
        kept([("TYER", "1999-04-03")])
    );
}

#[test]
fn a_time_that_is_no_time_is_left_beside_the_joined_date() {
    for time in ["2561", "2400", "1260", "12:30", "930", ""] {
        assert_eq!(
            upgraded(&[("TYER", "1999"), ("TDAT", "0304"), ("TIME", time)]),
            kept([("TYER", "1999-04-03"), ("TIME", time)]),
            "{time:?}"
        );
    }
}

#[test]
fn frames_that_do_not_make_a_date_are_left_as_they_are() {
    for date in [
        "9999", "0004", "3204", "0300", "0313", "34", "+304", "00304",
    ] {
        assert_eq!(
            upgraded(&[("TYER", "1999"), ("TDAT", date), ("TIME", "1230")]),
            kept([("TYER", "1999"), ("TDAT", date), ("TIME", "1230")]),
            "{date:?}"
        );
    }
    for year in ["May 1999", "99", "+999", "19990"] {
        assert_eq!(
            upgraded(&[("TYER", year), ("TDAT", "0304")]),
            kept([("TYER", year), ("TDAT", "0304")]),
            "{year:?}"
        );
    }
    assert_eq!(
        upgraded(&[("TYER", "1999"), ("TIME", "1230")]),
        kept([("TYER", "1999"), ("TIME", "1230")])
    );
    assert_eq!(upgraded(&[("TDAT", "0304")]), kept([("TDAT", "0304")]));
}

#[test]
fn a_tag_with_a_recording_time_keeps_its_old_date_frames() {
    let frames = [("TDRC", "2001"), ("TYER", "1999"), ("TDAT", "0304")];

    assert_eq!(upgraded(&frames), kept(frames));
}

#[test]
fn an_original_year_is_read_as_the_original_release_time_unless_the_tag_has_one() {
    assert_eq!(
        upgraded(&[("TORY", "1970")]),
        [("TDOR".to_owned(), "TORY".to_owned(), "1970".to_owned())]
    );
    assert_eq!(
        upgraded(&[("TORY", "1970"), ("TDOR", "1969-05")]),
        kept([("TORY", "1970"), ("TDOR", "1969-05")])
    );
}

#[test]
fn a_renamed_original_year_fills_the_field_its_successor_would() {
    let mut raws = vec![Raw::spelled("TORY", "1970", Origin::Text, 0)];
    upgrade_dates(&mut raws);

    let fields: Vec<String> = map::name(map::ID3, &raws)
        .into_iter()
        .map(|named| named.field)
        .collect();

    assert_eq!(fields, ["TDOR"]);
}

#[test]
fn the_id3v2_tag_wins_over_a_disagreeing_id3v1_tag() {
    let read = read("id3-v1-and-v2-disagree.mp3");

    assert_eq!(
        fields(&read),
        expected([("TITLE", &["Real Title"]), ("ARTIST", &["Real Artist"])])
    );
}

#[test]
fn a_corrupt_frame_does_not_stop_the_file_being_a_track() {
    let read = read("corrupt-frame.mp3");

    assert_eq!(fields(&read), expected([("TITLE", &["Survivor"])]));
    assert_eq!(read.track.properties.codec, Some(Codec::Mp3));
}

#[test]
fn a_png_cover_with_an_overflowing_chunk_length_makes_the_file_corrupt() {
    let error = read_track(&fixture("png-cover-overflow.mp3")).expect_err("the tag is damaged");

    assert!(matches!(error, ReadError::Corrupt { .. }), "{error:?}");
}

#[test]
fn a_tag_cut_short_makes_the_file_corrupt() {
    let error = read_track(&fixture("truncated-tag.mp3")).expect_err("there is no audio");

    assert!(matches!(&error, ReadError::Corrupt { .. }), "{error:?}");
    assert!(error.to_string().contains("truncated-tag.mp3"), "{error}");
}

#[test]
fn repeated_and_mixed_case_vorbis_keys_group_and_the_lost_key_keeps_its_own_field() {
    let read = read("flac-repeated-artist.flac");

    assert_eq!(
        fields(&read),
        expected([
            ("TITLE", &["Song"]),
            ("ARTIST", &["One", "Two", "Three"]),
            ("ALBUMARTIST", &["The Band"]),
            ("ALBUM ARTIST", &["Band"]),
            ("TOTALTRACKS", &["10"]),
            ("TRACKTOTAL", &["11"]),
            ("TRACKNUMBER", &["2"]),
            ("DATE", &["2001"]),
        ])
    );
}

#[test]
fn a_custom_field_keeps_its_name_and_every_entry_remembers_how_the_file_spelled_it() {
    let read = read("custom-field.flac");

    assert_eq!(
        fields(&read),
        expected([
            ("MOOD", &["Calm", "Peaceful"]),
            ("MOOD RING", &["blue"]),
            ("REPLAYGAIN_TRACK_GAIN", &["-1.00 dB"]),
            ("COMMENT", &["hello"]),
        ])
    );
    let spelled: Vec<(&str, &str)> = read
        .tags
        .iter()
        .map(|entry| (entry.field.as_str(), &*entry.source_key))
        .collect();
    assert_eq!(
        spelled,
        [
            ("MOOD", "MOOD"),
            ("MOOD", "MOOD"),
            ("MOOD RING", "Mood Ring"),
            ("REPLAYGAIN_TRACK_GAIN", "ReplayGain_Track_Gain"),
            ("COMMENT", "COMMENT"),
        ]
    );
}

#[test]
fn a_value_that_is_not_utf8_keeps_a_replacement_character_for_each_bad_byte() {
    let read = read("invalid-utf8.flac");

    assert_eq!(
        fields(&read),
        expected([
            ("TITLE", &["fine"]),
            ("ARTIST", &["bad\u{FFFD}\u{FFFD}name"]),
            ("ALBUM", &["also fine"]),
        ])
    );
}

#[test]
fn tags_and_pictures_do_not_change_the_bitrate_of_the_same_audio() {
    for names in [
        &[
            "no-tags.mp3",
            "id3v1-only.mp3",
            "id3v23-utf16.mp3",
            "id3v24-multi-artist.mp3",
            "id3-v1-and-v2-disagree.mp3",
            "corrupt-frame.mp3",
        ][..],
        &[
            "no-tags.flac",
            "flac-repeated-artist.flac",
            "custom-field.flac",
            "invalid-utf8.flac",
        ][..],
    ] {
        let rates: Vec<_> = names
            .iter()
            .map(|name| read(name).track.properties.bitrate_kbps)
            .collect();

        assert!(rates[0].is_some(), "{names:?}");
        assert!(
            rates.iter().all(|rate| *rate == rates[0]),
            "{names:?}: {rates:?}"
        );
    }
}

#[test]
fn replaygain_text_is_stored_as_the_file_holds_it_even_when_the_decoder_drops_it() {
    let read = read_track(&decode_fixture("sine-rg-bad.flac")).expect("the fixture is a track");

    assert_eq!(
        fields(&read),
        expected([
            ("REPLAYGAIN_TRACK_GAIN", &["-6.54 dB"]),
            ("REPLAYGAIN_TRACK_PEAK", &["loud"]),
            ("REPLAYGAIN_ALBUM_GAIN", &["NaN dB"]),
            ("REPLAYGAIN_ALBUM_PEAK", &["-0.5"]),
        ])
    );
}

#[test]
fn well_formed_replaygain_is_read_from_both_formats() {
    for name in ["sine-rg.flac", "sine-rg.mp3"] {
        let read = read_track(&decode_fixture(name)).expect("the fixture is a track");

        assert_eq!(
            fields(&read),
            expected([
                ("REPLAYGAIN_TRACK_GAIN", &["-6.54 dB"]),
                ("REPLAYGAIN_TRACK_PEAK", &["0.088000"]),
                ("REPLAYGAIN_ALBUM_GAIN", &["-3.21 dB"]),
                ("REPLAYGAIN_ALBUM_PEAK", &["0.500000"]),
            ]),
            "{name}"
        );
    }
}

#[test]
fn a_file_that_is_not_audio_is_unsupported() {
    let error = read_track(&decode_fixture("not-audio.flac")).expect_err("it is text");

    assert!(matches!(&error, ReadError::Unsupported { .. }), "{error:?}");
    assert!(error.to_string().contains("not-audio.flac"), "{error}");
}

#[test]
fn a_file_that_does_not_exist_is_an_io_error_naming_it() {
    let error = read_track(&fixture("missing.flac")).expect_err("there is no such file");

    assert!(matches!(&error, ReadError::Io { .. }), "{error:?}");
    assert!(error.to_string().contains("missing.flac"), "{error}");
}

#[test]
fn values_and_names_are_shared_between_files_read_with_one_interner() {
    let mut interner = Interner::default();

    let first = read_with(&fixture("custom-field.flac"), &mut interner).expect("readable");
    let second = read_with(&fixture("custom-field.flac"), &mut interner).expect("readable");

    for (a, b) in first.tags.iter().zip(second.tags.iter()) {
        assert!(Arc::ptr_eq(&a.value, &b.value), "{}", a.value);
        assert!(
            Arc::ptr_eq(&a.source_key, &b.source_key),
            "{}",
            a.source_key
        );
    }
    let fields = |read: &TrackRead| -> Vec<FieldName> {
        read.tags.iter().map(|entry| entry.field.clone()).collect()
    };
    assert_eq!(fields(&first), fields(&second));
}

#[test]
fn reading_a_file_leaves_its_bytes_and_modification_time_alone() {
    let directory = tempfile::tempdir().expect("the directory is created");
    let copy = directory.path().join("copy.mp3");
    fs_err::copy(fixture("id3v24-multi-artist.mp3"), &copy).expect("the copy is made");
    let before = (
        fs_err::read(&copy).expect("readable"),
        fs_err::metadata(&copy)
            .and_then(|m| m.modified())
            .expect("has a time"),
    );

    read_track(&copy).expect("the copy is a track");

    let after = (
        fs_err::read(&copy).expect("readable"),
        fs_err::metadata(&copy)
            .and_then(|m| m.modified())
            .expect("has a time"),
    );
    assert_eq!(before, after);
}

#[test]
fn a_flacs_own_tags_are_read_past_an_id3v2_tag_in_front() {
    let read = read("flac-with-id3v2.flac");

    assert_eq!(fields(&read), expected([("TITLE", &["From FLAC"])]));
}

#[test]
fn a_flac_track_number_written_with_its_total_is_read_once() {
    let base = fs_err::read(fixture("no-tags.flac")).expect("the fixture is there");
    let comment = b"TRACKNUMBER=3/10";
    let length = u32::try_from(comment.len()).expect("short").to_le_bytes();
    let block = [&[0; 4][..], &1_u32.to_le_bytes(), &length, comment].concat();
    let size = u32::try_from(block.len()).expect("short").to_be_bytes();
    let file = [
        &base[..4],
        &[0],
        &base[5..42],
        &[0x84],
        &size[1..],
        &block,
        &base[42..],
    ]
    .concat();
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join("track.flac");
    fs_err::write(&path, file).expect("it is written");

    let read = read_track(&path).expect("it reads");

    assert_eq!(fields(&read), expected([("TRACKNUMBER", &["3/10"])]));
}

#[test]
fn a_flac_comment_written_twice_is_read_twice() {
    let read = read_comments(&[b"TRACKNUMBER=3", b"TRACKNUMBER=3"]);

    assert_eq!(fields(&read), expected([("TRACKNUMBER", &["3", "3"])]));
}

#[test]
fn a_total_equal_to_its_number_is_read_beside_it() {
    let read = read_comments(&[b"TRACKNUMBER=1", b"TOTALTRACKS=1"]);

    assert_eq!(
        fields(&read),
        expected([("TRACKNUMBER", &["1"]), ("TOTALTRACKS", &["1"])])
    );
}

/// A FLAC holding `comments`, read.
fn read_comments(comments: &[&[u8]]) -> TrackRead {
    let base = fs_err::read(fixture("no-tags.flac")).expect("the fixture is there");
    let length = |n: usize| u32::try_from(n).expect("short").to_le_bytes();
    let mut block = [length(0), length(comments.len())].concat();
    for comment in comments {
        block.extend(length(comment.len()));
        block.extend_from_slice(comment);
    }
    let size = u32::try_from(block.len()).expect("short").to_be_bytes();
    let file = [
        &base[..4],
        &[0],
        &base[5..42],
        &[0x84],
        &size[1..],
        &block,
        &base[42..],
    ]
    .concat();
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join("track.flac");
    fs_err::write(&path, file).expect("it is written");
    read_track(&path).expect("it reads")
}

#[test]
fn a_frames_id_says_what_kind_of_thing_it_holds() {
    for (origin, ids) in [
        (Origin::UserText, &["TXXX"][..]),
        (Origin::Comment, &["COMM"]),
        (Origin::Timestamp, &["TDEN", "TDOR", "TDRC", "TDRL", "TDTG"]),
        (
            Origin::Text,
            &["TIT2", "TSOP", "TZZZ", "GRP1", "MVIN", "MVNM"],
        ),
        (Origin::Kept, &["TIPL", "TMCL", "USLT", "WXXX", "APIC"]),
    ] {
        for id in ids {
            assert_eq!(Origin::of(id), origin, "{id}");
        }
    }
}

mod mapping {
    use super::super::map::{ID3, VORBIS, name};
    use super::super::{Origin, Raw};

    fn names(rules: &[super::super::map::Rule], keys: &[&str]) -> Vec<String> {
        let raws: Vec<Raw> = keys
            .iter()
            .map(|key| Raw::spelled(key, "v", Origin::Vorbis, 0))
            .collect();
        name(rules, &raws)
            .into_iter()
            .map(|named| named.field)
            .collect()
    }

    #[test]
    fn a_key_with_no_rule_keeps_its_own_upper_case_name() {
        assert_eq!(names(VORBIS, &["mood", "Mood Ring"]), ["MOOD", "MOOD RING"]);
    }

    #[test]
    fn an_alias_fills_the_field_when_the_first_key_is_absent() {
        assert_eq!(names(VORBIS, &["TRACKTOTAL"]), ["TOTALTRACKS"]);
        assert_eq!(names(VORBIS, &["ALBUM ARTIST"]), ["ALBUMARTIST"]);
    }

    #[test]
    fn the_first_key_in_table_order_wins_whatever_order_the_file_has_them() {
        assert_eq!(
            names(VORBIS, &["ALBUM ARTIST", "ALBUMARTIST"]),
            ["ALBUM ARTIST", "ALBUMARTIST"]
        );
        assert_eq!(
            names(VORBIS, &["TRACKTOTAL", "TOTALTRACKS"]),
            ["TRACKTOTAL", "TOTALTRACKS"]
        );
    }

    #[test]
    fn a_lost_user_text_frame_is_prefixed_so_it_cannot_pass_for_the_field() {
        let raws = [
            Raw::spelled("TPE2", "x", Origin::Text, 0),
            Raw::user_text("ALBUMARTIST", "y", 0),
            Raw::user_text("Mood", "z", 0),
        ];

        let named: Vec<String> = name(ID3, &raws).into_iter().map(|n| n.field).collect();

        assert_eq!(named, ["ALBUMARTIST", "TXXX:ALBUMARTIST", "MOOD"]);
    }
}

mod errors {
    use std::io;
    use std::path::Path;

    use symphonia::core::errors::Error as SymphoniaError;

    use super::super::{ReadError, convert};

    fn converted(error: SymphoniaError) -> ReadError {
        convert(error, Path::new("a.mp3"))
    }

    #[test]
    fn a_file_that_ends_inside_its_headers_is_corrupt() {
        let error = converted(SymphoniaError::IoError(io::ErrorKind::UnexpectedEof.into()));

        assert!(
            matches!(&error, ReadError::Corrupt { reason, .. } if reason.contains("ends")),
            "{error:?}"
        );
    }

    #[test]
    fn any_other_io_failure_stays_an_io_error() {
        let error = converted(SymphoniaError::IoError(
            io::ErrorKind::PermissionDenied.into(),
        ));

        assert!(matches!(&error, ReadError::Io { .. }), "{error:?}");
    }

    #[test]
    fn malformed_data_is_corrupt_with_the_parsers_reason() {
        let error = converted(SymphoniaError::DecodeError("bad header"));

        assert!(
            matches!(
                &error,
                ReadError::Corrupt {
                    reason: "bad header",
                    ..
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn unsupported_features_and_limits_are_unsupported() {
        for error in [
            SymphoniaError::Unsupported("feature"),
            SymphoniaError::LimitError("limit"),
            SymphoniaError::ResetRequired,
        ] {
            let error = converted(error);

            assert!(matches!(&error, ReadError::Unsupported { .. }), "{error:?}");
        }
    }
}

/// The identities of every readable fixture with the extension `extension`.
fn identities(extension: &str) -> Vec<Option<AudioId>> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    fs_err::read_dir(fixtures)
        .expect("listed")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .filter_map(|path| read_track(&path).ok())
        .map(|read| read.audio)
        .collect()
}

#[test]
fn the_same_audio_has_one_identity_whatever_its_tags() {
    for extension in ["flac", "mp3"] {
        let identities = identities(extension);

        assert!(identities.len() > 5, "{extension}");
        assert!(identities[0].is_some(), "{extension}");
        assert!(
            identities.iter().all(|found| *found == identities[0]),
            "{extension}: {identities:?}"
        );
    }
    assert_ne!(identities("flac")[0], identities("mp3")[0]);
}

#[test]
fn a_flac_without_the_md5_of_its_audio_is_known_by_its_first_bytes() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let directory = tempfile::tempdir().expect("a directory");
    let without = |name: &str, header_md5_at: usize| {
        let mut bytes = fs_err::read(fixtures.join(name)).expect("read");
        bytes[header_md5_at..header_md5_at + 16].fill(0);
        let path = directory.path().join(name);
        fs_err::write(&path, bytes).expect("written");
        read_track(&path).expect("reads").audio
    };
    // `fLaC`, the block's header, and the 18 bytes of `STREAMINFO` before the MD5.
    let plain = without("no-tags.flac", 26);
    let tagged = without("custom-field.flac", 26);

    assert!(plain.is_some());
    assert_eq!(plain, tagged);
    assert_ne!(plain, identities("flac")[0]);
}
