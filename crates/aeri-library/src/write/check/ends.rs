//! The check of a file nothing was planned for, from its start and end alone where that gives the
//! same answer.
//!
//! A write reads and changes only the tags at the start and end of a file and the audio next to
//! them, so a check of those, with the audio between left out, answers as one of the whole file.
//! That is trusted only to accept a file: before a refusal, and whenever the ends cannot be told
//! from what is between them, the whole file is checked.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::read::identity::before_trailing_tags;
use crate::write::check::in_memory;
use crate::write::{Normalization, WritableTags, WriteError, walk};

#[cfg(test)]
mod tests;

/// How much audio is kept next to the tags at each end: more than any parser looks ahead.
const AUDIO: usize = 65_536;

/// What [`check()`](crate::check) would answer for the file at `path`, which `source` reads.
pub(super) fn check_from<R: Read + Seek>(
    source: &mut R,
    path: &Path,
    tags: &WritableTags,
) -> Result<Box<[Normalization]>, WriteError> {
    let failed = |source| WriteError::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(ends) = ends(source).map_err(failed)?
        && let Ok(done) = in_memory(ends, path, tags)
    {
        return Ok(done);
    }
    source.rewind().map_err(failed)?;
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes).map_err(failed)?;
    in_memory(bytes, path, tags)
}

/// The start and the end of a file, without the audio between them. `None` when there is none to
/// leave out, or the tags at the end cannot be told from it.
fn ends<R: Read + Seek>(source: &mut R) -> io::Result<Option<Vec<u8>>> {
    let length = source.seek(SeekFrom::End(0))?;
    source.rewind()?;
    let mut head = Vec::new();
    let mut wanted = AUDIO;
    loop {
        let missing = wanted.saturating_sub(head.len());
        source
            .by_ref()
            .take(missing as u64)
            .read_to_end(&mut head)?;
        if head.len() < wanted {
            return Ok(None);
        }
        wanted = match audio_start(&head) {
            Some(start) if start + AUDIO <= head.len() => break,
            Some(start) => start + AUDIO,
            // The metadata goes on past what was read.
            None => head.len() + AUDIO,
        };
    }

    let audio_end = before_trailing_tags(source, length)?;
    let from = audio_end.saturating_sub(AUDIO as u64);
    if from <= head.len() as u64 {
        return Ok(None);
    }
    source.seek(SeekFrom::Start(from))?;
    let mut tail = Vec::new();
    source.read_to_end(&mut tail)?;
    // The write's own walk of the tags has to end well inside what was read: a tag whose size is
    // wrong or that reaches further back would be another tag in the whole file.
    let told = walk::end_tags(&tail).is_ok_and(|end| {
        end.before >= AUDIO / 2
            // An `ID3v2` tag at the end, which may start before what was read.
            && !tail[..end.before]
                .last_chunk::<10>()
                .is_some_and(|footer| footer.starts_with(b"3DI"))
    });
    Ok(told.then(|| {
        head.extend(tail);
        head
    }))
}

/// Where the audio of the file that `head` starts is, or `None` when `head` ends before it.
fn audio_start(head: &[u8]) -> Option<usize> {
    let tag = walk::id3v2_len(head).unwrap_or(0);
    if head.get(tag..)?.starts_with(b"fLaC") {
        walk::flac_audio(head).map(|audio| head.len() - audio.len())
    } else {
        Some(tag)
    }
}
