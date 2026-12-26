use std::sync::Arc;

use proptest::prelude::*;

use super::*;
use crate::read::read_track;
use crate::testing::fixture;
use crate::write::{OtherTag, walk, walk::has_id3v2_at_end, write};

fn bytes(name: &str) -> Vec<u8> {
    fs_err::read(fixture(name)).expect("the fixture is there")
}

fn parse(bytes: &[u8]) -> Contents {
    contents(Cursor::new(bytes.to_vec()), Path::new("track")).expect("it reads")
}

fn own(bytes: &[u8]) -> Tags {
    parse(bytes).read.track.tags
}

/// `tags` with `field` holding `values` alone.
fn with(tags: &Tags, field: &str, values: &[&str]) -> Tags {
    let others = tags
        .iter()
        .filter(|(name, _)| name.as_str() != field)
        .flat_map(|(name, values)| values.iter().map(|value| (name.clone(), Arc::clone(value))));
    let new = values
        .iter()
        .map(|value| (FieldName::from(field), Arc::from(*value)));
    others.chain(new).collect()
}

fn writable(tags: &Tags) -> WritableTags {
    WritableTags::try_from(tags).expect("the tags are writable")
}

/// The three steps of a check, and the file they make.
fn run(original: &[u8], tags: &Tags) -> Result<(Vec<u8>, Vec<Normalization>), WriteError> {
    let tags = writable(tags);
    let before = contents(Cursor::new(original.to_vec()), Path::new("track"))?;
    let mut file = Cursor::new(original.to_vec());
    let done = rewrite(&mut file, &before, &tags)?;
    let written = file.into_inner();
    let after = contents(Cursor::new(written.clone()), Path::new("track"))?;
    verify(&before, &after, &tags, &done)?;
    Ok((written, done.into()))
}

fn written(original: &[u8], tags: &Tags) -> (Vec<u8>, Vec<Normalization>) {
    run(original, tags).expect("it can be written")
}

fn refused(original: &[u8], tags: &Tags) -> WriteError {
    run(original, tags).expect_err("it is refused")
}

fn said(done: &[Normalization]) -> Vec<String> {
    done.iter().map(ToString::to_string).collect()
}

fn values<'a>(tags: &'a Tags, field: &str) -> Vec<&'a str> {
    tags.get(field).iter().map(|value| &**value).collect()
}

#[test]
fn the_fuzz_entry_point_answers_for_the_bytes_it_is_given() {
    check_bytes(&bytes("custom-field.flac")).expect("a FLAC takes the fixed tags");
    check_bytes(b"not audio").expect_err("there is nothing to write to");
}

fn syncsafe(n: usize) -> [u8; 4] {
    let n = u32::try_from(n).expect("a small tag");
    [21, 14, 7, 0].map(|shift| u8::try_from((n >> shift) & 0x7F).expect("seven bits"))
}

fn frame(version: u8, id: &str, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).expect("a small frame");
    let size = match version {
        2 => length.to_be_bytes()[1..].to_vec(),
        3 => length.to_be_bytes().to_vec(),
        _ => syncsafe(payload.len()).to_vec(),
    };
    let flags: &[u8] = if version == 2 { &[] } else { &[0, 0] };
    [id.as_bytes(), &size, flags, payload].concat()
}

fn text(id: &str, value: &str) -> Vec<u8> {
    frame(4, id, &[&[3], value.as_bytes()].concat())
}

fn user_text(description: &str, value: &str) -> Vec<u8> {
    let payload = [&[3], description.as_bytes(), &[0], value.as_bytes()].concat();
    frame(4, "TXXX", &payload)
}

fn comment(description: &str, value: &str) -> Vec<u8> {
    let payload = [b"\x03eng", description.as_bytes(), &[0], value.as_bytes()].concat();
    frame(4, "COMM", &payload)
}

fn tag(version: u8, flags: u8, body: &[u8]) -> Vec<u8> {
    let size = syncsafe(body.len());
    [b"ID3".as_slice(), &[version, 0, flags], &size, body].concat()
}

fn mp3(version: u8, frames: &[Vec<u8>]) -> Vec<u8> {
    [tag(version, 0, &frames.concat()), bytes("no-tags.mp3")].concat()
}

fn flac(comments: &[&[u8]]) -> Vec<u8> {
    let base = bytes("no-tags.flac");
    let length = |n: usize| u32::try_from(n).expect("short").to_le_bytes();
    let mut block = [length(0), length(comments.len())].concat();
    for comment in comments {
        block.extend(length(comment.len()));
        block.extend_from_slice(comment);
    }
    // `STREAMINFO`, no longer the last block, then the comments as the last.
    let size = u32::try_from(block.len()).expect("short").to_be_bytes();
    [
        &base[..4],
        &[0],
        &base[5..42],
        &[0x84],
        &size[1..],
        &block,
        &base[42..],
    ]
    .concat()
}

#[test]
fn every_field_with_a_rule_is_written_and_read_back() {
    for (name, rules) in [("no-tags.mp3", map::ID3), ("no-tags.flac", map::VORBIS)] {
        let tags: Tags = rules
            .iter()
            .map(|rule| {
                let value = match rule.field {
                    "DATE" => "2001-02-03",
                    "TRACKNUMBER" => "3",
                    "TOTALTRACKS" => "12",
                    "DISCNUMBER" => "1",
                    "TOTALDISCS" => "2",
                    "REPLAYGAIN_TRACK_GAIN" | "REPLAYGAIN_ALBUM_GAIN" => "-6.48 dB",
                    "REPLAYGAIN_TRACK_PEAK" | "REPLAYGAIN_ALBUM_PEAK" => "0.988553",
                    other => other,
                };
                (FieldName::from(rule.field), Arc::from(value))
            })
            .collect();

        let (file, done) = written(&bytes(name), &tags);

        assert_eq!(own(&file), tags, "{name}");
        assert_eq!(done, [], "{name}");
    }
}

#[test]
fn a_field_without_a_rule_is_written_to_a_frame_of_its_name_or_a_user_text() {
    let tags: Tags = [
        ("TSRC", "USRC17607839"),
        ("TDRL", "2001"),
        ("TSST", "Side A"),
        ("MOOD", "calm"),
        ("MOOD", "slow"),
        ("TDRC", "1999"),
    ]
    .map(|(name, value)| (FieldName::from(name), Arc::from(value)))
    .into_iter()
    .collect();

    let (file, _) = written(&bytes("no-tags.mp3"), &with(&tags, "TDRC", &[]));

    let after = own(&file);
    for name in ["TSRC", "TDRL", "MOOD"] {
        assert_eq!(after.get(name), tags.get(name), "{name}");
    }
}

#[test]
fn an_older_tag_becomes_2_4_in_utf_8_without_the_frames_2_4_removed() {
    let original = bytes("id3v23-legacy.mp3");

    let (file, done) = written(&original, &own(&original));

    assert_eq!(file[3], 4);
    let after = own(&file);
    assert_eq!(values(&after, "DATE"), ["1999-04-03T12:30"]);
    assert_eq!(after.get("TRDA"), [] as [Arc<str>; 0]);
    assert_eq!(after.get("TSIZ"), [] as [Arc<str>; 0]);
    assert_eq!(
        said(&done),
        [
            "ID3v2.3 tag upgraded to ID3v2.4",
            "text re-encoded as UTF-8",
            "`TRDA` frame dropped",
            "`TSIZ` frame dropped",
            "genre \"(17)(31)\" written as \"Rock, Trance\"",
            "`TYER` renamed to `TDRC`",
        ]
    );
}

#[test]
fn a_2_2_tag_keeps_every_field_and_picture() {
    let original = bytes("id3v22.mp3");
    let before = parse(&original);

    let (file, done) = written(&original, &before.read.track.tags);

    assert!(done.contains(&Normalization::Id3v2Upgraded { from_minor: 2 }));
    let after = parse(&file);
    assert_eq!(after.read.track.tags, before.read.track.tags);
    assert_eq!(after.pictures, before.pictures);
    let frames = walk::frames(&file).expect("the frames walk");
    assert_eq!(file[3], 4);
    assert!(
        frames.iter().all(|frame| frame.written.len() == 4),
        "{frames:?}"
    );
}

#[test]
fn an_id3v1_and_an_ape_tag_go_and_the_audio_stays_byte_for_byte() {
    let original = bytes("mp3-v1-ape.mp3");

    let (file, done) = written(&original, &own(&original));

    let length = walk::id3v2_len(&file).expect("it starts with a tag");
    assert!(file[length..] == bytes("no-tags.mp3"), "the audio changed");
    assert!(done.contains(&Normalization::TagRemoved(OtherTag::Id3v1)));
    assert!(done.contains(&Normalization::TagRemoved(OtherTag::Ape)));
}

/// An `ID3v1` tag with `year` in its year field.
fn id3v1(year: [u8; 4]) -> Vec<u8> {
    let mut tag = [0; 128];
    tag[..3].copy_from_slice(b"TAG");
    tag[93..97].copy_from_slice(&year);
    tag.to_vec()
}

/// An APE tag with a header, a footer and one item.
fn ape() -> Vec<u8> {
    let item = [&1_u32.to_le_bytes()[..], &[0; 4], b"Mood\0", b"x"].concat();
    let block = |flags: u32| {
        let size = u32::try_from(item.len() + 32).expect("short");
        let fields = [2000, size, 1, flags].map(u32::to_le_bytes).concat();
        [b"APETAGEX".as_slice(), &fields, &[0; 8]].concat()
    };
    [block(0xA000_0000), item.clone(), block(0x8000_0000)].concat()
}

