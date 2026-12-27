//! The dry run: a write made in memory, then compared with what the file held.
//!
//! `symphonia` is the only reader. `lofty` only writes, because it keeps one frame per id and
//! deletes a repeat without saying so. So [`rewrite`] refuses a file in which the two read a field
//! differently, and one holding more frames or comments than either of them accounts for, counted
//! from the bytes. It also refuses one whose audio does not start where its tags end, since a
//! wrong size in a tag would have the write cut audio or keep it as a tag. It then compares the bytes it wrote with the file's, and [`verify`] reads what
//! was written back with `symphonia`.

use std::collections::BTreeMap;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};

use aeri_core::{Codec, FieldName, FileStamp, Source, Tags};
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::io::FileLike;
use rustix::fs::{Mode, OFlags};
use symphonia::core::io::MediaSource;
use symphonia::core::meta::{MetadataRevision, RawValue, StandardTag, StandardVisualKey, Tag};

use crate::intern::Interner;
use crate::read::{self, Origin, Raw, ReadError, TrackRead, map};
use crate::write::{Normalization, WritableTags, WriteError, flac, mp3, walk};

mod ends;
#[cfg(test)]
mod tests;

/// Everything `symphonia` sees in a file.
pub(crate) struct Contents {
    pub(crate) read: TrackRead,
    pub(crate) raws: Vec<Raw>,
    /// The tags outside aeri's fields, which a write leaves as they are.
    pub(super) rest: Vec<Rest>,
    pub(super) pictures: Vec<Picture>,
    /// How many `ID3v2` tags there are under each four-letter id.
    pub(super) ids: BTreeMap<String, usize>,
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
    let described = tag.sub_fields.iter().any(|(name, value)| {
        name == "DESCRIPTION" && !matches!(value, RawValue::String(text) if text.is_empty())
    });
    let nameless = tag.key == "TXXX" && !described;
    text && !nameless && Origin::of(&tag.key) != Origin::Kept
}

/// What `symphonia` sees beside the raw tags.
#[derive(Default)]
struct Seen {
    tags: Vec<Rest>,
    pictures: Vec<Picture>,
    ids: BTreeMap<String, usize>,
}

fn everything_else(revision: Option<&MetadataRevision>) -> Seen {
    let Some(revision) = revision else {
        return Seen::default();
    };
    let mut ids = BTreeMap::new();
    for tag in &revision.media.tags {
        // A number's total is a second tag from the same frame.
        let echo = matches!(
            tag.std,
            Some(StandardTag::TrackTotal(_) | StandardTag::DiscTotal(_))
        );
        if !echo {
            *ids.entry(read::four_letter_id(&tag.raw.key).to_owned())
                .or_default() += 1;
        }
    }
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
    Seen {
        tags,
        pictures: pictures.collect(),
        ids,
    }
}

