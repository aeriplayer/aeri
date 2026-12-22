//! The dry run: a write made in memory, then compared with what the file held.
//!
//! `symphonia` is the only reader. `lofty` only writes, because it keeps one frame per id and
//! deletes a repeat without saying so. So [`rewrite`] first refuses a file in which the two read a
//! field differently or `lofty` passes over something, and [`verify`] reads what was written
//! back with `symphonia`.

use std::collections::BTreeMap;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};

use aeri_core::{Codec, FieldName, FileStamp, Source, Tags};
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::io::FileLike;
use symphonia::core::io::MediaSource;
use symphonia::core::meta::{MetadataRevision, RawValue, StandardVisualKey, Tag};

use crate::intern::Interner;
use crate::read::{self, Origin, Raw, ReadError, TrackRead, map};
use crate::write::{Normalization, WritableTags, WriteError, flac, mp3, walk};

#[cfg(test)]
mod tests;

/// Everything `symphonia` sees in a file.
pub(crate) struct Contents {
    pub(crate) read: TrackRead,
    pub(crate) raws: Vec<Raw>,
    /// The tags outside aeri's fields, which a write leaves as they are.
    pub(super) rest: Vec<Rest>,
    pub(super) pictures: Vec<Picture>,
}

impl Contents {
    pub(super) fn path(&self) -> PathBuf {
        match &self.read.track.source {
            Source::File(path) => path.clone(),
            _ => PathBuf::new(),
        }
    }

    pub(super) fn is_flac(&self) -> bool {
        self.read.track.properties.codec == Some(Codec::Flac)
    }
}

/// One tag, compared whole.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Rest {
    /// The four-letter id, with `IPLS` under the name `ID3v2.4` gave it.
    pub(super) key: String,
    pub(super) value: RawValue,
    pub(super) sub_fields: Vec<(String, RawValue)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Picture {
    media_type: Option<String>,
    usage: Option<StandardVisualKey>,
    tags: Vec<(String, RawValue)>,
    data: Box<[u8]>,
}

fn rest_of(tag: &Tag) -> Rest {
    let key = match read::four_letter_id(&tag.raw.key) {
        "IPLS" => "TIPL",
        key => key,
    };
    let sub_fields = tag.raw.sub_fields.iter().flatten();
    Rest {
        key: key.to_owned(),
        value: tag.raw.value.clone(),
        sub_fields: sub_fields
            .map(|sub| (sub.field.clone(), sub.value.clone()))
            .collect(),
    }
}

/// Whether a write builds this `ID3v2` tag anew from the fields it gives.
fn is_field(tag: &Rest) -> bool {
    let text = matches!(tag.value, RawValue::String(_) | RawValue::StringList(_));
    let nameless =
        tag.key == "TXXX" && !tag.sub_fields.iter().any(|(name, _)| name == "DESCRIPTION");
    text && !nameless && Origin::of(&tag.key) != Origin::Kept
}

fn everything_else(revision: Option<&MetadataRevision>) -> (Vec<Rest>, Vec<Picture>) {
    let Some(revision) = revision else {
        return (Vec::new(), Vec::new());
    };
    let tags = revision.media.tags.iter().map(rest_of).collect();
    let pictures = revision.media.visuals.iter().map(|visual| Picture {
        media_type: visual.media_type.clone(),
        usage: visual.usage,
        tags: visual
            .tags
            .iter()
            .map(|tag| (tag.raw.key.clone(), tag.raw.value.clone()))
            .collect(),
        data: visual.data.clone(),
    });
    (tags, pictures.collect())
}

pub(crate) fn contents(
    source: impl MediaSource + 'static,
    path: &Path,
) -> Result<Contents, WriteError> {
    let (read, raws, (mut rest, pictures)) =
        read::inspect(source, path, &mut Interner::default(), everything_else).map_err(
            |error| match error {
                ReadError::Io { path, source } => WriteError::Io { path, source },
                ReadError::Unsupported { path } => WriteError::Unsupported { path },
                ReadError::Corrupt { path, reason } => WriteError::NotStrict {
                    path,
                    reason: reason.into(),
                },
            },
        )?;
    let mut contents = Contents {
        read,
        raws,
        rest: Vec::new(),
        pictures,
    };
    // Every Vorbis comment is a field.
    if !contents.is_flac() {
        rest.retain(|tag| !is_field(tag));
        contents.rest = rest;
    }
    Ok(contents)
}

pub(super) fn parse_options(implicit_conversions: bool) -> ParseOptions {
    ParseOptions::new()
        .parsing_mode(ParsingMode::Strict)
        .read_cover_art(true)
        .read_properties(false)
        .implicit_conversions(implicit_conversions)
}

pub(super) fn write_options() -> WriteOptions {
    WriteOptions::new().lossy_text_encoding(false)
}

/// An error and everything that caused it.
pub(super) fn chain(error: &dyn std::error::Error) -> Box<str> {
    let causes = std::iter::successors(Some(error), |error| error.source());
    causes
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
        .into()
}

/// The (field, value) pairs `raws` read as.
fn pairs(rules: &[map::Rule], raws: &[Raw]) -> Vec<(String, String)> {
    map::name(rules, raws)
        .into_iter()
        .filter(|named| !named.field.is_empty() && !named.raw.value.is_empty())
        .map(|named| (named.field, named.raw.value.clone()))
        .collect()
}

