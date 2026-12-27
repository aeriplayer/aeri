//! What says that two files hold the same audio, whatever their tags, names and times.
//!
//! A FLAC's header holds the MD5 of its decoded audio. A file without one, such as any MP3, is
//! known by the MD5 of the first 64 KiB of its audio, not counting a tag at either end.

use std::io::{self, Read, Seek, SeekFrom};

use symphonia::core::checksum::Md5;
use symphonia::core::io::Monitor as _;

/// How much of the audio is hashed.
const WINDOW: u64 = 64 * 1024;

/// The identity of a file's audio. Stored with each track, so a change to how it is made needs
/// a migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AudioId(pub(crate) [u8; 16]);

/// The MD5 of the first 64 KiB of audio from `start`, or, when the format does not say where the
/// audio starts, from the end of the `ID3v2` tags and padding in front of it. `None` when there
/// is no audio.
pub(super) fn of_window<R: Read + Seek>(
    reader: &mut R,
    start: Option<u64>,
) -> io::Result<Option<AudioId>> {
    let len = reader.seek(SeekFrom::End(0))?;
    let start = match start {
        Some(start) => start,
        None => after_leading_tags(reader)?,
    };
    let end = before_trailing_tags(reader, len)?;
    let Some(bytes) = end.checked_sub(start).filter(|bytes| *bytes > 0) else {
        return Ok(None);
    };
    reader.seek(SeekFrom::Start(start))?;
    let mut window = Vec::new();
    reader.take(bytes.min(WINDOW)).read_to_end(&mut window)?;
    let mut md5 = Md5::default();
    md5.process_buf_bytes(&window);
    Ok(Some(AudioId(md5.md5())))
}

/// Where the audio can start: past every `ID3v2` tag at the start, and past the zeros that
/// taggers leave after one.
pub(super) fn after_leading_tags<R: Read + Seek>(reader: &mut R) -> io::Result<u64> {
    let mut at = 0;
    let mut block = Vec::new();
    loop {
        reader.seek(SeekFrom::Start(at))?;
        block.clear();
        reader.by_ref().take(4096).read_to_end(&mut block)?;
        if let [b'I', b'D', b'3', _, _, flags, size @ ..] = block.as_slice()
            && let Some(size) = size.get(..4)
        {
            let footer = if flags & 0x10 == 0 { 0 } else { 10 };
            at += 10 + footer + syncsafe(size);
            continue;
        }
        let zeros = block.iter().take_while(|byte| **byte == 0).count();
        if zeros == 0 {
            return Ok(at);
        }
        at += u64::try_from(zeros).unwrap_or(u64::MAX);
    }
}

/// Where the audio ends: before every `ID3v1`, enhanced `ID3v1`, `APEv2`, `Lyrics3v2` and
/// appended `ID3v2.4` tag, in whatever order they are stacked.
pub(crate) fn before_trailing_tags<R: Read + Seek>(reader: &mut R, len: u64) -> io::Result<u64> {
    let mut end = len;
    loop {
        let size = trailing_tag(reader, end)?;
        match end.checked_sub(size) {
            Some(before) if size > 0 => end = before,
            _ => return Ok(end),
        }
    }
}

