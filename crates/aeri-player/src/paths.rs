//! Reading what the user names: audio files, folders of them, and M3U playlists.
//!
//! The disk is read on a thread of its own, so a slow one holds up no caller's executor.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;

use aeri_core::{Codec, Source};
use tokio::sync::oneshot;

use crate::error::PlayerError;
use crate::m3u::{M3u, SkippedLine, parse_m3u};

const PLAYLISTS: &[&str] = &["m3u", "m3u8"];

/// What one named path holds.
#[derive(Debug)]
#[non_exhaustive]
pub struct PathRead {
    /// What the path turned out to be.
    pub kind: PathKind,
    /// The files it gives, in order, as absolute paths. A folder or a playlist may give none.
    pub files: Vec<PathBuf>,
    /// What inside the folder or playlist was left out.
    pub left_out: Vec<LeftOut>,
}

/// What kind of thing a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// An audio file.
    File,
    /// A folder: the audio files in it at any depth, in path order. Playlists in it are ignored.
    /// Links to files are followed; links to folders are not, so a loop cannot trap the search.
    Folder,
    /// An M3U or M3U8 file: the files it lists, unchecked (see [`parse_m3u`]).
    Playlist,
}

/// Something that was left out, and why.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LeftOut {
    /// A file that is neither audio aeri can play nor a playlist.
    #[error("{} is not an audio file or a playlist", .0.display())]
    NotAudio(PathBuf),
    /// A file or folder that is not there or cannot be read.
    #[error("cannot read {}", .path.display())]
    Unreadable {
        /// The file or folder.
        path: PathBuf,
        /// What the operating system said.
        source: io::Error,
    },
    /// A line of a playlist.
    #[error("{}: {line}", .playlist.display())]
    Line {
        /// The playlist file.
        playlist: PathBuf,
        /// The line and why it was left out.
        line: SkippedLine,
    },
}

/// Why nothing could be read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReadPathsError {
    /// The thread that reads could not be started.
    #[error("failed to start the thread that reads files")]
    Spawn(#[source] io::Error),
    /// The thread that reads ended without an answer.
    #[error("reading the files stopped unexpectedly")]
    Stopped,
}

/// What opening named paths came to. It is read as far as it went: what was left out is named
/// even when the rest came to nothing.
#[derive(Debug)]
#[non_exhaustive]
pub struct Opening<T> {
    /// What inside the folders and playlists named was left out.
    pub left_out: Vec<LeftOut>,
    /// What came of it.
    pub outcome: Result<T, OpenPathsError>,
}

