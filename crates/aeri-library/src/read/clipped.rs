//! A file as far as its audio goes, for a reader that works out a length from the file's size.

use std::io::{self, Read, Seek, SeekFrom};

use symphonia::core::io::MediaSource;

/// The first `end` bytes of `inner`.
pub(super) struct Clipped<R> {
    inner: R,
    end: u64,
    at: u64,
}

impl<R: Seek> Clipped<R> {
    pub(super) fn new(mut inner: R, end: u64) -> io::Result<Self> {
        inner.rewind()?;
        Ok(Self { inner, end, at: 0 })
    }
}

impl<R: Read> Read for Clipped<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = usize::try_from(self.end.saturating_sub(self.at)).unwrap_or(usize::MAX);
        let wanted = buffer.len().min(left);
        let read = self.inner.read(&mut buffer[..wanted])?;
        self.at += u64::try_from(read).unwrap_or(u64::MAX);
        Ok(read)
    }
}

impl<R: Seek> Seek for Clipped<R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let position = match position {
            SeekFrom::End(offset) => SeekFrom::Start(
                self.end
                    .checked_add_signed(offset)
                    .ok_or(io::ErrorKind::InvalidInput)?,
            ),
            position => position,
        };
        self.at = self.inner.seek(position)?;
        Ok(self.at)
    }
}

impl<R: MediaSource> MediaSource for Clipped<R> {
    // `new` has sought in it already.
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.inner.byte_len().map(|len| len.min(self.end))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn nothing_past_the_end_can_be_read() {
        let mut clipped = Clipped::new(Cursor::new(b"audioTAG".to_vec()), 5).expect("rewinds");
        let mut read = Vec::new();

        clipped.read_to_end(&mut read).expect("reads");
        assert_eq!(read, b"audio");
        assert_eq!(clipped.byte_len(), Some(5));

        assert_eq!(clipped.seek(SeekFrom::End(-2)).expect("seeks"), 3);
        read.clear();
        clipped.read_to_end(&mut read).expect("reads");
        assert_eq!(read, b"io");

        clipped.seek(SeekFrom::Start(7)).expect("seeks");
        assert_eq!(clipped.read(&mut [0; 4]).expect("reads"), 0);
        assert!(clipped.seek(SeekFrom::End(-9)).is_err());
    }
}