/// The size of the tag that ends at `end`, or zero.
fn trailing_tag<R: Read + Seek>(reader: &mut R, end: u64) -> io::Result<u64> {
    let mut at = |back: u64, buffer: &mut [u8]| -> io::Result<bool> {
        let Some(from) = end.checked_sub(back) else {
            return Ok(false);
        };
        reader.seek(SeekFrom::Start(from))?;
        reader.read_exact(buffer)?;
        Ok(true)
    };

    // The marks in the last bytes come first: the value of an APE tag, or its header, can hold
    // `TAG` 128 bytes before the end, where only an `ID3v1` tag would be looked for.
    let mut ape = [0; 32];
    if at(32, &mut ape)? && ape.starts_with(b"APETAGEX") {
        // The size counts the items and this footer, not the header its flags may announce.
        let size = u32::from_le_bytes([ape[12], ape[13], ape[14], ape[15]]);
        let header = if ape[23] & 0x80 == 0 { 0 } else { 32 };
        return Ok(u64::from(size) + header);
    }
    let mut lyrics = [0; 15];
    if at(15, &mut lyrics)?
        && lyrics.ends_with(b"LYRICS200")
        && let Some(size) = std::str::from_utf8(&lyrics[..6])
            .ok()
            .and_then(|digits| digits.parse::<u64>().ok())
    {
        return Ok(size + 15);
    }
    let mut footer = [0; 10];
    if at(10, &mut footer)? && footer.starts_with(b"3DI") {
        // Three letters can be part of a comment, so the header the footer leads to is asked too.
        let size = syncsafe(&footer[6..]) + 20;
        let mut header = [0; 3];
        if at(size, &mut header)? && &header == b"ID3" {
            return Ok(size);
        }
    }
    let mut mark = [0; 3];
    if at(128, &mut mark)? && &mark == b"TAG" {
        let mut enhanced = [0; 4];
        let extra = if at(128 + 227, &mut enhanced)? && &enhanced == b"TAG+" {
            227
        } else {
            0
        };
        return Ok(128 + extra);
    }
    Ok(0)
}

