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

/// A JPEG's signature, filled with zeroes to `length` bytes.
fn jpeg_of(length: usize) -> Vec<u8> {
    let mut bytes = JPEG.to_vec();
    bytes.resize(length, 0);
    bytes
}

/// An MP3 whose only tag is an `ID3v2.3` one with `image` as its front cover.
fn mp3_with_cover(world: &World, image: &[u8]) -> PathBuf {
    // ISO 8859-1, the media type, "front cover", an empty description.
    let head = b"\0image/jpeg\0\x03\0";
    let size = u32::try_from(head.len() + image.len()).expect("a frame's size fits");
    let frame = [b"APIC", &size.to_be_bytes()[..], &[0, 0], head, image].concat();
    let size = u32::try_from(frame.len()).expect("a tag's size fits");
    assert!(size < 1 << 28, "an ID3v2 tag cannot hold {size} bytes");
    let syncsafe =
        [21, 14, 7, 0].map(|shift| u8::try_from((size >> shift) & 0x7F).expect("seven bits"));
    let audio = fs_err::read(crate::testing::fixture("no-tags.mp3")).expect("the fixture is there");
    assert!(
        !audio.starts_with(b"ID3"),
        "the fixture has no tag of its own"
    );
    let track = world.music().join("a.mp3");
    let bytes = [b"ID3\x03\0\0", &syncsafe[..], &frame, &audio].concat();
    fs_err::write(&track, bytes).expect("the track is written");
    track
}

/// A FLAC whose only metadata is its stream info and `image` as its front cover.
fn flac_with_cover(world: &World, image: &[u8]) -> PathBuf {
    let base = fs_err::read(crate::testing::fixture("no-tags.flac")).expect("the fixture is there");
    let mut audio = 4;
    loop {
        let header = u32::from_be_bytes(*base[audio..].first_chunk().expect("a block header"));
        audio += 4 + (header & 0x00FF_FFFF) as usize;
        if header & 0x8000_0000 != 0 {
            break;
        }
    }
    // "Front cover", with no media type, description, size or colours stated.
    let mut picture = [3_u32, 0, 0, 0, 0, 0, 0].map(u32::to_be_bytes).concat();
    let length = u32::try_from(image.len()).expect("an image's size fits");
    picture.extend(length.to_be_bytes());
    picture.extend(image);
    let length = u32::try_from(picture.len()).expect("a block's size fits");
    assert!(length < 1 << 24, "a FLAC block cannot hold {length} bytes");
    let track = world.music().join("a.flac");
    // The stream info block comes first and is 4 + 34 bytes; type 6 is a picture, here the last.
    let header = (0x8600_0000 | length).to_be_bytes();
    let mut bytes = base[..4 + 4 + 34].to_vec();
    bytes[4] &= 0x7F;
    bytes.extend(header);
    bytes.extend(picture);
    bytes.extend(&base[audio..]);
    fs_err::write(&track, bytes).expect("the track is written");
    track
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
    let exact = jpeg_of(MAX_COVER_BYTES);
    fs_err::write(world.music().join("cover.jpg"), &exact).expect("the image is written");

    let cover = found(&world, &track).expect("the file is the cover");

    assert_eq!(cover.format, CoverFormat::Jpeg);
}

#[test]
fn a_file_over_the_size_limit_is_skipped() {
    let world = World::new();
    let track = world.put("no-tags.flac", "a.flac");
    let big = jpeg_of(MAX_COVER_BYTES + 1);
    fs_err::write(world.music().join("cover.jpg"), &big).expect("the image is written");

    assert_eq!(found(&world, &track), None);
}

#[test]
fn an_embedded_cover_over_the_size_limit_is_skipped() {
    let world = World::new();
    let track = mp3_with_cover(&world, &jpeg_of(MAX_COVER_BYTES + 1));

    let length = found(&world, &track).map(|cover| cover.bytes.len());

    assert_eq!(length, None);
}

#[test]
fn an_embedded_cover_exactly_at_the_size_limit_is_read() {
    let world = World::new();
    let track = mp3_with_cover(&world, &jpeg_of(MAX_COVER_BYTES));

    let length = found(&world, &track).map(|cover| cover.bytes.len());

    assert_eq!(length, Some(MAX_COVER_BYTES));
}

#[test]
fn an_image_file_stands_in_for_an_embedded_cover_over_the_size_limit() {
    let world = World::new();
    let track = mp3_with_cover(&world, &jpeg_of(MAX_COVER_BYTES + 1));
    fs_err::write(world.music().join("cover.png"), b"\x89PNG\r\n\x1a\n..")
        .expect("the image is written");

    let format = found(&world, &track).map(|cover| cover.format);

    assert_eq!(format, Some(CoverFormat::Png));
}

#[test]
fn the_largest_picture_a_flac_block_holds_is_read() {
    // A block's length is 24 bits, and a picture's other fields take at least 32 bytes of it.
    const LARGEST: usize = (1 << 24) - 1 - 32;
    let world = World::new();
    let track = flac_with_cover(&world, &jpeg_of(LARGEST));

    let length = found(&world, &track).map(|cover| cover.bytes.len());

    assert_eq!(length, Some(LARGEST));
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

#[tokio::test]
async fn a_parser_that_panics_on_a_cover_is_an_error() {
    let world = World::new();
    let track = world.put("cover-embedded.mp3", "a.mp3");
    crate::testing::panic_on_read(&track, 0);

    let answer = cover(track).await;

    assert!(matches!(answer, Err(CoverError::Stopped)), "{answer:?}");
}

#[test]
fn a_flacs_own_picture_is_read_past_an_id3v2_tag_in_front() {
    let world = World::new();
    let track = world.put("flac-with-id3v2.flac", "a.flac");

    let cover = found(&world, &track).expect("a cover");

    assert_eq!(*cover.bytes, fixture_png()[..]);
}
