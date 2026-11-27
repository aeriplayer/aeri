//! The average bitrate of a file: the bytes of audio in it over its length (ADR 0033).

use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU32;
use std::time::Duration;

const ID3V1_LEN: u64 = 128;

/// The bytes of audio in an MP3 or FLAC file: the file less the tag or metadata blocks at the
/// start and less an `ID3v1` tag at the end. `None` when a FLAC file's metadata is malformed.
pub(super) fn audio_bytes<R: Read + Seek>(reader: &mut R) -> io::Result<Option<u64>> {
    let len = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    let mut head = [0_u8; 10];
    let read = read_up_to(reader, &mut head)?;
    let head = &head[..read];

    let start = if head.starts_with(b"ID3") && head.len() == 10 {
        let footer = if head[5] & 0x10 == 0 { 0 } else { 10 };
        Some(10 + footer + syncsafe(&head[6..10]))
    } else if head.starts_with(b"fLaC") {
        flac_metadata_end(reader)?
    } else {
        Some(0)
    };
    let Some(start) = start else {
        return Ok(None);
    };

    let mut end = len;
    if len >= ID3V1_LEN {
        reader.seek(SeekFrom::Start(len - ID3V1_LEN))?;
        let mut tag = [0_u8; 3];
        reader.read_exact(&mut tag)?;
        if &tag == b"TAG" {
            end = len - ID3V1_LEN;
        }
    }
    Ok(end.checked_sub(start).filter(|bytes| *bytes > 0))
}

/// `bytes` of audio lasting `duration`, in kilobits per second, rounded to the nearest.
pub(super) fn kbps(bytes: u64, duration: Duration) -> Option<NonZeroU32> {
    let nanos = duration.as_nanos();
    if nanos == 0 {
        return None;
    }
    let rate = (u128::from(bytes) * 8_000_000 + nanos / 2) / nanos;
    u32::try_from(rate).ok().and_then(NonZeroU32::new)
}

fn syncsafe(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |size, byte| size * 128 + u64::from(byte & 0x7F))
}

/// Reads up to `buffer.len()` bytes, fewer only at the end of the file.
fn read_up_to<R: Read>(reader: &mut R, buffer: &mut [u8]) -> io::Result<usize> {
    let wanted = u64::try_from(buffer.len()).unwrap_or(u64::MAX);
    let mut chunk = Vec::with_capacity(buffer.len());
    reader.by_ref().take(wanted).read_to_end(&mut chunk)?;
    buffer[..chunk.len()].copy_from_slice(&chunk);
    Ok(chunk.len())
}