/// An `ID3v2` size: seven bits in each byte.
pub(super) fn syncsafe(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |size, byte| size * 128 + u64::from(byte & 0x7F))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use proptest::prelude::*;

    use super::*;

    fn id(bytes: &[u8]) -> Option<AudioId> {
        of_window(&mut Cursor::new(bytes), None).expect("a cursor does not fail")
    }

    fn id3v2(body: usize, footer: bool) -> Vec<u8> {
        let size = [
            0,
            0,
            u8::try_from(body / 128).expect("small"),
            u8::try_from(body % 128).expect("small"),
        ];
        let mut bytes = b"ID3\x04\x00".to_vec();
        bytes.push(if footer { 0x10 } else { 0 });
        bytes.extend(size);
        bytes.extend(std::iter::repeat_n(7, body));
        if footer {
            bytes.extend(b"3DI\x04\x00\x10");
            bytes.extend(size);
        }
        bytes
    }

    fn id3v1() -> Vec<u8> {
        let mut bytes = b"TAG".to_vec();
        bytes.resize(128, b'x');
        bytes
    }

    fn enhanced_id3v1() -> Vec<u8> {
        let mut bytes = b"TAG+".to_vec();
        bytes.resize(227, b'x');
        bytes.extend(id3v1());
        bytes
    }

    /// An `APEv2` tag of `items`, which the walk never looks into.
    fn ape(header: bool, items: &[u8]) -> Vec<u8> {
        let size = u32::try_from(items.len() + 32).expect("small");
        let block = |flags: u32| {
            let mut bytes = b"APETAGEX".to_vec();
            bytes.extend(2000_u32.to_le_bytes());
            bytes.extend(size.to_le_bytes());
            bytes.extend(1_u32.to_le_bytes());
            bytes.extend(flags.to_le_bytes());
            bytes.extend([0; 8]);
            bytes
        };
        let mut bytes = if header {
            block(0xA000_0000)
        } else {
            Vec::new()
        };
        bytes.extend(items);
        bytes.extend(block(if header { 0x8000_0000 } else { 0 }));
        bytes
    }

    fn lyrics() -> Vec<u8> {
        let mut bytes = b"LYRICSBEGININD0000210".to_vec();
        bytes.extend(format!("{:06}", bytes.len()).bytes());
        bytes.extend(b"LYRICS200");
        bytes
    }

    #[test]
    fn a_file_without_audio_has_no_identity() {
        assert_eq!(id(b""), None);
        assert_eq!(id(&id3v2(20, false)), None);
        assert_eq!(id(&[0; 9000]), None);
        assert_eq!(id(&id3v1()), None);
    }

    #[test]
    fn audio_past_the_window_does_not_count() {
        let mut long = vec![3; 70_000];
        let short = vec![3; 65_536];
        long[69_000] = 4;

        assert_eq!(id(&long), id(&short));
        assert_ne!(id(&short), id(&short[1..]));
    }

    #[test]
    fn the_end_of_the_audio_is_not_a_tag_without_its_mark() {
        let audio = [[3; 100].as_slice(), &[0; 4]].concat();
        let mut other = audio.clone();
        other[95] = 4;

        assert_ne!(id(&audio), id(&other));
    }

    #[test]
    fn a_mark_inside_an_ape_tag_is_not_an_id3v1_tag() {
        let sound = [&[0xFF, 0xFB][..], &[3; 5000]].concat();
        // The mark 128 bytes before the end of the tag, in a value.
        let mut value = [5; 200];
        value[200 - 96..][..3].copy_from_slice(b"TAG");
        // A tag of 131 bytes, whose header has the mark there.
        let header_at_the_mark = ape(true, &[5; 67]);
        // And a tag after the APE tag that is too short to move the mark out of it.
        let mut before_lyrics = [5; 200];
        before_lyrics[200 - 96 + lyrics().len()..][..3].copy_from_slice(b"TAG");

        for (what, tags) in [
            ("a value", ape(false, &value)),
            ("a value, with a header", ape(true, &value)),
            ("the header", header_at_the_mark),
            (
                "a value, before a Lyrics3v2 tag",
                [ape(false, &before_lyrics), lyrics()].concat(),
            ),
        ] {
            let file = [sound.as_slice(), &tags].concat();
            let len = u64::try_from(file.len()).expect("small");

            let end = before_trailing_tags(&mut Cursor::new(&file), len).expect("a cursor");

            assert_eq!(end, 5002, "the mark is in {what}");
            assert_eq!(id(&file), id(&sound), "the mark is in {what}");
        }
    }

    #[test]
    fn an_id3v1_comment_that_reads_like_a_footer_is_still_in_an_id3v1_tag() {
        let sound = [&[0xFF, 0xFB][..], &[3; 100]].concat();
        let mut tag = id3v1();
        tag[128 - 10..][..3].copy_from_slice(b"3DI");

        assert_eq!(id(&[sound.as_slice(), &tag].concat()), id(&sound));
    }

    #[test]
    fn an_appended_id3v2_tag_takes_both_its_footer_and_the_header_it_leads_to() {
        // Each has only one of the two, 40 bytes apart, which is what the size of 20 says.
        for (header, footer) in [(b"ID3", b"xyz"), (b"xyz", b"3DI")] {
            let mut sound = [3; 100];
            sound[60..63].copy_from_slice(header);
            sound[90..93].copy_from_slice(footer);
            sound[96..].copy_from_slice(&[0, 0, 0, 20]);

            let end = before_trailing_tags(&mut Cursor::new(&sound), 100).expect("a cursor");

            assert_eq!(end, 100, "{header:?} before {footer:?}");
        }
    }

    proptest! {
        #[test]
        fn tags_and_padding_around_the_audio_do_not_change_its_identity(
            audio in prop::collection::vec(any::<u8>(), 1..300),
            front in prop::collection::vec((0..200_usize, any::<bool>(), 0..5000_usize), 0..3),
            back in prop::collection::vec((0..6_usize, 0..200_usize, 0..3_usize), 0..4),
        ) {
            // Audio that opens or closes like a tag or padding cannot be told from one.
            let mut sound = vec![0xFF, 0xFB];
            sound.extend(audio);
            sound.push(0x55);
            let mut file = Vec::new();
            for (body, footer, zeros) in front {
                file.extend(id3v2(body, footer));
                file.extend(std::iter::repeat_n(0, zeros));
            }
            file.extend(&sound);
            for (tag, items, phase) in back {
                // Wherever 128 bytes before an end falls in them, it can find an `ID3v1` mark.
                let items: Vec<u8> = b"TAG".iter().copied().cycle().skip(phase).take(items).collect();
                file.extend(match tag {
                    0 => id3v1(),
                    1 => enhanced_id3v1(),
                    2 => ape(false, &items),
                    3 => ape(true, &items),
                    4 => lyrics(),
                    _ => id3v2(30, true),
                });
            }

            prop_assert_eq!(id(&file), id(&sound));
        }
    }
}
