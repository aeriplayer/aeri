use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use aeri_core::{FileStamp, Tags};
use proptest::prelude::*;

use crate::read::read_track;
use crate::testing::fixture;
use crate::write::check::ends::{AUDIO, check_from};
use crate::write::check::{check_file, in_memory};
use crate::write::{Normalization, OtherTag, WritableTags, WriteError, check, walk};

/// Counts the bytes that are read.
struct Counted {
    file: Cursor<Vec<u8>>,
    read: usize,
}

impl Read for Counted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        self.read += read;
        Ok(read)
    }
}

impl Seek for Counted {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

/// The tags of the fixture `name`, which a write accepts, and its bytes.
fn tagged(name: &str) -> (WritableTags, Vec<u8>) {
    let path = fixture(name);
    let tags = read_track(&path).expect("it reads").track.tags;
    let tags = WritableTags::try_from(&tags).expect("they can be written");
    (tags, fs_err::read(path).expect("it reads"))
}

fn id3v1() -> Vec<u8> {
    let mut tag = b"TAG".to_vec();
    tag.resize(128, 0);
    tag
}

#[test]
fn a_large_file_with_ordinary_tags_is_not_read_whole() {
    for name in ["cover-embedded.mp3", "flac-picard-totals.flac"] {
        let (tags, mut bytes) = tagged(name);
        bytes.resize(8 << 20, 0x55);
        bytes.extend(id3v1());
        let mut counted = Counted {
            file: Cursor::new(bytes),
            read: 0,
        };

        check_from(&mut counted, Path::new(name), &tags).expect(name);

        assert!(
            counted.read < 1 << 20,
            "{name}: {} bytes read",
            counted.read
        );
    }
}

/// Checks `bytes` by their ends and whole, and gives the answer the two agree on.
fn agreed(bytes: &[u8], tags: &WritableTags) -> Result<Box<[Normalization]>, WriteError> {
    let path = Path::new("track");
    let whole = in_memory(bytes.to_vec(), path, tags);
    let ends = check_from(&mut Cursor::new(bytes), path, tags);
    assert_eq!(ends, whole);
    whole
}

/// The `ID3v2` tag of an MP3 with tags, and the MPEG frames of one without.
fn mp3() -> (WritableTags, Vec<u8>, Vec<u8>) {
    let (tags, bytes) = tagged("cover-embedded.mp3");
    let tag = bytes[..walk::id3v2_len(&bytes).expect("a tag")].to_vec();
    let plain = fs_err::read(fixture("no-tags.mp3")).expect("it reads");
    let audio = plain[walk::id3v2_len(&plain).unwrap_or(0)..].to_vec();
    (tags, tag, audio)
}

fn flac() -> (WritableTags, Vec<u8>) {
    tagged("flac-picard-totals.flac")
}

fn syncsafe(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| u8::try_from((size >> shift) & 0x7F).expect("seven bits"))
}

/// An `ID3v2.4` tag of one comment of `body` letters, with a footer.
fn appended_id3v2(body: usize) -> Vec<u8> {
    let mut frame = b"TXXX".to_vec();
    frame.extend(syncsafe(body + 3));
    frame.extend([0, 0, 3, b'k', 0]);
    frame.extend(std::iter::repeat_n(b'v', body));
    let tag = |mark: &[u8]| [mark, &[4, 0, 0x10], &syncsafe(frame.len())].concat();
    [tag(b"ID3"), frame.clone(), tag(b"3DI")].concat()
}

/// An APE tag of one item with `value`, whose footer gives a size `off` from the true one.
fn ape(value: &[u8], header: bool, off: i64) -> Vec<u8> {
    let length = u32::try_from(value.len()).expect("short");
    let item = [&length.to_le_bytes()[..], &[0; 4], b"Key\0", value].concat();
    let size = i64::try_from(item.len() + 32).expect("short") + off;
    let size = u32::try_from(size).expect("positive");
    let block = |flags: u32| {
        [
            &b"APETAGEX"[..],
            &2000_u32.to_le_bytes(),
            &size.to_le_bytes(),
            &1_u32.to_le_bytes(),
            &flags.to_le_bytes(),
            &[0; 8],
        ]
        .concat()
    };
    let front = if header {
        block(0xA000_0000)
    } else {
        Vec::new()
    };
    [front, item, block(if header { 0x8000_0000 } else { 0 })].concat()
}