pub(crate) fn contents(
    source: impl MediaSource + 'static,
    path: &Path,
) -> Result<Contents, WriteError> {
    let (read, raws, mut seen) =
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
        pictures: seen.pictures,
        ids: seen.ids,
    };
    // Every Vorbis comment is a field.
    if !contents.is_flac() {
        seen.tags.retain(|tag| !is_field(tag));
        contents.rest = seen.tags;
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

/// Why `lofty` could not write: the operating system, or what was to be written.
pub(super) fn failed(path: PathBuf, error: &(dyn std::error::Error + 'static)) -> WriteError {
    let code = std::iter::successors(Some(error), |error| error.source())
        .filter_map(|error| error.downcast_ref::<io::Error>())
        .find_map(io::Error::raw_os_error);
    match code {
        Some(code) => WriteError::Io {
            path,
            source: io::Error::from_raw_os_error(code),
        },
        None => WriteError::Encode {
            path,
            reason: chain(error),
        },
    }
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

    // `lofty` merges tags that follow one another, and leaves all but the first in the file. It
    // removes an APE tag only from the end.
    let after = bytes.get(walk::id3v2_len(&bytes).unwrap_or(0)..);
    let next = after.map(|rest| {
        let zeros = rest.iter().take_while(|&&byte| byte == 0).count();
        &rest[zeros..]
    });
    let misplaced = next.and_then(|next| {
        if next.starts_with(b"ID3") {
            Some("it has more than one ID3v2 tag")
        } else if next.starts_with(b"APETAGEX") {
            Some("it has an APE tag at the start")
        } else {
            None
        }
    });
    if let Some(reason) = misplaced {
        return Err(WriteError::NotStrict {
            path,
            reason: reason.into(),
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
    let kept = if before.is_flac() {
        flac::rewrite(file, &bytes, before, tags, &mut done)?
    } else {
        mp3::rewrite(file, &bytes, before, tags, &mut done)?
    };

    // `verify` reads tags and pictures, so the rest of the file is compared here.
    let mut written = Vec::new();
    file.rewind().map_err(io)?;
    file.read_to_end(&mut written).map_err(io)?;
    let difference = if before.is_flac() {
        walk::flac_difference(&bytes[..kept], &written)
    } else {
        walk::mp3_difference(&bytes[..kept], &written)
    };
    if let Some(what) = difference {
        return Err(WriteError::WouldLose {
            path,
            what: what.into(),
        });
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
    for field in mp3::dropped(before, done) {
        expected.remove(field.as_str());
    }
    for change in done {
        if let Normalization::KeyChanged { from, to, .. } = change
            && &**from == "IPLS"
            && let Some(values) = expected.remove(&**from)
        {
            expected.insert(to, values);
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
    in_memory(bytes, path, tags)
}

/// Says why the file at `path` cannot be given `tags`, as [`check()`] would, for a file nothing
/// was planned for.
pub(crate) fn check_file(path: &Path, tags: &WritableTags) -> Result<(), WriteError> {
    // Not through `fs_err`, whose errors have the path in their words. To read only is the flag
    // of no bits.
    let opened = rustix::fs::open(path, OFlags::CLOEXEC, Mode::empty());
    let opened = opened.map_err(|source| WriteError::Io {
        path: path.to_owned(),
        source: source.into(),
    })?;
    // Its reads fail without the path too.
    let mut file = fs_err::File::from_parts(opened.into(), path).into_file();
    ends::check_from(&mut file, path, tags).map(drop)
}

/// The three steps of a write, made on the bytes of the file at `path`.
fn in_memory(
    bytes: Vec<u8>,
    path: &Path,
    tags: &WritableTags,
) -> Result<Box<[Normalization]>, WriteError> {
    let before = contents(Cursor::new(bytes.clone()), path)?;
    let mut file = Cursor::new(bytes);
    let done = rewrite(&mut file, &before, tags)?;
    let after = contents(Cursor::new(file.into_inner()), path)?;
    verify(&before, &after, tags, &done)?;
    Ok(done)
}

/// Checks `bytes`, as a file's content, against one set of tags. Exists only for the fuzz target
/// and its test.
///
/// # Errors
///
/// Those of [`check`], for the content.
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub fn check_bytes(bytes: &[u8]) -> Result<Box<[Normalization]>, WriteError> {
    let tags: Tags = [
        ("TITLE", "Title"),
        ("ARTIST", "One"),
        ("ARTIST", "Two"),
        ("DATE", "2001-02-03"),
        ("TRACKNUMBER", "3"),
        ("TOTALTRACKS", "12"),
        ("COMMENT", "Comment"),
        ("MOOD", "calm"),
    ]
    .into_iter()
    .map(|(name, value)| (FieldName::from(name), std::sync::Arc::<str>::from(value)))
    .collect();
    let tags = WritableTags::try_from(&tags).expect("the fixed tags are writable");
    in_memory(bytes.to_vec(), Path::new("fuzz"), &tags)
}