#[test]
fn an_id3v1_tag_goes_whatever_its_year_and_wherever_it_is() {
    let tagged = mp3(4, &[text("TIT2", "T")]);
    let expected = bytes("no-tags.mp3");
    for (case, after, removed) in [
        ("blank year", id3v1([0; 4]), 1),
        ("no number", id3v1(*b"soon"), 1),
        ("twice", [id3v1([0; 4]), id3v1(*b"2001")].concat(), 1),
        ("behind APE", [ape(), id3v1([0; 4])].concat(), 2),
        ("in front of APE", [id3v1([0; 4]), ape()].concat(), 2),
        ("APE alone", ape(), 1),
    ] {
        let original = [tagged.clone(), after].concat();

        let (file, done) = written(&original, &own(&original));

        let length = walk::id3v2_len(&file).expect("it starts with a tag");
        assert!(file[length..] == expected, "{case}: the audio changed");
        let tags = done
            .iter()
            .filter(|change| matches!(change, Normalization::TagRemoved(_)));
        assert_eq!(tags.count(), removed, "{case}: {done:?}");
    }
}

#[test]
fn a_flac_merges_equal_totals_and_spells_each_key_as_its_field() {
    let original = bytes("flac-picard-totals.flac");

    let (file, done) = written(&original, &own(&original));

    let after = own(&file);
    assert_eq!(values(&after, "TOTALTRACKS"), ["10"]);
    assert_eq!(values(&after, "TRACKNUMBER"), ["03"]);
    assert_eq!(after.get("TRACKTOTAL"), [] as [Arc<str>; 0]);
    assert_eq!(
        said(&done),
        [
            "`TRACKTOTAL` merged into `TOTALTRACKS`, which holds the same values",
            "`artist` renamed to `ARTIST`",
        ]
    );
}

#[test]
fn a_variant_alone_moves_to_its_fields_frame() {
    let original = bytes("id3v24-variant-only.mp3");

    let (file, done) = written(&original, &own(&original));

    assert_eq!(said(&done), ["`TXXX:ALBUMARTIST` renamed to `TPE2`"]);
    let ids: Vec<String> = walk::frames(&file)
        .expect("the frames walk")
        .into_iter()
        .map(|frame| frame.written)
        .collect();
    assert_eq!(ids, ["TPE2", "TIT2"]);
}

#[test]
fn pictures_and_the_frames_aeri_does_not_read_are_kept() {
    for name in [
        "cover-embedded.flac",
        "cover-embedded.mp3",
        "id3v24-unread-frames.mp3",
    ] {
        let original = bytes(name);
        let before = parse(&original);
        let tags = with(&before.read.track.tags, "TITLE", &["New"]);

        let (file, _) = written(&original, &tags);

        let after = parse(&file);
        assert_eq!(after.pictures, before.pictures, "{name}");
        assert!(!before.pictures.is_empty(), "{name}");
        assert_eq!(after.rest.len(), before.rest.len(), "{name}");
    }
    let file = bytes("id3v24-unread-frames.mp3");
    let (after, _) = written(&file, &with(&own(&file), "TITLE", &["New"]));
    let ids = |bytes: &[u8]| {
        let mut ids: Vec<String> = walk::frames(bytes)
            .expect("the frames walk")
            .into_iter()
            .map(|frame| frame.written)
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(&after), ids(&file));
}

#[test]
fn the_id3v2_tag_in_front_of_a_flac_goes_and_the_flac_stays() {
    let original = bytes("flac-with-id3v2.flac");
    let length = walk::id3v2_len(&original).expect("it starts with a tag");

    let (file, done) = written(&original, &own(&original));

    assert!(file == original[length..], "the FLAC changed");
    assert_eq!(said(&done), ["ID3v2 tag in front of the FLAC removed"]);
    let read = read_track(&fixture("flac-with-id3v2.flac")).expect("it reads");
    assert_eq!(values(&read.track.tags, "TITLE"), ["From FLAC"]);
}

#[test]
fn an_id3v1_tag_at_the_end_of_a_flac_goes_and_the_audio_stays_byte_for_byte() {
    let untagged = flac(&[b"TITLE=T"]);
    let tags = with(&own(&untagged), "ALBUM", &["X"]);
    let (expected, done) = written(&untagged, &tags);
    assert_eq!(done, []);
    for (case, end) in [
        ("once", id3v1(*b"2001")),
        ("blank year", id3v1([0; 4])),
        ("twice", [id3v1([0; 4]), id3v1(*b"2001")].concat()),
    ] {
        let original = [untagged.clone(), end].concat();

        let (file, done) = written(&original, &tags);

        assert!(file == expected, "{case}");
        assert_eq!(said(&done), ["ID3v1 tag removed"], "{case}");
    }
}

#[test]
fn an_ape_tag_at_the_end_of_a_flac_goes_and_the_audio_stays_byte_for_byte() {
    let untagged = flac(&[b"TITLE=T"]);
    let tags = with(&own(&untagged), "ALBUM", &["X"]);
    let (expected, _) = written(&untagged, &tags);
    let v1 = id3v1(*b"2001");
    let (both, one) = (
        &["ID3v1 tag removed", "APE tag removed"][..],
        &["APE tag removed"][..],
    );
    // Without the header, and with the footer not announcing one.
    let mut headerless = ape().split_off(32);
    let flags = headerless.len() - 12;
    headerless[flags..flags + 4].fill(0);
    for (case, end, removed) in [
        ("alone", ape(), one),
        ("without a header", headerless, one),
        ("twice", [ape(), ape()].concat(), one),
        ("behind ID3v1", [v1.clone(), ape()].concat(), both),
        ("in front of ID3v1", [ape(), v1].concat(), both),
    ] {
        let original = [untagged.clone(), end].concat();

        let (file, done) = written(&original, &tags);

        assert!(file == expected, "{case}");
        assert_eq!(said(&done), removed, "{case}");
    }
}

#[test]
fn check_and_write_say_the_same_of_the_tags_at_the_end_of_a_flac() {
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join("track.flac");
    let original = [flac(&[b"TITLE=T"]), ape(), id3v1(*b"2001")].concat();
    fs_err::write(&path, &original).expect("it is written");
    let planned = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("stamp");
    let tags = writable(&with(&own(&original), "ALBUM", &["X"]));

    let checked = check(&path, planned, &tags).expect("it can be written");
    assert!(fs_err::read(&path).expect("it reads") == original);
    let done = write(&path, planned, &tags)
        .expect("it is written")
        .normalizations;

    assert_eq!(said(&checked), ["ID3v1 tag removed", "APE tag removed"]);
    assert_eq!(done, checked);
}

#[test]
fn a_flac_ape_tag_whose_footer_does_not_fit_its_items_is_refused() {
    let untagged = flac(&[b"TITLE=T"]);
    // The size and the item count are the footer's fourth and fifth words.
    let damaged = |at: usize, value: u32| {
        let mut tag = ape();
        let at = tag.len() - 32 + at;
        tag[at..at + 4].copy_from_slice(&value.to_le_bytes());
        tag
    };
    let size = u32::try_from(ape().len() - 32).expect("short");
    for (case, end) in [
        ("a size that reaches into the audio", damaged(12, size + 8)),
        ("a size that stops short", damaged(12, size - 1)),
        ("a size smaller than its footer", damaged(12, 0)),
        ("an item too many", damaged(16, 2)),
        ("an item too few", damaged(16, 0)),
    ] {
        let original = [untagged.clone(), end].concat();

        let error = refused(&original, &own(&original));

        assert!(
            matches!(&error, WriteError::NotStrict { reason, .. } if reason.contains("APE tag")),
            "{case}: {error}"
        );
    }
}

/// The footer of an APE tag without a header: its `size` and the number of its items.
fn ape_footer(size: u32, items: u32) -> Vec<u8> {
    let fields = [2000, size, items, 0].map(u32::to_le_bytes).concat();
    [b"APETAGEX".as_slice(), &fields, &[0; 8]].concat()
}

#[test]
fn an_mp3_ape_tag_whose_size_reaches_into_the_audio_is_refused_and_the_file_left_as_it_was() {
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join("track.mp3");
    // A tag of no items, whose size says it has 200 bytes of them.
    let original = [bytes("id3v23-utf16.mp3"), ape_footer(232, 0)].concat();
    fs_err::write(&path, &original).expect("it is written");
    let planned = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("stamp");
    let tags = writable(&with(&own(&original), "ALBUM", &["X"]));

    for error in [
        check(&path, planned, &tags).map(drop),
        write(&path, planned, &tags).map(drop),
    ] {
        assert!(
            matches!(
                &error,
                Err(WriteError::NotStrict { reason, .. }) if reason.contains("APE tag")
            ),
            "{error:?}"
        );
    }
    assert!(fs_err::read(&path).expect("it reads") == original);
}

#[test]
fn an_mp3_ape_tag_behind_a_lyrics3_tag_is_refused() {
    let lyrics = b"LYRICSBEGINETT00005Title000024LYRICS200".to_vec();
    let audio = bytes("id3v23-utf16.mp3");
    let original = [audio, ape(), lyrics, id3v1(*b"2001")].concat();

    let error = refused(&original, &own(&original));

    assert!(
        matches!(&error, WriteError::NotStrict { reason, .. } if reason.contains("APE tag")),
        "{error}"
    );
}

#[test]
fn an_mp3_that_ends_with_the_id3v1_mark_and_no_id3v1_tag_is_refused() {
    let original = [bytes("id3v23-utf16.mp3"), id3v1_with(3, &[1; 124])].concat();

    let error = refused(&original, &own(&original));

    assert!(
        matches!(&error, WriteError::NotStrict { reason, .. } if reason.contains("start with TAG")),
        "{error}"
    );
}

