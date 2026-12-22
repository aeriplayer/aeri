//! A FLAC's canonical form: one `VORBIS_COMMENT` block whose keys are the field names.

use std::collections::BTreeMap;
use std::io::Cursor;

use lofty::file::AudioFile as _;
use lofty::flac::FlacFile;
use lofty::io::FileLike;
use lofty::ogg::tag::VorbisComments;
use lofty::tag::TagType;

use crate::read::{Origin, Raw, map};
use crate::write::check::{Contents, agree, chain, parse_options, write_options};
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

pub(super) fn rewrite<F>(
    file: &mut F,
    bytes: &[u8],
    before: &Contents,
    tags: &WritableTags,
    done: &mut Vec<Normalization>,
) -> Result<(), WriteError>
where
    F: FileLike,
{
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
    flac.set_vorbis_comments(written);

    let encode = |error: &dyn std::error::Error| WriteError::Encode {
        path: before.path(),
        reason: chain(error),
    };
    let had_id3v2 = flac.remove_id3v2().is_some();
    flac.save_to(file, write_options())
        .map_err(|error| encode(&error))?;
    if had_id3v2 {
        file.rewind().map_err(|error| encode(&error))?;
        TagType::Id3v2
            .remove_from(file, write_options())
            .map_err(|error| encode(&error))?;
        done.push(Normalization::TagRemoved(OtherTag::Id3v2InFlac));
    }
    Ok(())
}