/// Why named paths could not be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OpenPathsError {
    /// They could not be read.
    #[error(transparent)]
    Read(#[from] ReadPathsError),
    /// A named path is itself left out.
    #[error(transparent)]
    LeftOut(#[from] LeftOut),
    /// A named folder holds no audio file.
    #[error("no playable files in {}", .0.display())]
    NoneInFolder(PathBuf),
    /// A named playlist gives no file.
    #[error("{} lists nothing to play", .0.display())]
    ListsNothing(PathBuf),
    /// The player could not do it.
    #[error(transparent)]
    Player(#[from] PlayerError),
}

/// The files of `inputs`, to play or queue them all: each of `inputs` must give some.
pub async fn files_to_open(inputs: Vec<PathBuf>) -> Opening<Vec<PathBuf>> {
    let mut left_out = Vec::new();
    let outcome = async {
        let mut files = Vec::new();
        let reads = read_paths(inputs.clone()).await?;
        for (input, read) in inputs.into_iter().zip(reads) {
            let read = read?;
            left_out.extend(read.left_out);
            if read.files.is_empty() {
                return Err(match read.kind {
                    PathKind::Folder => OpenPathsError::NoneInFolder(input),
                    PathKind::File | PathKind::Playlist => OpenPathsError::ListsNothing(input),
                });
            }
            files.extend(read.files);
        }
        Ok(files)
    }
    .await;
    Opening { left_out, outcome }
}

/// Reads each of `inputs`, in the order given: one result for each, `Err` when the input itself
/// is left out.
///
/// # Errors
///
/// [`ReadPathsError`] when the reading thread cannot start or ends without an answer.
pub async fn read_paths(
    inputs: Vec<PathBuf>,
) -> Result<Vec<Result<PathRead, LeftOut>>, ReadPathsError> {
    on_reader_thread(move || inputs.iter().map(|input| read(input)).collect()).await
}

/// The lines of the playlist at `file`, a relative one taken from the file's directory.
pub(crate) fn read_playlist(file: &Path) -> io::Result<M3u> {
    let bytes = fs_err::read(file)?;
    let base = file.parent().unwrap_or_else(|| Path::new(""));
    Ok(parse_m3u(&bytes, base))
}

/// Whether `path` is named as an M3U or M3U8 file is, in any case.
#[must_use]
pub fn is_playlist(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|actual| {
            PLAYLISTS
                .iter()
                .any(|wanted| actual.eq_ignore_ascii_case(wanted))
        })
}

pub(crate) async fn on_reader_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ReadPathsError> {
    let (reply, answer) = oneshot::channel();
    thread::Builder::new()
        .name("aeri-paths".into())
        .spawn(move || {
            if reply.send(work()).is_err() {
                tracing::debug!("nobody was waiting for the files read");
            }
        })
        .map_err(ReadPathsError::Spawn)?;
    answer.await.map_err(|_| ReadPathsError::Stopped)
}

fn read(input: &Path) -> Result<PathRead, LeftOut> {
    let metadata = fs_err::metadata(input).map_err(|source| unreadable(input, source))?;
    let mut read = if metadata.is_dir() {
        read_folder(input)?
    } else if is_playlist(input) {
        let list = read_playlist(input).map_err(|source| unreadable(input, source))?;
        PathRead {
            kind: PathKind::Playlist,
            files: list
                .sources
                .into_iter()
                .filter_map(|source| match source {
                    Source::File(file) => Some(file),
                    _ => None,
                })
                .collect(),
            left_out: list
                .skipped
                .into_iter()
                .map(|line| LeftOut::Line {
                    playlist: input.to_owned(),
                    line,
                })
                .collect(),
        }
    } else if is_audio(input) {
        PathRead {
            kind: PathKind::File,
            files: vec![input.to_owned()],
            left_out: Vec::new(),
        }
    } else {
        return Err(LeftOut::NotAudio(input.to_owned()));
    };
    // The library keeps these paths, so they must mean the same file from any directory.
    for file in &mut read.files {
        *file = std::path::absolute(&*file).map_err(|source| unreadable(file, source))?;
    }
    Ok(read)
}

fn read_folder(folder: &Path) -> Result<PathRead, LeftOut> {
    let mut files = Vec::new();
    let mut left_out = Vec::new();
    let walk = jwalk::WalkDir::new(folder)
        .parallelism(jwalk::Parallelism::Serial)
        .sort(true);
    for entry in walk {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let path = error.path().unwrap_or(folder).to_owned();
                left_out.push(unreadable(&path, error.into()));
                continue;
            }
        };
        let path = entry.path();
        // A folder that cannot be listed is reported on the entry that names it.
        if let Some(error) = entry
            .read_children
            .as_ref()
            .and_then(jwalk::ReadChildren::error)
        {
            let kind = error
                .io_error()
                .map_or(io::ErrorKind::Other, io::Error::kind);
            let problem = unreadable(&path, io::Error::new(kind, error.to_string()));
            if entry.depth() == 0 {
                return Err(problem);
            }
            left_out.push(problem);
        }
        let kind = entry.file_type();
        let is_file = kind.is_file()
            || (kind.is_symlink() && fs_err::metadata(&path).is_ok_and(|target| target.is_file()));
        if is_file && is_audio(&path) {
            files.push(path);
        }
    }
    files.sort();
    Ok(PathRead {
        kind: PathKind::Folder,
        files,
        left_out,
    })
}

pub(crate) fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| Codec::from_extension(extension).is_some())
}

fn unreadable(path: &Path, source: io::Error) -> LeftOut {
    LeftOut::Unreadable {
        path: path.to_owned(),
        source,
    }
}