#[test]
fn an_id3v1_mark_in_a_flac_metadata_block_is_not_cut_as_a_tag() {
    // A FLAC with so little audio that its last 128 bytes start in a comment, with `TAG`.
    let title = [b"TITLE=TAG".as_slice(), &[b'x'; 111]].concat();
    let with_audio = flac(&[&title]);
    let metadata = with_audio.len() - (bytes("no-tags.flac").len() - 42);
    // One frame of silence in both channels, 1024 samples as `STREAMINFO` has it.
    let silence = [
        0xff, 0xf8, 0xa9, 0x18, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x76, 0x46,
    ];
    let original = [&with_audio[..metadata], &silence].concat();
    assert!(original[original.len() - 128..].starts_with(b"TAG"));

    let (file, done) = written(&original, &own(&original));

    assert_eq!(done, []);
    assert!(file.ends_with(&original[original.len() - 128..]));
}

/// An `ID3v1` tag with `bytes` from `at` on.
fn id3v1_with(at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut tag = id3v1(*b"2001");
    tag[at..at + bytes.len()].copy_from_slice(bytes);
    tag
}

#[test]
fn an_id3v1_tag_of_a_flac_may_hold_a_track_number_latin_1_text_and_any_genre() {
    let untagged = flac(&[b"TITLE=T"]);
    let tags = with(&own(&untagged), "ALBUM", &["X"]);
    let (expected, _) = written(&untagged, &tags);
    for (case, end) in [
        // The title, artist, album and year start at 3, 33, 63 and 93, the comment at 97.
        ("a track number", id3v1_with(125, &[0, 7])),
        ("Latin-1 text", id3v1_with(3, b"\xc9t\xe9 \x96 \xe0")),
        ("any genre", id3v1_with(127, &[1])),
    ] {
        let original = [untagged.clone(), end].concat();

        let (file, done) = written(&original, &tags);

        assert!(file == expected, "{case}");
        assert_eq!(said(&done), ["ID3v1 tag removed"], "{case}");
    }
}

#[test]
fn a_flac_that_ends_with_the_id3v1_mark_and_no_id3v1_tag_is_refused() {
    let untagged = flac(&[b"TITLE=T"]);
    let audio = id3v1_with(3, &[1; 124]);
    for (case, end) in [
        ("audio", audio.clone()),
        ("a control byte in the title", id3v1_with(3, b"\x01")),
        ("a delete byte in the year", id3v1_with(96, b"\x7f")),
        (
            "a track number without its NUL",
            id3v1_with(125, &[b'x', 7]),
        ),
        (
            "in front of a tag",
            [audio.clone(), id3v1(*b"2001")].concat(),
        ),
        ("behind a tag", [id3v1(*b"2001"), audio.clone()].concat()),
        ("in front of an APE tag", [audio, ape()].concat()),
    ] {
        let original = [untagged.clone(), end].concat();

        let error = refused(&original, &own(&original));

        assert!(
            matches!(&error, WriteError::NotStrict { reason, .. } if reason.contains("start with TAG")),
            "{case}: {error}"
        );
    }
}

#[test]
fn a_comment_frame_holds_one_value() {
    let one = mp3(4, &[comment("", "one")]);
    let two = mp3(4, &[comment("", "one"), comment("", "two")]);
    for (original, tags) in [
        (&one, with(&own(&one), "COMMENT", &["one", "two"])),
        (&two, own(&two)),
    ] {
        let error = refused(original, &tags);

        assert!(
            matches!(&error, WriteError::OneValueOnly { field, count: 2, .. } if field.as_str() == "COMMENT"),
            "{error}"
        );
    }
}

/// `symphonia` stops at the NUL, so writing what it read would lose the rest.
#[test]
fn a_comment_holding_a_nul_is_refused() {
    let original = mp3(4, &[comment("", "one\0two")]);

    let error = refused(&original, &own(&original));

    assert!(matches!(error, WriteError::ReadersDiffer { .. }), "{error}");
}

#[test]
fn repeated_frames_are_joined_and_every_value_kept() {
    let original = mp3(
        4,
        &[
            text("TPE1", "One"),
            text("TPE1", "Two"),
            user_text("MOOD", "calm"),
            user_text("MOOD", "slow"),
            text("TIT2", "Old"),
        ],
    );

    let (file, done) = written(&original, &with(&own(&original), "TITLE", &["New"]));

    let after = own(&file);
    assert_eq!(values(&after, "ARTIST"), ["One", "Two"]);
    assert_eq!(values(&after, "MOOD"), ["calm", "slow"]);
    assert_eq!(
        said(&done),
        [
            "2 `ARTIST` frames joined into one",
            "2 `MOOD` frames joined into one"
        ]
    );
}

#[test]
fn a_frame_lofty_keeps_one_of_is_refused_when_repeated() {
    let ufid = |id: u8| {
        let owner = [b"http://aeri.example/".as_slice(), &[0], &[id; 70]].concat();
        frame(4, "UFID", &owner)
    };
    let popm = |rating: u8| {
        frame(
            4,
            "POPM",
            &[b"a@aeri.example\0".as_slice(), &[rating, 1]].concat(),
        )
    };
    let seek = frame(4, "SEEK", &[0, 0, 0, 1]);
    for (id, frames) in [
        ("UFID", [ufid(b'a'), ufid(b'b')]),
        ("POPM", [popm(1), popm(2)]),
        ("SEEK", [seek.clone(), seek]),
    ] {
        let original = mp3(4, &[&[text("TIT2", "T")], frames.as_slice()].concat());

        let error = refused(&original, &own(&original));

        assert!(
            matches!(&error, WriteError::WouldLose { what, .. } if what.contains(id)),
            "{id}: {error}"
        );
    }
}

#[test]
fn frames_lofty_keeps_every_one_of_are_kept() {
    let private = |byte: u8| frame(4, "PRIV", &[b"aeri\0".as_slice(), &[byte]].concat());
    let object = |name: &str| {
        let payload = [
            b"\x03text/plain\0".as_slice(),
            name.as_bytes(),
            b"\0",
            name.as_bytes(),
            b"\0x",
        ];
        frame(4, "GEOB", &payload.concat())
    };
    let picture = |kind: u8| {
        frame(
            4,
            "APIC",
            &[b"\0image/png\0".as_slice(), &[kind], b"\0picture"].concat(),
        )
    };
    let original = mp3(
        4,
        &[
            private(1),
            private(2),
            object("a"),
            object("b"),
            picture(3),
            picture(4),
        ],
    );

    let (file, _) = written(&original, &with(&own(&original), "TITLE", &["T"]));

    assert_eq!(walk::frames(&file).expect("the frames walk").len(), 7);
}

#[test]
fn two_tags_in_a_row_are_not_strict() {
    let second = tag(4, 0, &text("TALB", "B"));
    let original = [tag(4, 0, &text("TIT2", "A")), second, bytes("no-tags.mp3")].concat();

    let error = refused(&original, &own(&original));

    assert!(matches!(error, WriteError::NotStrict { .. }), "{error}");
}

/// An `ID3v2.4` tag as one is appended to a file: with a footer.
fn appended(frames: &[u8]) -> Vec<u8> {
    let tag = tag(4, 0x10, frames);
    let footer = [b"3DI".as_slice(), &tag[3..10]].concat();
    [tag, footer].concat()
}

#[test]
fn an_id3v2_tag_at_the_end_is_refused_and_the_file_left_as_it_was() {
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join("track.mp3");
    let end = appended(&text("TIT2", "Appended"));
    let v1 = id3v1(*b"2001");
    for leading in [
        mp3(4, &[text("TIT2", "T")]),
        bytes("no-tags.mp3"),
        flac(&[b"TITLE=T"]),
    ] {
        for (case, after) in [
            ("last", Vec::new()),
            ("before ID3v1", v1.clone()),
            ("before two ID3v1", [v1.clone(), id3v1([0; 4])].concat()),
            ("before APE", ape()),
            ("before APE and ID3v1", [ape(), v1.clone()].concat()),
            ("before ID3v1 and APE", [v1.clone(), ape()].concat()),
        ] {
            let original = [leading.clone(), end.clone(), after].concat();
            fs_err::write(&path, &original).expect("it is written");
            let planned = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("stamp");
            let tags = writable(&with(&own(&original), "TITLE", &["New"]));

            for error in [
                check(&path, planned, &tags).map(drop),
                write(&path, planned, &tags).map(drop),
            ] {
                assert!(
                    matches!(
                        &error,
                        Err(WriteError::NotStrict { reason, .. })
                            if reason.contains("ID3v2 tag at the end")
                    ),
                    "{case}: {error:?}"
                );
            }
            assert!(fs_err::read(&path).expect("it reads") == original, "{case}");
        }
    }
}

/// `footer` behind a header its size of nothing leads back to.
fn headed(footer: &[u8]) -> Vec<u8> {
    [&tag(4, 0x10, &[])[..], footer].concat()
}

#[test]
fn a_footer_mark_that_leads_to_no_header_is_not_a_tag() {
    let tagged = mp3(4, &[text("TIT2", "T")]);
    for (case, end) in [
        ("in the middle", b"3DI\x04\0\0\0\0\0\x05 audio".to_vec()),
        ("alone at the end", b"3DI".to_vec()),
        (
            "a size that leads elsewhere",
            b"3DI\x04\0\0\0\0\0\x05".to_vec(),
        ),
        (
            "a size past the start",
            b"3DI\x04\0\0\x7f\x7f\x7f\x7f".to_vec(),
        ),
        ("no major version", headed(b"3DI\xff\0\0\0\0\0\0")),
        ("no revision", headed(b"3DI\x04\xff\0\0\0\0\0")),
    ] {
        let original = [tagged.clone(), end.clone()].concat();

        let (file, _) = written(&original, &with(&own(&original), "TITLE", &["New"]));

        assert!(file.ends_with(&end), "{case}");
    }
}

#[test]
fn a_leading_tags_own_footer_is_not_a_tag_at_the_end() {
    assert!(!has_id3v2_at_end(&appended(&text("TIT2", "T"))));
}