fn lyrics(length: usize) -> Vec<u8> {
    let mut tag = b"LYRICSBEGIN".to_vec();
    tag.resize(length, b'l');
    tag.extend(format!("{length:06}").bytes());
    tag.extend(b"LYRICS200");
    tag
}

/// Several times what is read of either end.
fn filler() -> Vec<u8> {
    vec![0x55; 300_000]
}

#[test]
fn every_fixture_gets_the_answer_its_whole_file_gets() {
    let tags = Tags::default();
    let tags = WritableTags::try_from(&tags).expect("no tags can be written");
    let folder = fixture("");
    for entry in fs_err::read_dir(folder).expect("they are listed") {
        let path = entry.expect("an entry").path();
        if path
            .extension()
            .is_none_or(|end| end != "mp3" && end != "flac")
        {
            continue;
        }
        // Its own tags, where a write takes them, and none.
        let own = read_track(&path)
            .ok()
            .and_then(|read| WritableTags::try_from(&read.track.tags).ok());
        for tags in own.iter().chain([&tags]) {
            let stamp = FileStamp::of(&fs_err::metadata(&path).expect("it is there"))
                .expect("it has a time");
            assert_eq!(
                check_file(&path, tags),
                check(&path, stamp, tags).map(drop),
                "{}",
                path.display()
            );
            // Longer than what is read of the ends, so that the audio between is left out.
            let mut long = fs_err::read(&path).expect("it reads");
            long.extend(filler());
            drop(agreed(&long, tags));
        }
    }
}

/// An APE tag of `size` bytes with the mark of an `ID3v1` tag where one would start, which
/// misleads the walk that says how much of the end to read.
fn misleading_ape(size: usize) -> Vec<u8> {
    // The item's lengths and key, and the footer, take 44 bytes.
    let mut value = vec![b'v'; size - 44];
    let mark = value.len() - 96;
    value[mark..mark + 3].copy_from_slice(b"TAG");
    ape(&value, false, 0)
}

#[test]
fn an_id3v2_tag_at_the_end_that_starts_before_what_is_read_is_refused() {
    let (tags, tag, audio) = mp3();
    let (flac_tags, flac) = flac();
    for (tags, start) in [(tags, [tag, audio].concat()), (flac_tags, flac)] {
        for after in [
            Vec::new(),
            ape(b"v", true, 0),
            misleading_ape(300),
            // Almost all of what is read, so that the tag's footer is not.
            misleading_ape(AUDIO + 128 - 5),
        ] {
            let bytes = [&start[..], &filler(), &appended_id3v2(200_000), &after].concat();

            let answer = agreed(&bytes, &tags);

            assert!(
                matches!(&answer, Err(WriteError::NotStrict { reason, .. }) if reason.contains("ID3v2 tag at the end")),
                "{answer:?}"
            );
        }
    }
}

#[test]
fn a_file_is_read_whole_before_it_is_refused() {
    let (tags, tag, audio) = mp3();
    let bytes = [&tag[..], &tag, &audio, &filler()].concat();
    let length = bytes.len();
    let mut counted = Counted {
        file: Cursor::new(bytes),
        read: 0,
    };

    check_from(&mut counted, Path::new("track"), &tags).expect_err("it has two tags");

    assert!(counted.read >= length, "{} bytes read", counted.read);
}

#[test]
fn large_and_stacked_tags_at_the_end_are_removed_as_from_the_whole_file() {
    let (tags, tag, audio) = mp3();
    let start = [tag, audio.clone(), filler(), audio].concat();
    let large = ape(&vec![b'v'; 200_000], true, 0);
    for end in [
        large.clone(),
        [ape(b"v", false, 0), large, id3v1()].concat(),
        [ape(b"v", true, 0), id3v1(), id3v1()].concat(),
    ] {
        let answer = agreed(&[&start[..], &end].concat(), &tags).expect("it can be written");

        assert!(
            answer.contains(&Normalization::TagRemoved(OtherTag::Ape)),
            "{answer:?}"
        );
    }
}

