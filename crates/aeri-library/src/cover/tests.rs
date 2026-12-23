use std::ffi::OsStr;

use super::*;
use crate::testing::World;

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F'];
const JXL_CODESTREAM: &[u8] = &[0xFF, 0x0A, 0x00];
const JXL_CONTAINER: &[u8] = &[
    0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A, 1, 2,
];

fn fixture_png() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cover-embedded.flac");
    let bytes = fs_err::read(path).expect("the fixture is there");
    let start = bytes
        .windows(8)
        .position(|window| window == b"\x89PNG\r\n\x1a\n")
        .expect("the fixture holds a PNG");
    bytes[start..]
        .windows(8)
        .position(|window| window == b"IEND\xAE\x42\x60\x82")
        .map(|end| bytes[start..start + end + 8].to_vec())
        .expect("the PNG ends")
}

fn found(world: &World, track: &Path) -> Option<Cover> {
    find(track).unwrap_or_else(|error| panic!("{} fails: {error}", world.music().display()))
}

#[test]
fn an_image_is_known_by_its_first_bytes() {
    assert_eq!(CoverFormat::sniff(JPEG), Some(CoverFormat::Jpeg));
    assert_eq!(
        CoverFormat::sniff(b"\x89PNG\r\n\x1a\nrest"),
        Some(CoverFormat::Png)
    );
    assert_eq!(CoverFormat::sniff(JXL_CODESTREAM), Some(CoverFormat::Jxl));
    assert_eq!(CoverFormat::sniff(JXL_CONTAINER), Some(CoverFormat::Jxl));
}