#[test]
fn the_ape_walk_takes_the_header_and_size_from_the_footer() {
    let footer = |size: u32, flags: u32| {
        let fields = [2000, size, 0, flags].map(u32::to_le_bytes).concat();
        [b"APETAGEX".as_slice(), &fields, &[0; 8]].concat()
    };
    let before = [0; 80];
    for (size, flags, left) in [
        (32, 0, Some(80)),
        (40, 0, Some(72)),
        (40, 0x8000_0000, Some(40)),
        (31, 0, None),
        (113, 0, None),
        (u32::MAX, 0x8000_0000, None),
    ] {
        let bytes = [&before[..], &footer(size, flags)].concat();
        assert_eq!(walk::without_ape(&bytes), left, "{size} {flags:#x}");
    }
    assert_eq!(walk::without_ape(&before), None);
}

proptest! {
    #[test]
    fn the_end_of_any_bytes_can_be_walked(
        bytes in prop::collection::vec(any::<u8>(), 0..200),
        mark in prop_oneof![Just(&b"3DI"[..]), Just(&b"TAG"[..]), Just(&b"APETAGEX"[..])],
        tail in prop::collection::vec(any::<u8>(), 0..140),
    ) {
        has_id3v2_at_end(&bytes);
        let marked = [&bytes, mark, &tail].concat();
        has_id3v2_at_end(&marked);
        if let Ok(end) = walk::end_tags(&marked) {
            prop_assert!(end.before <= marked.len());
        }
    }

    #[test]
    fn an_appended_tag_is_found_behind_any_id3v1_and_ape_tags(
        frames in prop::collection::vec(any::<u8>(), 0..200),
        after in prop::collection::vec(any::<Option<[u8; 4]>>(), 0..4),
    ) {
        // `None` is an APE tag, and `Some` an `ID3v1` tag with that year.
        let after = after.into_iter().map(|year| year.map_or_else(ape, id3v1));
        let original = [b"audio".to_vec(), appended(&frames)]
            .into_iter()
            .chain(after)
            .collect::<Vec<_>>()
            .concat();

        prop_assert!(has_id3v2_at_end(&original));
    }
}

#[test]
fn a_comment_symphonia_does_not_give_is_refused() {
    for comment in ["COVERART=abc", "coverart=", "CHAPTER001=00:00:00.000"] {
        let original = flac(&[b"TITLE=T", comment.as_bytes()]);

        let error = refused(&original, &own(&original));

        assert!(
            matches!(error, WriteError::WouldLose { .. }),
            "{comment}: {error}"
        );
    }
    let original = bytes("cover-in-comment.flac");
    let error = refused(&original, &own(&original));
    assert!(
        matches!(&error, WriteError::WouldLose { what, .. } if what.contains("METADATA_BLOCK_PICTURE")),
        "{error}"
    );
}

#[test]
fn a_comment_block_that_cannot_be_walked_is_not_strict() {
    let mut original = flac(&[b"TITLE=T"]);
    let at = original
        .windows(7)
        .position(|window| window == b"TITLE=T")
        .expect("the comment is there");
    // One comment more than the block holds.
    original[at - 8] = 2;
    let before = parse(&flac(&[b"TITLE=T"]));

    let error = rewrite(
        &mut Cursor::new(original),
        &before,
        &writable(&Tags::default()),
    )
    .expect_err("it is refused");

    assert!(matches!(error, WriteError::NotStrict { .. }), "{error}");
}

#[test]
fn what_the_two_parsers_read_differently_is_refused() {
    let tdat = |value: &str| frame(3, "TDAT", &[b"\0".as_slice(), value.as_bytes()].concat());
    let year = frame(3, "TYER", b"\x001999");
    for (original, expected) in [
        (bytes("corrupt-frame.mp3"), "ARTIST"),
        (mp3(3, &[year, tdat("9999")]), "DATE"),
    ] {
        let error = refused(&original, &Tags::default());

        assert!(
            matches!(&error, WriteError::ReadersDiffer { field, .. } if field.as_str() == expected)
                || matches!(error, WriteError::NotStrict { .. }),
            "{expected}: {error}"
        );
    }
}

#[test]
fn a_frame_aeri_cannot_write_is_left_and_editing_it_is_refused() {
    let lyrics = frame(4, "USLT", b"\x03eng\0la la");
    let original = mp3(4, &[text("TIT2", "T"), lyrics]);

    let (file, _) = written(&original, &with(&own(&original), "TITLE", &["New"]));
    let error = refused(&original, &with(&own(&original), "USLT", &["other"]));

    assert_eq!(values(&own(&file), "USLT"), ["la la"]);
    assert!(
        matches!(&error, WriteError::ReadBack { field, .. } if field.as_str() == "USLT"),
        "{error}"
    );
}

#[test]
fn editing_a_url_or_a_list_of_people_is_refused() {
    let url = frame(4, "WOAR", b"http://aeri.example/");
    let described = frame(4, "WXXX", b"\x03home\0http://aeri.example/");
    let people = frame(4, "TIPL", b"\x03producer\0Someone");
    for held in [url, described, people] {
        let original = mp3(4, &[text("TIT2", "T"), held]);
        let tags = own(&original);
        let (name, _) = tags
            .iter()
            .find(|(name, _)| name.as_str() != "TITLE")
            .expect("the frame reads as a field");

        let error = refused(&original, &with(&tags, name.as_str(), &["other"]));

        assert!(
            matches!(&error, WriteError::ReadBack { field, .. } if field == name),
            "{name:?}: {error}"
        );
    }
}

#[test]
fn verify_names_the_field_frame_or_picture_that_differs() {
    let original = bytes("id3v24-unread-frames.mp3");
    let before = parse(&original);
    let tags = writable(&before.read.track.tags);
    let error = |after: &Contents| {
        verify(&before, after, &tags, &[])
            .expect_err("they differ")
            .to_string()
    };

    let mut tag = parse(&original);
    tag.read.track.tags = with(&before.read.track.tags, "TITLE", &["Other"]);
    assert!(error(&tag).contains("TITLE"), "{}", error(&tag));

    let mut rest = parse(&original);
    let gone = rest.rest.remove(0);
    assert!(error(&rest).contains(&gone.key), "{}", error(&rest));

    let mut added = parse(&original);
    added.rest.push(Rest {
        key: "ZZZZ".to_owned(),
        ..gone
    });
    assert!(error(&added).contains("ZZZZ"), "{}", error(&added));

    let mut picture = parse(&original);
    picture.pictures.clear();
    assert!(error(&picture).contains("a picture"), "{}", error(&picture));
}

#[test]
fn check_reads_the_file_and_leaves_it_alone() {
    let directory = tempfile::tempdir().expect("the directory is made");
    for name in [
        "id3v23-legacy.mp3",
        "flac-picard-totals.flac",
        "invalid-utf8.flac",
    ] {
        let path = directory.path().join(name);
        fs_err::copy(fixture(name), &path).expect("the fixture is copied");
        let stamp =
            || FileStamp::of(&fs_err::metadata(&path).expect("it is there")).expect("stamp");
        let planned = stamp();
        let tags = read_track(&path).expect("it reads").track.tags;
        let tags = writable(&with(&tags, "ARTIST", &["A"]));

        let result = check(&path, planned, &tags);

        match name {
            "invalid-utf8.flac" => {
                assert!(
                    matches!(result, Err(WriteError::NotStrict { .. })),
                    "{result:?}"
                );
            }
            _ => assert!(result.is_ok(), "{name}: {result:?}"),
        }
        assert!(
            fs_err::read(&path).expect("it reads") == bytes(name),
            "{name}"
        );
        assert_eq!(stamp(), planned, "{name}");
    }
}

#[test]
fn check_refuses_a_file_that_changed_is_missing_or_is_neither_format() {
    let path = fixture("no-tags.mp3");
    let stamp = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("stamp");
    let tags = writable(&Tags::default());
    let stale = FileStamp {
        size: stamp.size + 1,
        ..stamp
    };
    let readme = fixture("README.md");
    let readme_stamp = FileStamp::of(&fs_err::metadata(&readme).expect("there")).expect("stamp");

    assert!(matches!(
        check(&path, stale, &tags),
        Err(WriteError::Changed { .. })
    ));
    assert!(matches!(
        check(&fixture("missing.mp3"), stamp, &tags),
        Err(WriteError::Io { .. })
    ));
    assert!(matches!(
        check(&readme, readme_stamp, &tags),
        Err(WriteError::Unsupported { .. })
    ));
}

fn walked(version: u8, flags: u8, body: &[u8]) -> Option<Vec<String>> {
    let frames = walk::frames(&tag(version, flags, body)).ok()?;
    Some(frames.into_iter().map(|frame| frame.written).collect())
}

#[test]
fn the_frame_walk_reads_every_header_form() {
    let two = |version| {
        [
            frame(version, "AAAA", b"x"),
            frame(version, "BBBB", &[0xFF; 200]),
        ]
        .concat()
    };
    let ids = Some(vec!["AAAA".to_owned(), "BBBB".to_owned()]);

    assert_eq!(walked(3, 0, &two(3)), ids);
    assert_eq!(walked(4, 0, &two(4)), ids);
    assert_eq!(walked(4, 0, &[two(4), vec![0; 20]].concat()), ids);
    assert_eq!(
        walked(2, 0, &frame(2, "TT2", b"x")),
        Some(vec!["TT2".to_owned()])
    );
    // The whole tag unsynchronized: a zero follows each 0xFF, which the sizes leave out.
    let unsynchronized: Vec<u8> = two(3)
        .into_iter()
        .flat_map(|byte| {
            if byte == 0xFF {
                vec![0xFF, 0]
            } else {
                vec![byte]
            }
        })
        .collect();
    assert_eq!(walked(3, 0x80, &unsynchronized), ids);
    let extended_3 = [&[0, 0, 0, 6, 0, 0, 0, 0, 0, 0][..], &two(3)].concat();
    assert_eq!(walked(3, 0x40, &extended_3), ids);
    let extended_4 = [&[0, 0, 0, 6, 1, 0][..], &two(4)].concat();
    assert_eq!(walked(4, 0x40, &extended_4), ids);
}

