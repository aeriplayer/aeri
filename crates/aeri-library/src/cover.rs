//! The cover of a track, read when it is asked for and never kept.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::{MetadataOptions, StandardVisualKey, Visual};
use tokio::sync::oneshot;

use crate::read::ReadError;

#[cfg(test)]
mod tests;

/// The largest [`Cover`]: a larger picture, embedded or a file, is skipped.
///
/// A file over it is never read. An embedded picture over it is: symphonia 0.6.1 reads every
/// picture of a tag whole before its size can be asked, and applies no limit to it, so this bounds
/// what is passed on and not what reading a track takes. An `ID3v2` tag can declare just under
/// 256 MiB; a FLAC picture block holds less than this limit.
pub const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;

/// The names of the files that hold a cover beside a track, best first.
const NAMES: [&str; 3] = ["cover", "folder", "front"];

/// The extensions of those files, best first.
const EXTENSIONS: [&str; 3] = ["jpg", "jxl", "png"];

/// What kind of image a cover is, read from its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoverFormat {
    /// JPEG.
    Jpeg,
    /// PNG.
    Png,
    /// JPEG XL, a bare codestream or a container.
    Jxl,
}

impl CoverFormat {
    /// The format whose signature `bytes` start with, if any.
    #[must_use]
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
        const JXL_CODESTREAM: &[u8] = &[0xFF, 0x0A];
        const JXL_CONTAINER: &[u8] = &[
            0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
        ];
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(PNG) {
            Some(Self::Png)
        } else if bytes.starts_with(JXL_CODESTREAM) || bytes.starts_with(JXL_CONTAINER) {
            Some(Self::Jxl)
        } else {
            None
        }
    }
}

/// A track's cover: an image the library has not decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cover {
    /// The kind of image `bytes` is.
    pub format: CoverFormat,
    /// The image file's bytes.
    pub bytes: Arc<[u8]>,
}

impl Cover {
    /// The one way a `Cover` is made: `None` if `bytes` are too large or no image aeri knows.
    fn of(bytes: impl AsRef<[u8]> + Into<Arc<[u8]>>) -> Option<Self> {
        let data = bytes.as_ref();
        if data.len() > MAX_COVER_BYTES {
            tracing::debug!(
                length = data.len(),
                "a picture is too large and was skipped"
            );
            return None;
        }
        let format = CoverFormat::sniff(data)?;
        Some(Self {
            format,
            bytes: bytes.into(),
        })
    }
}

/// Why a cover could not be looked for.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CoverError {
    /// The track's file or its directory could not be read.
    #[error(transparent)]
    Read(#[from] ReadError),

    /// The thread that reads covers could not be started.
    #[error("failed to start the cover thread")]
    Spawn(#[source] io::Error),

    /// The thread ended before it answered.
    #[error("the cover thread stopped before it answered")]
    Stopped,
}

/// The cover of the track at `path`: its embedded front cover, or else a `cover`, `folder` or
/// `front` image in its directory. `None` when there is neither. A picture over
/// [`MAX_COVER_BYTES`] counts as absent.
///
/// The files are read on a thread of their own, so the caller is never blocked on the disk.
///
/// # Errors
///
/// [`CoverError::Read`] when the track's file or its directory cannot be read, or the file is not
/// a well-formed FLAC or MP3 file; [`CoverError::Spawn`] when the thread cannot start;
/// [`CoverError::Stopped`] when it ends without an answer, as when a parser panics on the file.
pub async fn cover(path: PathBuf) -> Result<Option<Cover>, CoverError> {
    let (reply, answer) = oneshot::channel();
    thread::Builder::new()
        .name("aeri-cover".into())
        .spawn(move || {
            if reply.send(find(&path)).is_err() {
                tracing::debug!("nobody was waiting for a cover");
            }
        })
        .map_err(CoverError::Spawn)?;
    answer.await.map_err(|_| CoverError::Stopped)?
}

fn find(path: &Path) -> Result<Option<Cover>, CoverError> {
    if let Some(cover) = embedded(path)? {
        return Ok(Some(cover));
    }
    Ok(beside(path)?)
}

fn io_error(path: &Path, source: io::Error) -> ReadError {
    ReadError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The first picture of the file marked as its front cover that makes a [`Cover`].
fn embedded(path: &Path) -> Result<Option<Cover>, ReadError> {
    #[cfg(any(test, feature = "test-util"))]
    crate::hooks::before_read(path);
    #[cfg(test)]
    crate::testing::trip(path);
    let file = fs_err::File::open(path).map_err(|source| io_error(path, source))?;
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(OsStr::to_str) {
        hint.with_extension(extension);
    }
    let stream = MediaSourceStream::new(
        Box::new(file.into_file()),
        MediaSourceStreamOptions::default(),
    );
    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| crate::read::convert(error, path))?;
    let container = reader.format_info().format;
    let mut metadata = reader.metadata();
    Ok(crate::read::revision(container, &mut metadata)
        .and_then(|revision| front_cover(&revision.media.visuals)))
}

fn front_cover(visuals: &[Visual]) -> Option<Cover> {
    visuals
        .iter()
        .filter(|visual| visual.usage == Some(StandardVisualKey::FrontCover))
        .find_map(|visual| Cover::of(visual.data.as_ref()))
}

/// The first image in the directory of `track` that is named like a cover and is one.
fn beside(track: &Path) -> Result<Option<Cover>, ReadError> {
    let Some(directory) = track.parent() else {
        return Ok(None);
    };
    let entries = fs_err::read_dir(directory).map_err(|source| io_error(directory, source))?;
    let names: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .collect();
    for name in candidates(names.iter().map(OsStr::new)) {
        let path = directory.join(name);
        let length = fs_err::metadata(&path)
            .map_err(|source| io_error(&path, source))?
            .len();
        if usize::try_from(length).map_or(true, |length| length > MAX_COVER_BYTES) {
            tracing::debug!(path = %path.display(), length, "a cover file is too large and was skipped");
            continue;
        }
        let bytes = fs_err::read(&path).map_err(|source| io_error(&path, source))?;
        if let Some(cover) = Cover::of(bytes) {
            return Ok(Some(cover));
        }
    }
    Ok(None)
}

/// The names among `names` that could be a cover, best first: by name, then by extension, without
/// regard to case.
fn candidates<'a>(names: impl Iterator<Item = &'a OsStr>) -> Vec<&'a OsStr> {
    let mut ranked: Vec<(usize, usize, &OsStr)> = names
        .filter_map(|name| {
            let path = Path::new(name);
            let stem = path.file_stem()?.to_str()?.to_lowercase();
            let extension = path.extension()?.to_str()?.to_lowercase();
            let by_name = NAMES.iter().position(|wanted| *wanted == stem)?;
            let by_extension = EXTENSIONS.iter().position(|wanted| *wanted == extension)?;
            Some((by_name, by_extension, name))
        })
        .collect();
    ranked.sort();
    ranked.into_iter().map(|(_, _, name)| name).collect()
}
