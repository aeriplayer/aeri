//! A FLAC's canonical form: one `VORBIS_COMMENT` block whose keys are the field names, and no
//! `ID3v2` tag in front and no `ID3v1` or APE tag at the end.

use std::collections::BTreeMap;
use std::io::Cursor;

use lofty::file::AudioFile as _;
use lofty::flac::FlacFile;
use lofty::io::FileLike;
use lofty::ogg::tag::VorbisComments;
use lofty::tag::TagType;
use symphonia::core::formats::{FormatOptions, FormatReader as _};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::units::Timestamp;
use symphonia::default::formats::FlacReader;

use crate::read::{Origin, Raw, map};
use crate::write::check::{Contents, agree, chain, failed, parse_options, write_options};
use crate::write::{Normalization, OtherTag, WritableTags, WriteError, walk};

/// Refuses a file with more comments of a key than `symphonia` gives tags of it: one it takes for
/// a picture or a chapter, or cannot read, would not be carried over. This comes before `lofty`,
/// which panics on a short `COVERART`.
fn count_comments(bytes: &[u8], before: &Contents) -> Result<(), WriteError> {
    let damaged = || WriteError::NotStrict {
        path: before.path(),
        reason: "its comment block is cut short or too long".into(),
    };
    let mut counts: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    for block in walk::comment_blocks(bytes).ok_or_else(damaged)? {
        for key in walk::comment_keys(block).ok_or_else(damaged)? {
            *counts.entry(key.to_ascii_uppercase()).or_default() += 1;
        }
    }
    for (key, count) in counts {
        let read = before
            .raws
            .iter()
            .filter(|raw| raw.key.as_bytes().eq_ignore_ascii_case(&key))
            .count();
        if count > read {
            let key = String::from_utf8_lossy(&key);
            return Err(WriteError::WouldLose {
                path: before.path(),
                what: format!("the {} comment", key.escape_debug()).into(),
            });
        }
    }
    Ok(())
}

/// Whether the first frame `symphonia` finds in `flac` is the stream's first, and `audio`, what
/// follows its metadata blocks, starts with it.
fn starts_with_first_frame(flac: &[u8], audio: &[u8]) -> bool {
    let source = MediaSourceStream::new(
        Box::new(Cursor::new(flac)),
        MediaSourceStreamOptions::default(),
    );
    FlacReader::try_new(source, FormatOptions::default())
        .and_then(|mut reader| reader.next_packet())
        .is_ok_and(|packet| {
            packet.is_some_and(|packet| {
                // Its sample number, which a frame further in does not have.
                packet.pts == Timestamp::ZERO && audio.starts_with(&packet.data)
            })
        })
}

/// Writes `tags` into `file`, and gives the length of `bytes` whose audio the write keeps: all
/// of it but the tags at its end.
pub(super) fn rewrite<F>(
    file: &mut F,
    bytes: &[u8],
    before: &Contents,
    tags: &WritableTags,
    done: &mut Vec<Normalization>,
) -> Result<usize, WriteError>
where
    F: FileLike,
{
    let not_strict = |reason: &str| WriteError::NotStrict {
        path: before.path(),
        reason: reason.into(),
    };
    // Neither parser reads a tag there, so a write would leave it behind, unseen.
    if walk::has_id3v2_at_end(bytes) {
        return Err(not_strict("it has an ID3v2 tag at the end"));
    }
    // The tag in front is removed by the size it declares.
    if bytes.starts_with(b"ID3") {
        walk::frames(bytes).map_err(not_strict)?;
    }
    count_comments(bytes, before)?;
    let mut flac =
        FlacFile::read_from(&mut Cursor::new(bytes), parse_options(false)).map_err(|error| {
            WriteError::NotStrict {
                path: before.path(),
                reason: chain(&error),
            }
        })?;
    let comments = flac.vorbis_comments();
    let parsed: Vec<Raw> = comments
        .iter()
        .flat_map(|comments| comments.items())
        .enumerate()
        .map(|(frame, (key, value))| Raw::spelled(key, value, Origin::Vorbis, frame))
        .collect();
    agree(before, map::VORBIS, &parsed, true)?;

    let mut written = VorbisComments::default();
    if let Some(comments) = comments {
        written.set_vendor(comments.vendor().to_owned());
    }
    for (field, values) in tags.tags().iter() {
        for value in values {
            written.push(field.as_str().to_owned(), value.to_string());
        }
    }
    for named in map::name(map::VORBIS, &before.raws) {
        if tags.tags().get(&named.field).is_empty() || named.raw.source == named.field {
            continue;
        }
        let change = Normalization::KeyChanged {
            field: named.field.as_str().into(),
            from: named.raw.source.as_str().into(),
            to: named.field.as_str().into(),
        };
        if !done.contains(&change) {
            done.push(change);
        }
    }
    for raw in before.raws.iter().filter(|raw| raw.value.is_empty()) {
        let change = Normalization::EmptyDropped {
            key: raw.source.as_str().into(),
        };
        if !done.contains(&change) {
            done.push(change);
        }
    }
    flac.set_vorbis_comments(written);

    // Looked for behind the metadata blocks only, so that nothing in one is taken for a tag.
    let audio = walk::flac_audio(bytes).ok_or_else(|| not_strict("its blocks cannot be walked"))?;
    let end = walk::end_tags(audio).map_err(not_strict)?;
    let kept = bytes.len() - audio.len() + end.before;

    // A wrong length of a block would have the write take audio for metadata.
    let stream = &bytes[walk::id3v2_len(bytes).unwrap_or(0)..kept];
    if !starts_with_first_frame(stream, &audio[..end.before]) {
        return Err(not_strict(walk::MISPLACED_AUDIO));
    }

    let had_id3v2 = flac.remove_id3v2().is_some();
    let io = |source| WriteError::Io {
        path: before.path(),
        source,
    };
    file.truncate(kept as u64).map_err(io)?;
    // `lofty` adds padding after the comments of a FLAC that has none, and moves them behind it
    // on the next save. Saving twice gives the layout a later write keeps.
    for _ in 0..2 {
        file.rewind().map_err(io)?;
        flac.save_to(file, write_options())
            .map_err(|error| failed(before.path(), &error))?;
    }
    if had_id3v2 {
        file.rewind().map_err(io)?;
        TagType::Id3v2
            .remove_from(file, write_options())
            .map_err(|error| failed(before.path(), &error))?;
        done.push(Normalization::TagRemoved(OtherTag::Id3v2InFlac));
    }
    if end.id3v1 {
        done.push(Normalization::TagRemoved(OtherTag::Id3v1));
    }
    if end.ape {
        done.push(Normalization::TagRemoved(OtherTag::Ape));
    }
    Ok(kept)
}