#[test]
fn the_frame_walk_refuses_what_it_cannot_follow() {
    let whole = frame(4, "AAAA", b"xyz");

    assert_eq!(walked(4, 0, &whole[..whole.len() - 1]), None);
    assert_eq!(walked(4, 0, &whole[..5]), None);
    assert_eq!(walked(4, 0, b"a b \0\0\0\x01\0\0x"), None);
    assert!(walk::frames(&tag(5, 0, &whole)).is_err());
    assert!(walk::frames(b"ID3").is_err());
}

#[test]
fn the_tag_length_counts_header_and_footer() {
    assert_eq!(walk::id3v2_len(&tag(4, 0, &[0; 200])), Some(210));
    assert_eq!(walk::id3v2_len(&tag(4, 0x10, &[0; 200])), Some(220));
    assert_eq!(walk::id3v2_len(&tag(2, 0x10, &[0; 3])), Some(13));
    assert_eq!(walk::id3v2_len(b"fLaC\0\0\0\0\0\0"), None);
}

#[test]
fn the_comment_walk_gives_each_key() {
    let file = flac(&[b"A=1", b"b=2=3", b"bare"]);

    let blocks = walk::comment_blocks(&file).expect("the blocks walk");

    assert_eq!(blocks.len(), 1);
    assert_eq!(
        walk::comment_keys(blocks[0]),
        Some(vec![&b"A"[..], b"b", b"bare"])
    );
    assert_eq!(walk::comment_keys(&[blocks[0], b"x"].concat()), None);
    assert_eq!(walk::comment_keys(&blocks[0][..blocks[0].len() - 1]), None);
    assert_eq!(walk::comment_blocks(&file[..20]), None);
}

proptest! {
    #[test]
    fn the_walks_take_any_bytes(
        version in 0..6u8,
        flags: u8,
        body in prop::collection::vec(any::<u8>(), 0..200),
    ) {
        drop(walk::frames(&tag(version, flags, &body)));
        drop(walk::frames(&body));
        walk::id3v2_len(&body);
        walk::comment_keys(&body);
        walk::comment_blocks(&[b"fLaC".as_slice(), &body].concat());
    }
}

#[test]
fn a_frame_lofty_would_not_write_is_refused() {
    for id in ["CRM", "LNK"] {
        let original = mp3(
            2,
            &[frame(2, "TT2", b"\0T"), frame(2, id, b"\x00123456789012")],
        );

        let error = refused(&original, &own(&original));

        assert!(
            matches!(error, WriteError::WouldLose { .. }),
            "{id}: {error}"
        );
    }
}

#[test]
fn a_frame_symphonia_passes_over_is_refused() {
    // A description, no text, and a language of three NULs.
    let silent = frame(4, "COMM", b"\x03\0\0\0note\0");
    let original = mp3(4, &[text("TALB", "A"), silent]);

    let error = refused(&original, &own(&original));

    assert!(
        matches!(&error, WriteError::WouldLose { what, .. } if what.contains("COMM")),
        "{error}"
    );
}

#[test]
fn every_nameless_user_text_is_kept_or_the_write_is_refused() {
    let one = mp3(4, &[text("TIT2", "T"), user_text("", "one")]);
    let two = mp3(
        4,
        &[
            text("TIT2", "T"),
            user_text("", "one"),
            user_text("", "two"),
        ],
    );

    let (file, _) = written(&one, &with(&own(&one), "TITLE", &["New"]));
    let error = refused(&two, &own(&two));

    assert_eq!(walk::frames(&file).expect("the frames walk").len(), 2);
    assert!(matches!(error, WriteError::WouldLose { .. }), "{error}");
}

#[test]
fn a_user_text_named_as_a_dropped_frame_keeps_every_value() {
    for id in ["TSIZ", "TRDA"] {
        let original = mp3(
            3,
            &[
                frame(3, id, b"\x0010"),
                frame(
                    3,
                    "TXXX",
                    &[b"\0".as_slice(), id.as_bytes(), b"\0keep me"].concat(),
                ),
            ],
        );

        let (file, done) = written(&original, &own(&original));

        assert_eq!(values(&own(&file), id), ["10", "keep me"]);
        assert!(done.contains(&Normalization::FrameDropped { id: id.into() }));
    }
}

#[test]
fn an_empty_frame_or_comment_is_reported_when_it_goes() {
    let frames = mp3(
        4,
        &[
            text("TIT2", "T"),
            text("TALB", ""),
            comment("note", ""),
            user_text("Mood", ""),
        ],
    );
    let comments = flac(&[b"TITLE=T", b"album=", b"album="]);

    let (_, from_mp3) = written(&frames, &own(&frames));
    let (_, from_flac) = written(&comments, &own(&comments));

    assert_eq!(
        said(&from_mp3),
        [
            "empty `TALB` removed",
            "empty `COMM:note` removed",
            "empty `TXXX:Mood` removed",
        ]
    );
    assert_eq!(said(&from_flac), ["empty `album` removed"]);
}

#[test]
fn a_tag_that_is_not_where_lofty_removes_it_is_refused() {
    let first = tag(4, 0, &text("TIT2", "A"));
    let apart = [
        first.clone(),
        vec![0; 8],
        tag(4, 0, &text("TALB", "B")),
        bytes("no-tags.mp3"),
    ];
    let leading = [first, ape(), bytes("no-tags.mp3")];
    for (original, reason) in [
        (apart.concat(), "more than one ID3v2 tag"),
        (leading.concat(), "APE tag at the start"),
    ] {
        let error = refused(&original, &own(&original));

        assert!(
            matches!(&error, WriteError::NotStrict { reason: found, .. } if found.contains(reason)),
            "{reason}: {error}"
        );
    }
}

#[test]
fn an_ape_tag_that_holds_an_id3v1_mark_is_not_cut_as_one() {
    // `TAG` 128 bytes before the end, inside an item of the APE tag.
    let value = [b"TAG".as_slice(), &[b'x'; 93]].concat();
    let length = |n: usize| u32::try_from(n).expect("short").to_le_bytes();
    let item = [&length(value.len())[..], &[0; 4], b"Mood\0", &value].concat();
    let fields = [length(2000), length(item.len() + 32), length(1), [0; 4]].concat();
    let footer = [b"APETAGEX".as_slice(), &fields, &[0; 8]].concat();
    let tagged = mp3(4, &[text("TIT2", "T")]);
    let original = [tagged, item, footer].concat();
    assert!(original[original.len() - 128..].starts_with(b"TAG"));

    let (file, done) = written(&original, &own(&original));

    let length = walk::id3v2_len(&file).expect("it starts with a tag");
    assert!(file[length..] == bytes("no-tags.mp3"), "the audio changed");
    assert_eq!(said(&done), ["APE tag removed"]);
}

/// A file on a disk with no room left.
struct Full(Cursor<Vec<u8>>);

impl io::Read for Full {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.0.read(into)
    }
}

impl io::Seek for Full {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

impl io::Write for Full {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::from_raw_os_error(28))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl lofty::io::Truncate for Full {
    fn truncate(&mut self, _: u64) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(28))
    }
}

impl lofty::io::Length for Full {
    fn len(&self) -> io::Result<u64> {
        lofty::io::Length::len(&self.0)
    }
}

#[test]
fn a_disk_that_is_full_is_not_reported_as_tags_that_cannot_be_written() {
    for name in [
        "id3v23-legacy.mp3",
        "flac-picard-totals.flac",
        "mp3-v1-ape.mp3",
    ] {
        let original = bytes(name);
        let before = parse(&original);
        let tags = writable(&before.read.track.tags);

        let error = rewrite(&mut Full(Cursor::new(original)), &before, &tags)
            .expect_err("nothing can be written");

        assert!(matches!(error, WriteError::Io { .. }), "{name}: {error}");
    }
}

#[test]
fn a_second_write_changes_nothing() {
    let mut written_once = 0;
    for entry in fs_err::read_dir(fixture("")).expect("the fixtures are there") {
        let path = entry.expect("an entry").path();
        let original = fs_err::read(&path).expect("it is read");
        let Ok(before) = contents(Cursor::new(original.clone()), &path) else {
            continue;
        };
        let tags = &before.read.track.tags;
        if WritableTags::try_from(tags).is_err() {
            continue;
        }
        let Ok((first, _)) = run(&original, tags) else {
            continue;
        };
        written_once += 1;

        let (second, done) = written(&first, &own(&first));

        assert_eq!(done, [], "{}", path.display());
        assert!(second == first, "{} changed", path.display());
    }
    assert!(
        written_once > 15,
        "only {written_once} fixtures could be written"
    );
}

fn parsed(version: u8, flags: u8, body: &[u8]) -> Vec<(String, String)> {
    let frames = walk::frames(&tag(version, flags, body)).expect("the frames walk");
    frames
        .into_iter()
        .map(|frame| (frame.written, frame.parsed))
        .collect()
}

fn names<const N: usize>(names: [(&str, &str); N]) -> Vec<(String, String)> {
    names
        .map(|(written, parsed)| (written.to_owned(), parsed.to_owned()))
        .into()
}