#[test]
fn anything_else_is_not_an_image_aeri_knows() {
    for bytes in [
        &b""[..],
        b"\xFF",
        b"\xFF\xD8",
        b"\x89PNG",
        b"GIF89a",
        b"RIFF....WEBP",
        b"not an image",
        &[0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L'][..],
    ] {
        assert_eq!(CoverFormat::sniff(bytes), None, "{bytes:?}");
    }
}

#[test]
fn candidates_are_ordered_by_name_then_extension_without_regard_to_case() {
    let names = [
        "Folder.PNG",
        "cover.jxl",
        "front.jpg",
        "notes.txt",
        "cover.jpg",
        "cover",
        "cover.jpeg",
        "backcover.jpg",
        "COVER.png",
    ];

    let ordered = candidates(names.iter().map(OsStr::new));

    assert_eq!(
        ordered,
        [
            "cover.jpg",
            "cover.jxl",
            "COVER.png",
            "Folder.PNG",
            "front.jpg"
        ]
    );
}

#[test]
fn an_embedded_front_cover_is_found_in_flac_and_in_mp3() {
    let world = World::new();
    let png = fixture_png();

    for (fixture, to) in [
        ("cover-embedded.flac", "a.flac"),
        ("cover-embedded.mp3", "a.mp3"),
    ] {
        let track = world.put(fixture, to);

        let cover = found(&world, &track).expect("a cover");

        assert_eq!(cover.format, CoverFormat::Png, "{fixture}");
        assert_eq!(&*cover.bytes, png.as_slice(), "{fixture}");
    }
}

#[test]
fn an_embedded_front_cover_is_found_in_an_id3v22_tag() {
    let world = World::new();
    let track = world.put("id3v22.mp3", "a.mp3");

    let cover = found(&world, &track).expect("a cover");

    assert_eq!(cover.format, CoverFormat::Png);
    assert_eq!(&*cover.bytes, fixture_png().as_slice());
}

#[test]
fn a_picture_marked_as_anything_but_the_front_cover_is_not_the_cover() {
    let world = World::new();
    let track = world.put("cover-back-only.flac", "a.flac");

    assert_eq!(found(&world, &track), None);
}

#[test]
fn a_track_with_no_picture_has_none() {
    let world = World::new();
    let track = world.put("no-tags.flac", "a.flac");

    assert_eq!(found(&world, &track), None);
}

#[test]
fn an_image_file_beside_a_track_without_a_picture_is_its_cover() {
    for (name, bytes, format) in [
        ("cover.jpg", JPEG, CoverFormat::Jpeg),
        ("Folder.JXL", JXL_CONTAINER, CoverFormat::Jxl),
        ("front.png", b"\x89PNG\r\n\x1a\n..", CoverFormat::Png),
    ] {
        let world = World::new();
        let track = world.put("no-tags.mp3", "a.mp3");
        fs_err::write(world.music().join(name), bytes).expect("the image is written");

        let cover = found(&world, &track).expect("a cover");

        assert_eq!(cover.format, format, "{name}");
        assert_eq!(&*cover.bytes, bytes, "{name}");
    }
}

#[test]
fn the_embedded_cover_wins_over_a_file() {
    let world = World::new();
    let track = world.put("cover-embedded.flac", "a.flac");
    fs_err::write(world.music().join("cover.jpg"), JPEG).expect("the image is written");

    let cover = found(&world, &track).expect("a cover");

    assert_eq!(cover.format, CoverFormat::Png);
}

#[test]
fn a_file_that_is_not_an_image_is_passed_over_for_the_next_candidate() {
    let world = World::new();
    let track = world.put("no-tags.flac", "a.flac");
    fs_err::write(world.music().join("cover.jpg"), b"just text").expect("the file is written");
    fs_err::write(world.music().join("folder.png"), b"\x89PNG\r\n\x1a\n..")
        .expect("the image is written");

    let cover = found(&world, &track).expect("a cover");

    assert_eq!(cover.format, CoverFormat::Png);
}

#[test]
fn the_size_limit_is_sixteen_mebibytes() {
    assert_eq!(MAX_COVER_BYTES, 16_777_216);
}

#[test]
fn a_file_exactly_at_the_size_limit_is_read() {
    let world = World::new();
    let track = world.put("no-tags.flac", "a.flac");
    let mut exact = JPEG.to_vec();
    exact.resize(MAX_COVER_BYTES, 0);
    fs_err::write(world.music().join("cover.jpg"), &exact).expect("the image is written");

    let cover = found(&world, &track).expect("the file is the cover");

    assert_eq!(cover.format, CoverFormat::Jpeg);
}

#[test]
fn a_file_over_the_size_limit_is_skipped() {
    let world = World::new();
    let track = world.put("no-tags.flac", "a.flac");
    let mut big = JPEG.to_vec();
    big.resize(MAX_COVER_BYTES + 1, 0);
    fs_err::write(world.music().join("cover.jpg"), &big).expect("the image is written");

    assert_eq!(found(&world, &track), None);
}

#[test]
fn a_track_that_is_not_there_is_an_error_naming_it() {
    let world = World::new();
    let track = world.music().join("gone.flac");

    let error = find(&track).expect_err("the file is not there");

    assert!(error.to_string().contains("gone.flac"), "{error}");
}

#[test]
fn a_png_cover_with_an_overflowing_chunk_length_is_an_error() {
    let world = World::new();
    let track = world.put("png-cover-overflow.mp3", "a.mp3");

    let error = find(&track).expect_err("the tag is damaged");

    assert!(
        matches!(error, CoverError::Read(ReadError::Corrupt { .. })),
        "{error:?}"
    );
}

#[tokio::test]
async fn the_cover_is_read_off_the_calling_thread() {
    let world = World::new();
    let track = world.put("cover-embedded.mp3", "a.mp3");

    let cover = cover(track).await.expect("it is read").expect("a cover");

    assert_eq!(cover.format, CoverFormat::Png);
}

#[test]
fn a_flacs_own_picture_is_read_past_an_id3v2_tag_in_front() {
    let world = World::new();
    let track = world.put("flac-with-id3v2.flac", "a.flac");

    let cover = found(&world, &track).expect("a cover");

    assert_eq!(*cover.bytes, fixture_png()[..]);
}