/// Where the metadata blocks of a FLAC file end, found by walking their headers.
///
/// `None` when a header is cut short. A block that claims more than the file holds ends the
/// walk at a position past the end, which the caller finds has no audio.
fn flac_metadata_end<R: Read + Seek>(reader: &mut R) -> io::Result<Option<u64>> {
    let mut position = 4_u64;
    loop {
        reader.seek(SeekFrom::Start(position))?;
        let mut header = [0_u8; 4];
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error),
        }
        let block = u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
        position += 4 + block;
        if header[0] & 0x80 != 0 {
            return Ok(Some(position));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn flac(blocks: &[(bool, usize)], audio: usize) -> Vec<u8> {
        let mut bytes = b"fLaC".to_vec();
        for (last, len) in blocks {
            bytes.push(if *last { 0x80 } else { 0 });
            bytes.extend_from_slice(&u32::try_from(*len).expect("small").to_be_bytes()[1..]);
            bytes.extend(std::iter::repeat_n(7, *len));
        }
        bytes.extend(std::iter::repeat_n(9, audio));
        bytes
    }

    fn id3v2(size: usize, flags: u8, audio: usize) -> Vec<u8> {
        let size = u32::try_from(size).expect("small");
        let mut bytes = b"ID3\x04\x00".to_vec();
        bytes.push(flags);
        bytes.extend_from_slice(&[
            ((size >> 21) & 0x7F) as u8,
            ((size >> 14) & 0x7F) as u8,
            ((size >> 7) & 0x7F) as u8,
            (size & 0x7F) as u8,
        ]);
        bytes.extend(std::iter::repeat_n(
            1,
            usize::try_from(size).expect("small"),
        ));
        bytes.extend(std::iter::repeat_n(9, audio));
        bytes
    }

    fn audio(bytes: Vec<u8>) -> Option<u64> {
        audio_bytes(&mut Cursor::new(bytes)).expect("a cursor does not fail")
    }

    #[test]
    fn a_flac_file_is_its_audio_after_the_last_metadata_block() {
        assert_eq!(
            audio(flac(&[(false, 34), (false, 100), (true, 5000)], 700)),
            Some(700)
        );
        assert_eq!(audio(flac(&[(true, 34)], 1)), Some(1));
    }

    #[test]
    fn a_flac_whose_blocks_run_past_the_file_has_no_known_audio() {
        let mut bytes = flac(&[(false, 34), (true, 5000)], 0);
        bytes.truncate(100);

        assert_eq!(audio(bytes), None);
        assert_eq!(audio(b"fLaC".to_vec()), None);
        assert_eq!(audio(flac(&[(true, 34)], 0)), None);
    }

    #[test]
    fn an_mp3_is_its_audio_after_the_id3v2_tag() {
        assert_eq!(audio(id3v2(300, 0, 4000)), Some(4000));
        assert_eq!(audio(id3v2(0, 0, 10)), Some(10));
    }

    #[test]
    fn a_syncsafe_size_uses_seven_bits_per_byte() {
        assert_eq!(audio(id3v2(128, 0, 4000)), Some(4000));
        assert_eq!(audio(id3v2(20_000, 0, 4000)), Some(4000));
    }

    #[test]
    fn an_id3v2_footer_is_not_audio() {
        let mut bytes = id3v2(40, 0x10, 0);
        bytes.extend(std::iter::repeat_n(2, 10));
        bytes.extend(std::iter::repeat_n(9, 500));

        assert_eq!(audio(bytes), Some(500));
    }

    #[test]
    fn an_mp3_without_a_leading_tag_is_all_audio() {
        assert_eq!(
            audio(vec![0xFF, 0xFB, 0x90, 0, 1, 2, 3, 4, 5, 6, 7, 8]),
            Some(12)
        );
        assert_eq!(audio(b"ID3".to_vec()), Some(3));
    }

    #[test]
    fn an_empty_file_has_no_audio() {
        assert_eq!(audio(Vec::new()), None);
    }

    #[test]
    fn an_id3v1_trailer_is_not_audio() {
        let mut bytes = id3v2(10, 0, 1000);
        bytes.extend_from_slice(b"TAG");
        bytes.extend(std::iter::repeat_n(0, 125));
        let mut flac = flac(&[(true, 34)], 1000);
        flac.extend_from_slice(b"TAG");
        flac.extend(std::iter::repeat_n(0, 125));

        assert_eq!(audio(bytes), Some(1000));
        assert_eq!(audio(flac), Some(1000));
    }

    #[test]
    fn a_trailer_that_is_not_an_id3v1_tag_is_audio() {
        let mut bytes = id3v2(10, 0, 1000);
        bytes.extend_from_slice(b"TAX");
        bytes.extend(std::iter::repeat_n(0, 125));

        assert_eq!(audio(bytes), Some(1128));
    }

    #[test]
    fn bitrate_is_bits_over_time_rounded_to_the_nearest_kilobit() {
        assert_eq!(
            kbps(16_000, Duration::from_secs(1)).map(NonZeroU32::get),
            Some(128)
        );
        assert_eq!(
            kbps(1_600, Duration::from_millis(100)).map(NonZeroU32::get),
            Some(128)
        );
        assert_eq!(
            kbps(16_040, Duration::from_secs(1)).map(NonZeroU32::get),
            Some(128)
        );
        assert_eq!(
            kbps(16_070, Duration::from_secs(1)).map(NonZeroU32::get),
            Some(129)
        );
    }

    #[test]
    fn no_bitrate_without_a_length_or_without_audio() {
        assert_eq!(kbps(16_000, Duration::ZERO), None);
        assert_eq!(kbps(0, Duration::from_secs(1)), None);
        assert_eq!(kbps(u64::MAX, Duration::from_nanos(1)), None);
    }

    struct FailsAtFour(Cursor<Vec<u8>>);

    impl Read for FailsAtFour {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.position() == 4 {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                self.0.read(buffer)
            }
        }
    }

    impl Seek for FailsAtFour {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.0.seek(position)
        }
    }

    #[test]
    fn a_flac_cut_inside_a_block_header_has_no_known_audio() {
        assert_eq!(audio(b"fLaC\x00\x00".to_vec()), None);
    }

    #[test]
    fn a_read_error_other_than_the_end_of_the_file_is_returned() {
        let mut reader = FailsAtFour(Cursor::new(flac(&[(true, 34)], 100)));

        let error = audio_bytes(&mut reader).expect_err("the read fails");

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