#[test]
fn the_frame_walk_names_each_frame_as_lofty_does() {
    let three = |id: &str| [id.as_bytes(), &[0, 0, 0, 0, 1, 0, 0], b"x"].concat();

    assert_eq!(
        parsed(
            2,
            0,
            &[frame(2, "PIC", b"x"), frame(2, "ZZZ", b"x")].concat()
        ),
        names([("PIC", "APIC"), ("ZZZ", "ZZZ")])
    );
    assert_eq!(
        parsed(
            3,
            0,
            &[frame(3, "IPLS", b"x"), frame(3, "TYER", b"x")].concat()
        ),
        names([("IPLS", "TIPL"), ("TYER", "TDRC")])
    );
    assert_eq!(parsed(3, 0, &three("PIC")), names([("PIC", "APIC")]));
    assert_eq!(
        parsed(4, 0, &frame(4, "IPLS", b"x")),
        names([("IPLS", "IPLS")])
    );
}

#[test]
fn the_frame_walk_takes_unsynchronization_and_extended_headers_from_the_version() {
    let ids = Some(vec!["AAAA".to_owned(), "BBBB".to_owned()]);
    for (version, flags) in [(3, 0), (4, 0x80)] {
        let body = [
            frame(version, "AAAA", &[0xFF, 0, 0xFF, 0]),
            frame(version, "BBBB", b"x"),
        ]
        .concat();

        assert_eq!(walked(version, flags, &body), ids, "{version} {flags}");
    }
    assert_eq!(
        walked(2, 0x40, &frame(2, "TT2", b"x")),
        Some(vec!["TT2".to_owned()])
    );
}

#[test]
fn the_frame_walk_reads_sizes_of_more_than_one_byte() {
    for version in [2, 3, 4] {
        let id = if version == 2 { "AAA" } else { "AAAA" };
        let body = [
            frame(version, id, &vec![1; 70_000]),
            frame(version, id, b"x"),
        ]
        .concat();

        assert_eq!(
            walked(version, 0, &body).map(|ids| ids.len()),
            Some(2),
            "{version}"
        );
    }
    assert_eq!(walk::id3v2_len(b"ID3\x04\0\0\0\0\0\x80"), None);
    assert_eq!(
        walk::id3v2_len(b"ID3\x04\0\0\x01\x01\x01\x01"),
        Some(2_113_675)
    );
}

#[test]
fn writing_refuses_to_replace_what_an_encoding_cannot_hold() {
    assert_eq!(
        write_options(),
        WriteOptions::new().lossy_text_encoding(false)
    );
    assert_ne!(write_options(), WriteOptions::new());
}

#[test]
fn a_comparison_that_must_be_exact_refuses_what_only_one_parser_reads() {
    let before = parse(&flac(&[b"TITLE=T", b"ALBUM=A"]));
    let title = [Raw::spelled("TITLE", "T", Origin::Vorbis, 0)];

    assert!(agree(&before, map::VORBIS, &title, false).is_ok());
    let error = agree(&before, map::VORBIS, &title, true).expect_err("ALBUM is not there");

    assert!(
        matches!(&error, WriteError::ReadersDiffer { path, field }
            if path == Path::new("track") && field.as_str() == "ALBUM"),
        "{error}"
    );
}

#[test]
fn a_2_3_tags_list_of_people_keeps_its_names_under_its_2_4_id() {
    let people = frame(3, "IPLS", b"\0producer\0Name\0");
    let original = mp3(3, &[people]);

    let (file, done) = written(&original, &own(&original));

    assert!(
        said(&done).contains(&"`IPLS` renamed to `TIPL`".to_owned()),
        "{done:?}"
    );
    assert_ne!(own(&file).get("TIPL"), [] as [Arc<str>; 0]);
}

#[test]
fn the_frames_2_4_removed_are_reported_whatever_they_hold() {
    let original = mp3(
        3,
        &[frame(3, "EQUA", b"\x10ab"), frame(3, "RVAD", b"\x03\x10ab")],
    );

    let (_, done) = written(&original, &own(&original));

    for id in ["EQUA", "RVAD"] {
        assert!(
            done.contains(&Normalization::FrameDropped { id: id.into() }),
            "{done:?}"
        );
    }
}

#[test]
fn a_date_or_time_that_is_none_is_dropped_and_reported() {
    for id in ["TDAT", "TIME"] {
        let original = mp3(3, &[frame(3, id, b"\0soon")]);

        let (file, done) = written(&original, &own(&original));

        assert!(
            done.contains(&Normalization::FrameDropped { id: id.into() }),
            "{done:?}"
        );
        assert_eq!(own(&file).get(id), [] as [Arc<str>; 0]);
    }
}

#[test]
fn a_replaced_frame_beside_its_successor_is_refused() {
    let original = mp3(
        3,
        &[frame(3, "TORY", b"\x001970"), frame(3, "TDOR", b"\x001980")],
    );

    let error = refused(&original, &own(&original));

    assert!(
        matches!(&error, WriteError::ReadersDiffer { field, .. } if field.as_str() == "TDOR"),
        "{error}"
    );
}

#[test]
fn a_url_frame_filed_with_text_is_left_as_it_is() {
    let original = mp3(
        4,
        &[text("TIT2", "T"), text("WFED", "http://aeri.example/")],
    );

    let (file, _) = written(&original, &with(&own(&original), "TITLE", &["New"]));

    let ids: Vec<String> = parsed_ids(&file);
    assert_eq!(ids.len(), 2, "{ids:?}");
}

fn parsed_ids(file: &[u8]) -> Vec<String> {
    let frames = walk::frames(file).expect("the frames walk");
    frames.into_iter().map(|frame| frame.written).collect()
}

#[test]
fn a_described_comment_keeps_its_description_and_every_comment_its_language() {
    let german = |description: &str| {
        let payload = [b"\x03deu", description.as_bytes(), b"\0Wert"].concat();
        frame(4, "COMM", &payload)
    };
    let original = mp3(4, &[german(""), german("iTunNORM")]);

    let (file, done) = written(&original, &with(&own(&original), "COMMENT", &["neu"]));

    assert_eq!(done, []);
    assert_eq!(values(&own(&file), "ITUNNORM"), ["Wert"]);
    for expected in [b"\x03deu\0neu".as_slice(), b"\x03deuiTunNORM\0Wert"] {
        assert!(
            file.windows(expected.len())
                .any(|window| window == expected)
        );
    }
}

#[test]
fn a_new_timestamp_takes_its_frame_and_tdrc_stays_apart_from_date() {
    let tags: Tags = [("TDEN", "2001"), ("TDRC", "2002")]
        .map(|(name, value)| (FieldName::from(name), Arc::from(value)))
        .into_iter()
        .collect();

    let (file, _) = written(&bytes("no-tags.mp3"), &tags);

    let mut ids = parsed_ids(&file);
    ids.sort();
    assert_eq!(ids, ["TDEN", "TXXX"]);
}

#[test]
fn a_tag_behind_other_bytes_is_refused_whatever_it_holds() {
    let picture = frame(4, "APIC", b"\0image/png\0\x03\0picture");
    let private = frame(4, "PRIV", b"owner\0x");
    for frames in [text("TIT2", "T"), picture, private] {
        let original = [b"junk".to_vec(), mp3(4, &[frames])].concat();

        let error = refused(&original, &own(&original));

        assert!(
            matches!(&error, WriteError::NotStrict { path, .. } if path == Path::new("track")),
            "{error}"
        );
    }
}

#[test]
fn a_2_2_tags_date_frames_become_one_date() {
    let day = [1, 0xFF, 0xFE, b'3', 0, b'1', 0, b'1', 0, b'2', 0];
    let original = mp3(2, &[frame(2, "TYE", b"\x001999"), frame(2, "TDA", &day)]);

    let (file, _) = written(&original, &own(&original));

    assert_eq!(values(&own(&file), "DATE"), ["1999-12-31"]);
}

#[test]
fn only_a_list_of_people_is_reported_as_renamed() {
    let lyrics = frame(3, "USLT", b"\0eng\0words");
    let original = mp3(3, &[text("TIT2", "T"), lyrics]);

    let (_, done) = written(&original, &own(&original));

    assert!(
        !said(&done).iter().any(|change| change.contains("TIPL")),
        "{done:?}"
    );
}

/// A FLAC's metadata blocks as `(type, body)`, then `audio`.
fn blocked(blocks: &[(u8, &[u8])], audio: &[u8]) -> Vec<u8> {
    let mut file = b"fLaC".to_vec();
    for (index, (kind, body)) in blocks.iter().enumerate() {
        let last = if index + 1 == blocks.len() { 0x80 } else { 0 };
        let size = u32::try_from(body.len()).expect("short").to_be_bytes();
        file.extend([&[kind | last], &size[1..], body].concat());
    }
    file.extend_from_slice(audio);
    file
}

#[test]
fn a_flac_may_differ_only_in_padding_comments_and_pictures() {
    let info: (u8, &[u8]) = (0, b"info");
    let application: (u8, &[u8]) = (2, b"app");
    let cuesheet: (u8, &[u8]) = (5, b"cue");
    let original = blocked(&[info, (4, b"old"), application, cuesheet], b"audio");

    let rewritten = blocked(
        &[
            info,
            application,
            cuesheet,
            (4, b"new"),
            (6, b"art"),
            (1, &[0; 8]),
        ],
        b"audio",
    );
    assert_eq!(walk::flac_difference(&original, &rewritten), None);
    let tagged = [tag(4, 0, &[0; 4]), rewritten].concat();
    assert_eq!(walk::flac_difference(&tagged, &original), None);

    let all = [info, application, cuesheet];
    for (case, written, what) in [
        ("audio byte", blocked(&all, b"audiO"), "the audio"),
        ("cut audio", blocked(&all, b"audi"), "the audio"),
        ("longer audio", blocked(&all, b"audio!"), "the audio"),
        (
            "cuesheet",
            blocked(&[info, application, (5, b"cut")], b"audio"),
            "a metadata block",
        ),
        (
            "type",
            blocked(&[info, application, (3, b"cue")], b"audio"),
            "a metadata block",
        ),
        (
            "swapped",
            blocked(&[info, cuesheet, application], b"audio"),
            "a metadata block",
        ),
        (
            "gone",
            blocked(&[info, application], b"audio"),
            "a metadata block",
        ),
        ("no FLAC", b"audio".to_vec(), "a metadata block"),
    ] {
        assert_eq!(
            walk::flac_difference(&original, &written),
            Some(what),
            "{case}"
        );
    }
}

