//! The average bitrate of a file: the bytes of audio in it over its length.

use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU32;
use std::time::Duration;

use super::identity::{after_leading_tags, before_trailing_tags, syncsafe};

const ID3V1_LEN: u64 = 128;

/// Where the audio of a file ends and where an `ID3v2` tag at its start does, read from the file's
/// own bytes before a decoder takes it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    id3v2_end: u64,
    audio_end: u64,
    decoder_len: u64,
}

/// The file less its tags at the end, and the end of an `ID3v2` tag at the start. A FLAC is
/// only cut at an `ID3v1` tag: what looks like another may be its own metadata.
pub(super) fn layout<R: Read + Seek>(reader: &mut R) -> io::Result<Layout> {
    let len = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    let mut head = [0_u8; 10];
    let read = read_up_to(reader, &mut head)?;
    let head = &head[..read];

    let id3v2_end = if head.starts_with(b"ID3") && head.len() == 10 {
        let footer = if head[5] & 0x10 == 0 { 0 } else { 10 };
        10 + footer + syncsafe(&head[6..10])
    } else {
        0
    };

    let audio = after_leading_tags(reader)?;
    reader.seek(SeekFrom::Start(audio))?;
    let mut marker = [0_u8; 4];
    let flac = read_up_to(reader, &mut marker)? == marker.len() && &marker == b"fLaC";

    let (audio_end, decoder_len) = if flac {
        let mut audio_end = len;
        if len >= ID3V1_LEN {
            reader.seek(SeekFrom::Start(len - ID3V1_LEN))?;
            let mut tag = [0_u8; 3];
            reader.read_exact(&mut tag)?;
            if &tag == b"TAG" {
                audio_end = len - ID3V1_LEN;
            }
        }
        (audio_end, len)
    } else {
        let end = before_trailing_tags(reader, len)?;
        // A damaged tag can claim the whole file, which would leave nothing to read.
        (end, if end > audio { end } else { len })
    };
    Ok(Layout {
        id3v2_end,
        audio_end,
        decoder_len,
    })
}

impl Layout {
    /// How far a decoder is to see the file: up to the tags at the end of an MP3, which it would
    /// count into an estimated length, and all of a FLAC.
    pub(super) fn decoder_len(self) -> u64 {
        self.decoder_len
    }

    /// The bytes of audio: from `start`, where the format's own reader says the audio begins, or
    /// from the end of the `ID3v2` tag when it says nothing. `None` when there are none.
    pub(super) fn audio_bytes(self, start: Option<u64>) -> Option<u64> {
        self.audio_end
            .checked_sub(start.unwrap_or(self.id3v2_end))
            .filter(|bytes| *bytes > 0)
    }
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

/// Reads up to `buffer.len()` bytes, fewer only at the end of the file.
fn read_up_to<R: Read>(reader: &mut R, buffer: &mut [u8]) -> io::Result<usize> {
    let wanted = u64::try_from(buffer.len()).unwrap_or(u64::MAX);
    let mut chunk = Vec::with_capacity(buffer.len());
    reader.by_ref().take(wanted).read_to_end(&mut chunk)?;
    buffer[..chunk.len()].copy_from_slice(&chunk);
    Ok(chunk.len())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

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
        layout(&mut Cursor::new(bytes))
            .expect("a cursor does not fail")
            .audio_bytes(None)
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

        assert_eq!(audio(bytes), Some(1000));
    }

    #[test]
    fn only_an_id3v1_tag_is_cut_from_a_flac_and_a_decoder_sees_all_of_it() {
        let mut bytes = id3v2(10, 0, 0);
        bytes.extend_from_slice(b"fLaC");
        bytes.extend(std::iter::repeat_n(9, 1000));
        bytes.extend_from_slice(b"TAG");
        bytes.extend(std::iter::repeat_n(0, 125));

        let layout = layout(&mut Cursor::new(bytes)).expect("a cursor does not fail");

        assert_eq!(layout.audio_bytes(None), Some(1004));
        assert_eq!(layout.decoder_len(), 1152);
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

    /// Reads the first ten bytes, then fails.
    struct FailsAfterTheHead(Cursor<Vec<u8>>);

    impl Read for FailsAfterTheHead {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.position() > 10 {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                self.0.read(buffer)
            }
        }
    }

    impl Seek for FailsAfterTheHead {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.0.seek(position)
        }
    }

    #[test]
    fn the_formats_own_start_replaces_the_end_of_the_id3v2_tag() {
        let layout = layout(&mut Cursor::new(id3v2(300, 0, 4000))).expect("a cursor does not fail");

        assert_eq!(layout.audio_bytes(None), Some(4000));
        assert_eq!(layout.audio_bytes(Some(310 + 100)), Some(3900));
        assert_eq!(layout.audio_bytes(Some(10_000)), None);
    }

    #[test]
    fn a_read_error_other_than_the_end_of_the_file_is_returned() {
        let mut reader = FailsAfterTheHead(Cursor::new(id3v2(10, 0, 1000)));

        let error = layout(&mut reader).expect_err("the read fails");

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