/// Refuses a file in which `lofty` reads a value `symphonia` does not. With `exact`, the other
/// way about too.
pub(super) fn agree(
    before: &Contents,
    rules: &[map::Rule],
    lofty: &[Raw],
    exact: bool,
) -> Result<(), WriteError> {
    let differ = |field: &str| WriteError::ReadersDiffer {
        path: before.path(),
        field: FieldName::from(field),
    };
    let mut unmatched = pairs(rules, &before.raws);
    for pair in pairs(rules, lofty) {
        let Some(at) = unmatched.iter().position(|other| *other == pair) else {
            return Err(differ(&pair.0));
        };
        unmatched.swap_remove(at);
    }
    match unmatched.iter().map(|(field, _)| field).min() {
        Some(field) if exact => Err(differ(field)),
        _ => Ok(()),
    }
}

/// Writes `tags` into `file`, which holds what `before` was taken from.
pub(crate) fn rewrite<F>(
    file: &mut F,
    before: &Contents,
    tags: &WritableTags,
) -> Result<Box<[Normalization]>, WriteError>
where
    F: FileLike,
{
    let path = before.path();
    let io = |source| WriteError::Io {
        path: path.clone(),
        source,
    };
    let mut bytes = Vec::new();
    file.rewind().map_err(io)?;
    file.read_to_end(&mut bytes).map_err(io)?;
    file.rewind().map_err(io)?;

    // `lofty` merges tags that follow one another, and leaves all but the first in the file.
    let second = walk::id3v2_len(&bytes).and_then(|length| bytes.get(length..));
    if second.is_some_and(|rest| rest.starts_with(b"ID3")) {
        return Err(WriteError::NotStrict {
            path,
            reason: "it has more than one ID3v2 tag".into(),
        });
    }

    let mut done: Vec<Normalization> = tags
        .merged()
        .iter()
        .map(|(from, into)| Normalization::FieldMerged {
            from: from.clone(),
            into: into.clone(),
        })
        .collect();
    if before.is_flac() {
        flac::rewrite(file, &bytes, before, tags, &mut done)?;
    } else {
        mp3::rewrite(file, &bytes, before, tags, &mut done)?;
    }
    Ok(done.into())
}

fn fields(tags: &Tags) -> BTreeMap<&str, Vec<&str>> {
    tags.iter()
        .map(|(name, values)| (name.as_str(), values.iter().map(|value| &**value).collect()))
        .collect()
}

/// The first of `old` that `new` does not have, and else the first of `new` that `old` does not.
fn difference<'a, T: PartialEq>(old: &[&'a T], new: &'a [T]) -> Option<&'a T> {
    let mut added: Vec<&T> = new.iter().collect();
    let gone = old.iter().copied().find(|&item| {
        let at = added.iter().position(|&other| other == item);
        if let Some(at) = at {
            added.remove(at);
        }
        at.is_none()
    });
    gone.or_else(|| added.first().copied())
}

/// Whether `after`, read back from the written file, is `tags` and otherwise as `before` was, but
/// for what `done` says.
pub(crate) fn verify(
    before: &Contents,
    after: &Contents,
    tags: &WritableTags,
    done: &[Normalization],
) -> Result<(), WriteError> {
    let path = || before.path();
    let mut expected = fields(tags.tags());
    for change in done {
        match change {
            Normalization::FrameDropped { id } => {
                expected.remove(&**id);
            }
            Normalization::KeyChanged { from, to, .. } if &**from == "IPLS" => {
                if let Some(values) = expected.remove(&**from) {
                    expected.insert(to, values);
                }
            }
            _ => {}
        }
    }
    let found = fields(&after.read.track.tags);
    if let Some(field) = expected
        .keys()
        .chain(found.keys())
        .filter(|field| expected.get(*field) != found.get(*field))
        .min()
    {
        return Err(WriteError::ReadBack {
            path: path(),
            field: FieldName::from(*field),
        });
    }

    // `ID3v2.4` has no place for these two.
    let kept: Vec<&Rest> = before
        .rest
        .iter()
        .filter(|tag| !matches!(tag.key.as_str(), "EQUA" | "RVAD"))
        .collect();
    if let Some(tag) = difference(&kept, &after.rest) {
        return Err(WriteError::WouldLose {
            path: path(),
            what: format!("the {} frame", tag.key).into(),
        });
    }
    let pictures: Vec<&Picture> = before.pictures.iter().collect();
    if difference(&pictures, &after.pictures).is_some() {
        return Err(WriteError::WouldLose {
            path: path(),
            what: "a picture".into(),
        });
    }
    Ok(())
}

/// Checks that the file at `path` can be given `tags`, and says what writing them would change
/// besides. The file is only read.
///
/// `planned` is the stamp of the file as it was when the change was planned.
///
/// # Errors
///
/// [`WriteError::Changed`] when the file no longer has that stamp, [`WriteError::Io`] when it
/// cannot be read, and otherwise why it cannot be written without loss.
pub fn check(
    path: &Path,
    planned: FileStamp,
    tags: &WritableTags,
) -> Result<Box<[Normalization]>, WriteError> {
    let io = |source: io::Error| WriteError::Io {
        path: path.to_owned(),
        source,
    };
    let target = fs_err::canonicalize(path).map_err(io)?;
    let metadata = fs_err::metadata(&target).map_err(io)?;
    if FileStamp::of(&metadata).map_err(io)? != planned {
        return Err(WriteError::Changed {
            path: path.to_owned(),
        });
    }
    let bytes = fs_err::read(&target).map_err(io)?;
    let before = contents(Cursor::new(bytes.clone()), path)?;
    let mut file = Cursor::new(bytes);
    let done = rewrite(&mut file, &before, tags)?;
    let after = contents(Cursor::new(file.into_inner()), path)?;
    verify(&before, &after, tags, &done)?;
    Ok(done)
}