#[test]
fn an_mp3_keeps_everything_after_its_tag_byte_for_byte() {
    let tagged = |frames: &[u8], after: &[u8]| [tag(4, 0, frames), after.to_vec()].concat();
    let original = tagged(b"old", b"audio");

    assert_eq!(
        walk::mp3_difference(&original, &tagged(b"newer", b"audio")),
        None
    );
    assert_eq!(
        walk::mp3_difference(b"audio", &tagged(b"new", b"audio")),
        None
    );
    for written in [
        tagged(b"new", b"audiO"),
        tagged(b"new", b"audi"),
        tagged(b"new", b"audio!"),
        // A tag that says it is longer than the file.
        tag(4, 0, &[0; 8])[..12].to_vec(),
    ] {
        assert_eq!(walk::mp3_difference(&original, &written), Some("the audio"));
    }
}

proptest! {
    #[test]
    fn comparing_any_bytes_does_not_panic(
        original in proptest::collection::vec(any::<u8>(), 0..200),
        written in proptest::collection::vec(any::<u8>(), 0..200),
        header in prop_oneof![Just(&b""[..]), Just(&b"fLaC"[..]), Just(&b"ID3\x04\0\0"[..])],
    ) {
        let original = [header, &original].concat();
        let written = [header, &written].concat();
        let _ = walk::flac_difference(&original, &written);
        let _ = walk::mp3_difference(&original, &written);
    }
}

/// A frame of an `ID3v2.3` or `ID3v2.4` tag in the group `0x80`.
fn grouped(version: u8, id: &str, payload: &[u8]) -> Vec<u8> {
    let mut frame = frame(version, id, &[&[0x80], payload].concat());
    frame[9] = if version == 3 { 0x20 } else { 0x40 };
    frame
}

#[test]
fn a_dropped_group_identifier_names_its_frame() {
    for version in [3, 4] {
        let original = mp3(
            version,
            &[
                grouped(version, "TIT2", b"\x00T"),
                grouped(version, "TALB", b"\x00A"),
            ],
        );
        let tags = with(&own(&original), "TITLE", &["New"]);

        let (file, done) = written(&original, &tags);

        for id in ["TIT2", "TALB"] {
            let change = Normalization::GroupDropped { id: id.into() };
            assert!(done.contains(&change), "2.{version}: {done:?}");
        }
        assert!(said(&done).contains(&"`TIT2` frame's group identifier dropped".to_owned()));
        let (_, again) = written(&file, &own(&file));
        assert_eq!(again, [], "2.{version}");
    }
}

#[test]
fn a_repeated_frames_group_identifier_is_reported_from_whichever_had_it() {
    let original = mp3(4, &[grouped(4, "TPE1", b"\x03One"), text("TPE1", "Two")]);

    let (_, done) = written(&original, &own(&original));

    let change = Normalization::GroupDropped { id: "TPE1".into() };
    assert!(done.contains(&change), "{done:?}");
}

#[test]
fn a_frame_left_as_it_is_keeps_its_group_identifier() {
    let original = mp3(
        4,
        &[
            grouped(4, "TXXX", b"\x03\0nameless"),
            grouped(4, "WOAR", b"https://example.com"),
            text("TIT2", "T"),
        ],
    );
    let tags = with(&own(&original), "TITLE", &["New"]);

    let (_, done) = written(&original, &tags);

    assert_eq!(done, []);
}

#[test]
fn spaces_trimmed_from_a_number_name_its_field() {
    for (id, stored, fields) in [
        ("TRCK", " 3 ", &["TRACKNUMBER"] as &[&str]),
        ("TRCK", "3 / 10", &["TRACKNUMBER", "TOTALTRACKS"]),
        ("TPOS", "1/ 2", &["TOTALDISCS"]),
        ("TRCK", "  ", &["TRACKNUMBER"]),
    ] {
        let original = mp3(4, &[text(id, stored), text("TIT2", "T")]);
        let tags = with(&own(&original), "TITLE", &["New"]);

        let (file, done) = written(&original, &tags);

        let expected: Vec<Normalization> = fields
            .iter()
            .map(|&field| Normalization::NumberTrimmed {
                field: field.into(),
            })
            .collect();
        assert_eq!(done, expected, "{stored:?}");
        let (_, again) = written(&file, &own(&file));
        assert_eq!(again, [], "{stored:?}");
    }
}

#[test]
fn a_padded_number_the_edit_replaces_is_not_reported() {
    let original = mp3(4, &[text("TRCK", " 3 ")]);

    for values in [&["4"] as &[&str], &[]] {
        let tags = with(&own(&original), "TRACKNUMBER", values);

        let (_, done) = written(&original, &tags);

        assert_eq!(done, [], "{values:?}");
    }
}

#[test]
fn a_file_with_neither_a_group_nor_a_padded_number_reports_neither() {
    let original = mp3(4, &[text("TIT2", " T "), text("TRCK", "3/10")]);
    let tags = with(&own(&original), "ALBUM", &["A"]);

    let (_, done) = written(&original, &tags);

    assert_eq!(done, []);
}

#[test]
fn check_and_write_both_report_a_dropped_group_and_a_trimmed_number() {
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join("track.mp3");
    let original = mp3(4, &[grouped(4, "TIT2", b"\x03T"), text("TRCK", " 3 ")]);
    fs_err::write(&path, original).expect("it is written");
    let planned = FileStamp::of(&fs_err::metadata(&path).expect("it is there")).expect("stamp");
    let tags = read_track(&path).expect("it reads").track.tags;
    let tags = writable(&with(&tags, "TITLE", &["New"]));

    let checked = check(&path, planned, &tags).expect("it can be written");
    let written = write(&path, planned, &tags).expect("it is written");

    let expected = [
        "spaces around `TRACKNUMBER` trimmed",
        "`TIT2` frame's group identifier dropped",
    ];
    assert_eq!(said(&checked), expected);
    assert_eq!(said(&written.normalizations), expected);
}

#[test]
fn a_dropped_frames_group_identifier_is_not_reported_again() {
    let original = mp3(
        3,
        &[grouped(3, "TSIZ", b"\x001"), frame(3, "TIT2", b"\x00T")],
    );

    let (_, done) = written(&original, &own(&original));

    assert_eq!(
        done,
        [
            Normalization::Id3v2Upgraded { from_minor: 3 },
            Normalization::ReencodedUtf8,
            Normalization::FrameDropped { id: "TSIZ".into() },
        ]
    );
}

#[test]
fn check_and_write_both_report_a_slash_dropped_before_an_empty_total() {
    for (id, stored, field) in [("TRCK", "3/", "TOTALTRACKS"), ("TPOS", "1/", "TOTALDISCS")] {
        let directory = tempfile::tempdir().expect("the directory is made");
        let path = directory.path().join("track.mp3");
        fs_err::write(&path, mp3(4, &[text(id, stored)])).expect("it is written");
        let planned = FileStamp::of(&fs_err::metadata(&path).expect("it is there")).expect("stamp");
        let tags = read_track(&path).expect("it reads").track.tags;
        let tags = writable(&with(&tags, "TITLE", &["New"]));

        let checked = check(&path, planned, &tags).expect("it can be written");
        let written = write(&path, planned, &tags).expect("it is written");

        let expected = [format!("slash before the empty `{field}` dropped")];
        assert_eq!(said(&checked), expected, "{id}");
        assert_eq!(said(&written.normalizations), expected, "{id}");
        let planned = FileStamp::of(&fs_err::metadata(&path).expect("it is there")).expect("stamp");
        let tags = writable(&read_track(&path).expect("it reads").track.tags);
        let checked = check(&path, planned, &tags).expect("it can be written");
        let again = write(&path, planned, &tags).expect("it is written");
        assert_eq!(said(&checked), [] as [&str; 0], "{id}");
        assert_eq!(said(&again.normalizations), [] as [&str; 0], "{id}");
    }
}

#[test]
fn a_slash_dropped_before_an_empty_total_is_reported_once() {
    for (stored, fields) in [
        (
            "/",
            &["slash before the empty `TOTALTRACKS` dropped"] as &[&str],
        ),
        (
            "3/ ",
            &[
                "spaces around `TOTALTRACKS` trimmed",
                "slash before the empty `TOTALTRACKS` dropped",
            ],
        ),
    ] {
        let original = mp3(4, &[text("TRCK", stored), text("TIT2", "T")]);
        let tags = with(&own(&original), "TITLE", &["New"]);

        let (file, done) = written(&original, &tags);

        assert_eq!(said(&done), fields, "{stored:?}");
        let (_, again) = written(&file, &own(&file));
        assert_eq!(again, [], "{stored:?}");
    }
}

#[test]
fn a_number_without_a_slash_or_a_total_the_edit_adds_reports_no_slash() {
    for (id, stored, field, value) in [
        ("TRCK", "3", "TITLE", "New"),
        ("TPOS", "1", "TITLE", "New"),
        ("TRCK", "3/", "TOTALTRACKS", "10"),
    ] {
        let original = mp3(4, &[text(id, stored)]);
        let tags = with(&own(&original), field, &[value]);

        let (_, done) = written(&original, &tags);

        assert_eq!(done, [], "{id} {stored:?}");
    }
}

/// `original`, whose `ID3v2` tag says it is `more` bytes longer than it is.
fn overstated(original: &[u8], more: usize) -> Vec<u8> {
    let declared = walk::id3v2_len(original).expect("it starts with a tag") - 10 + more;
    [&original[..6], &syncsafe(declared), &original[10..]].concat()
}