#[test]
fn a_tag_whose_size_is_wrong_gets_the_answer_its_whole_file_gets() {
    let (tags, tag, audio) = mp3();
    for off in [-40, -1, 1, 40, 70_000, 250_000] {
        for header in [true, false] {
            let end = ape(&[b'v'; 100], header, off);
            let bytes = [&tag[..], &audio, &filler(), &end].concat();

            drop(agreed(&bytes, &tags));
        }
    }
    for size in [tag.len() - 30, tag.len() + 30, 200_000, 500_000] {
        let mut wrong = tag.clone();
        wrong[6..10].copy_from_slice(&syncsafe(size));
        let bytes = [&wrong[..], &audio, &filler()].concat();

        drop(agreed(&bytes, &tags));
    }
}

#[test]
fn metadata_larger_than_the_first_read_is_read_to_its_end_and_no_further_than_needed() {
    // Just short of where a read ends, so that the audio has to be read for on its own.
    let start = 5 * AUDIO - 10;
    let (tags, tag, audio) = mp3();
    let mut padded = tag;
    padded.resize(start, 0);
    padded[6..10].copy_from_slice(&syncsafe(start - 10));
    let (flac_tags, mut flac) = flac();
    // A `PADDING` block after `STREAMINFO`, which starts the file.
    let blocks = flac.len() - walk::flac_audio(&flac).expect("its blocks").len();
    let body = start - blocks - 4;
    let length = u32::try_from(body).expect("short").to_be_bytes();
    let padding = [&[1][..], &length[1..], &vec![0; body]].concat();
    flac.splice(42..42, padding);

    for (tags, mut bytes) in [(tags, [padded, audio].concat()), (flac_tags, flac)] {
        bytes.resize(8 << 20, 0x55);
        let mut counted = Counted {
            file: Cursor::new(bytes.clone()),
            read: 0,
        };

        check_from(&mut counted, Path::new("track"), &tags).expect("it can be written");
        agreed(&bytes, &tags).expect("it can be written");

        assert!(counted.read < 2 << 20, "{} bytes read", counted.read);
    }
}

/// What a generated file ends with.
fn end_tag() -> impl Strategy<Value = Vec<u8>> {
    let off = prop_oneof![3 => Just(0_i64), 1 => -20..20_i64, 1 => 60_000..90_000_i64];
    let length = prop_oneof![3 => 0..200_usize, 1 => 30_000..150_000_usize];
    prop_oneof![
        Just(id3v1()),
        (length.clone(), any::<bool>(), off, any::<bool>()).prop_map(
            |(length, header, off, tag)| {
                let mut value = vec![b'v'; length];
                // The mark of an `ID3v1` tag, where one would start.
                if tag && length >= 96 {
                    value[length - 96..length - 93].copy_from_slice(b"TAG");
                }
                ape(&value, header, off)
            }
        ),
        length.prop_map(appended_id3v2),
        (11..50_000_usize).prop_map(lyrics),
        Just(b"TAG".to_vec()),
        Just(b"3DI\x04\0\x10\0\x02\0\0".to_vec()),
        Just(b"APETAGEX".to_vec()),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn a_generated_file_gets_the_answer_its_whole_file_gets(
        is_flac in any::<bool>(),
        between in 0..300_000_usize,
        middle in prop::collection::vec(end_tag(), 0..2),
        byte in prop_oneof![Just(0_u8), Just(0x55), Just(b'v')],
        ends in prop::collection::vec(end_tag(), 0..4),
        cut in prop_oneof![4 => Just(0_usize), 1 => 1..200_usize],
    ) {
        let (tags, mut bytes) = if is_flac {
            flac()
        } else {
            let (tags, tag, audio) = mp3();
            (tags, [tag, audio].concat())
        };
        bytes.extend(std::iter::repeat_n(byte, between));
        // Tags that are no tags where they are, with audio behind them.
        for tag in middle {
            bytes.extend(tag);
            bytes.extend(std::iter::repeat_n(byte, between / 2));
        }
        for end in ends {
            bytes.extend(end);
        }
        bytes.truncate(bytes.len() - cut);

        drop(agreed(&bytes, &tags));
    }
}