/// Both a check and a write refuse `original` for what follows the frames, and leave it as it was.
fn refused_for_what_follows_its_frames(original: &[u8], name: &str) {
    refused_unchanged(original, name, "zero padding");
}

/// Both a check and a write refuse `original` for a reason holding `why`, and leave it as it was.
fn refused_unchanged(original: &[u8], name: &str, why: &str) {
    let directory = tempfile::tempdir().expect("the directory is made");
    let path = directory.path().join(name);
    fs_err::write(&path, original).expect("it is written");
    let planned = FileStamp::of(&fs_err::metadata(&path).expect("there")).expect("stamp");
    let tags = writable(&with(&own(original), "ALBUM", &["X"]));

    for error in [
        check(&path, planned, &tags).map(drop),
        write(&path, planned, &tags).map(drop),
    ] {
        assert!(
            matches!(
                &error,
                Err(WriteError::NotStrict { reason, .. }) if reason.contains(why)
            ),
            "{error:?}"
        );
    }
    assert!(fs_err::read(&path).expect("it reads") == original);
}

/// An MP3 whose tag of `version` has a title, an album and 64 bytes of padding, and says it
/// reaches 600 bytes into the audio.
fn overstated_mp3(version: u8) -> Vec<u8> {
    let (title, album) = if version == 2 {
        ("TT2", "TAL")
    } else {
        ("TIT2", "TALB")
    };
    let body = [
        frame(version, title, b"\0T"),
        frame(version, album, b"\0A"),
        vec![0; 64],
    ]
    .concat();
    overstated(
        &[tag(version, 0, &body), bytes("no-tags.mp3")].concat(),
        600,
    )
}

#[test]
fn a_2_2_tag_whose_size_reaches_into_the_audio_is_refused() {
    refused_for_what_follows_its_frames(&overstated_mp3(2), "track.mp3");
}

#[test]
fn a_2_3_tag_whose_size_reaches_into_the_audio_is_refused() {
    refused_for_what_follows_its_frames(&overstated_mp3(3), "track.mp3");
}

#[test]
fn a_2_4_tag_whose_size_reaches_into_the_audio_is_refused() {
    refused_for_what_follows_its_frames(&overstated_mp3(4), "track.mp3");
}

#[test]
fn a_tag_of_padding_alone_whose_size_reaches_into_the_audio_is_refused() {
    let original = [tag(4, 0, &[0; 64]), bytes("no-tags.mp3")].concat();
    refused_for_what_follows_its_frames(&overstated(&original, 600), "track.mp3");
}

/// The tag covers one FLAC and ends where another begins, so only the second reads.
#[test]
fn a_flacs_id3v2_tag_whose_size_reaches_over_audio_is_refused() {
    let flac = flac(&[b"TITLE=T"]);
    let body = [text("TIT2", "T"), vec![0; 64]].concat();
    let original = [tag(4, 0, &body), flac.clone(), flac.clone()].concat();
    refused_for_what_follows_its_frames(&overstated(&original, flac.len()), "track.flac");
}

#[test]
fn a_tag_with_zero_padding_is_written_with_the_audio_byte_for_byte() {
    let audio = bytes("no-tags.mp3");
    for (version, title) in [(2, "TT2"), (3, "TIT2"), (4, "TIT2")] {
        let body = [frame(version, title, b"\0T"), vec![0; 64]].concat();
        let original = [tag(version, 0, &body), audio.clone()].concat();

        let (file, _) = written(&original, &with(&own(&original), "ALBUM", &["X"]));

        let length = walk::id3v2_len(&file).expect("it starts with a tag");
        assert!(file[length..] == audio, "{version}");
    }
}

const MISPLACED: &str = "does not start where its tags end";

/// `no-tags.flac`, whose last metadata block is one of `kind` holding `body`, and says it is `more`
/// bytes longer than it is.
fn overstated_block(kind: u8, body: &[u8], more: usize) -> Vec<u8> {
    let base = bytes("no-tags.flac");
    let length = u32::try_from(body.len() + more)
        .expect("short")
        .to_be_bytes();
    let header = [&[0x80 | kind], &length[1..]].concat();
    [&base[..4], &[0], &base[5..42], &header, body, &base[42..]].concat()
}

/// A front cover of a few bytes, as a `PICTURE` block holds it.
fn picture() -> Vec<u8> {
    let number = u32::to_be_bytes;
    let (mime, data) = (b"image/png".as_slice(), b"\x89PNG".as_slice());
    [
        &number(3),
        &number(9),
        mime,
        &number(0),
        &number(1),
        &number(1),
        &number(24),
        &number(0),
        &number(4),
        data,
    ]
    .concat()
}

/// An MP3 with a title and a last frame of `id`, whose tag and last frame both say they reach 600
/// bytes into the audio.
fn overstated_last_frame(id: &str, payload: &[u8]) -> Vec<u8> {
    let size = syncsafe(payload.len() + 600);
    let last = [id.as_bytes(), &size, &[0, 0], payload].concat();
    let body = [text("TIT2", "T"), last].concat();
    overstated(&[tag(4, 0, &body), bytes("no-tags.mp3")].concat(), 600)
}

#[test]
fn a_footer_flag_without_a_footer_is_refused() {
    let original = [tag(4, 0x10, &text("TIT2", "T")), bytes("no-tags.mp3")].concat();
    refused_unchanged(&original, "track.mp3", MISPLACED);
}

#[test]
fn a_picture_block_that_reaches_into_the_audio_is_refused() {
    refused_unchanged(
        &overstated_block(6, &picture(), 200),
        "track.flac",
        MISPLACED,
    );
}

#[test]
fn a_padding_block_that_reaches_into_the_audio_is_refused() {
    refused_unchanged(&overstated_block(1, &[0; 64], 600), "track.flac", MISPLACED);
}

#[test]
fn an_application_block_that_reaches_into_the_audio_is_refused() {
    refused_unchanged(&overstated_block(2, b"test", 600), "track.flac", MISPLACED);
}

/// A header is there, but not the first frame's.
#[test]
fn a_block_that_reaches_exactly_to_the_second_frame_is_refused() {
    // The fixture's first frame is 359 bytes long.
    refused_unchanged(&overstated_block(1, &[0; 64], 359), "track.flac", MISPLACED);
}

/// The reader refuses this one itself: nothing is left that it can take for audio.
#[test]
fn a_block_that_reaches_over_all_the_audio_is_refused() {
    let audio = bytes("no-tags.flac").len() - 42;
    let original = overstated_block(1, &[0; 64], audio);

    let error = check_bytes(&original).expect_err("it is refused");

    assert!(matches!(error, WriteError::NotStrict { .. }), "{error:?}");
}

#[test]
fn an_rvad_frame_that_reaches_into_the_audio_is_refused() {
    let original = overstated_last_frame("RVAD", b"\0\x10");
    refused_unchanged(&original, "track.mp3", MISPLACED);
}

#[test]
fn a_private_frame_that_reaches_into_the_audio_is_refused() {
    let original = overstated_last_frame("PRIV", b"o\0x");
    refused_unchanged(&original, "track.mp3", MISPLACED);
}

#[test]
fn a_picture_frame_that_reaches_into_the_audio_is_refused() {
    let original = overstated_last_frame("APIC", b"\0image/png\0\x03\0\x89PNG");
    refused_unchanged(&original, "track.mp3", MISPLACED);
}

/// An MPEG frame of `length` bytes, silent but for its header.
fn mpeg(header: [u8; 4], length: usize) -> Vec<u8> {
    [header.as_slice(), &vec![0; length - 4]].concat()
}

#[test]
fn mpeg_frames_of_every_version_are_followed_by_their_lengths() {
    for (header, length) in [
        // MPEG-1, 128 kbit/s at 44.1 kHz, without and with a padding byte.
        ([0xFF, 0xFB, 0x90, 0x00], 417),
        ([0xFF, 0xFB, 0x92, 0x00], 418),
        // MPEG-2, 64 kbit/s at 22.05 kHz, one channel.
        ([0xFF, 0xF3, 0x80, 0xC0], 208),
        // MPEG-2.5, 32 kbit/s at 8 kHz, with a CRC.
        ([0xFF, 0xE2, 0x48, 0xC0], 288),
    ] {
        let frame = mpeg(header, length);
        for count in 1..=4 {
            assert!(
                walk::starts_with_mpeg_frames(&frame.repeat(count)),
                "{header:x?}, {count}"
            );
        }
    }
}

#[test]
fn bytes_that_are_not_frames_one_after_another_do_not_start_the_audio() {
    let frame = mpeg([0xFF, 0xFB, 0x90, 0x00], 417);
    let mono = mpeg([0xFF, 0xFB, 0x90, 0xC0], 417);
    for (name, audio) in [
        ("nothing", Vec::new()),
        ("a free bit rate", mpeg([0xFF, 0xFB, 0x00, 0x00], 417)),
        ("layer II", mpeg([0xFF, 0xFD, 0x90, 0x00], 417)),
        ("a cut frame", frame[..416].to_vec()),
        ("junk after one", [frame.clone(), vec![0; 8]].concat()),
        ("junk after two", [frame.repeat(2), vec![0; 8]].concat()),
        ("another stream", [frame.clone(), mono].concat()),
    ] {
        assert!(!walk::starts_with_mpeg_frames(&audio), "{name}");
    }
}

#[test]
fn junk_or_zeros_between_a_tag_and_its_audio_are_refused() {
    for byte in [0, 7] {
        let title = tag(4, 0, &text("TIT2", "T"));
        let original = [title, vec![byte; 8], bytes("no-tags.mp3")].concat();
        refused_unchanged(&original, "track.mp3", MISPLACED);
    }
}
