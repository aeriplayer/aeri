//! Reading a track from a file (ADR 0031, ADR 0033).
//!
//! Tags are read as `symphonia` found them, under the key the file used, so a field aeri has no
//! mapping for is kept under its own name. Files are opened read-only (ADR 0030).
//!
//! - An empty value is dropped. A value that is not UTF-8 keeps the replacement character
//!   `symphonia` put in its place, so the damage stays visible.
//! - An `ID3v2` text frame's NUL-separated values are several values. `TRCK` and `TPOS` split at
//!   the slash into a number and a total.
//! - An unmapped `TXXX` frame is named by its description. One that lost to another key for the
//!   same field is named `TXXX:` plus its description, so it cannot be mistaken for the field.
//! - A `COMM` frame without a description is the `COMMENT`; one with a description is named by it.
//! - `ID3v1` tags are not read. Frames that are not text, user text, or comments are ignored.

use std::ffi::OsStr;
use std::io;
use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{AudioProperties, Channels, Codec, FieldName, SampleRate, Source, Tags, Track};
use symphonia::core::codecs::audio::well_known::{CODEC_ID_FLAC, CODEC_ID_MP3};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{
    MediaSource, MediaSourceStream, MediaSourceStreamOptions, ReadBytes as _,
};
use symphonia::core::meta::{MetadataOptions, RawValue, Tag};

use crate::intern::Interner;

mod bitrate;
mod map;

#[cfg(test)]
mod tests;

/// A track as read from a file, with each tag as the file spelled it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackRead {
    /// The track: its source, properties, and tags under aeri's field names.
    pub track: Track,
    /// Every tag value in file order, with the key it was found under.
    pub tags: Box<[TagEntry]>,
}

/// One tag value, and where in the file it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TagEntry {
    /// The field it fills.
    pub field: FieldName,
    /// The value.
    pub value: Arc<str>,
    /// The frame id, comment key, or `TXXX` description, as the file spelled it.
    pub source_key: Arc<str>,
}

/// Why a file could not be read as a track.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReadError {
    /// The file could not be opened or read.
    #[error("cannot read {}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// What the operating system reported.
        #[source]
        source: io::Error,
    },

    /// The file is not FLAC or MP3.
    #[error("{} is not a FLAC or MP3 file", path.display())]
    Unsupported {
        /// The file.
        path: PathBuf,
    },

    /// The file is FLAC or MP3 but is malformed or cut short.
    #[error("{} is malformed: {reason}", path.display())]
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
}

/// Reads the FLAC or MP3 file at `path`: its properties and its tags.
///
/// The file is opened read-only.
///
/// # Errors
///
/// [`ReadError::Io`] when the file cannot be read, [`ReadError::Unsupported`] when it is not
/// FLAC or MP3, and [`ReadError::Corrupt`] when it is malformed or cut short, including when a
/// tag is damaged so badly that the file cannot be parsed.
pub fn read_track(path: &Path) -> Result<TrackRead, ReadError> {
    read_with(path, &mut Interner::default())
}

pub(crate) fn read_with(path: &Path, interner: &mut Interner) -> Result<TrackRead, ReadError> {
    let file = fs_err::File::open(path).map_err(|source| ReadError::Io {
        path: path.to_owned(),
        source,
    })?;
    read_from(file.into_file(), path, interner)
}

/// Reads `bytes` as a track. Exists only for the fuzz target (ADR 0015).
#[cfg(fuzzing)]
#[doc(hidden)]
pub fn read_bytes(bytes: &[u8]) {
    let result = read_from(
        io::Cursor::new(bytes.to_vec()),
        Path::new("fuzz"),
        &mut Interner::default(),
    );
    drop(result);
}

/// One tag as a file holds it, before it is named.
struct Raw {
    /// What the rules match against.
    key: String,
    /// The key as the file spelled it.
    source: String,
    /// The field name when no rule matches.
    unmapped: String,
    /// The field name when a rule matches but another key of that rule filled the field.
    lost: String,
    value: String,
}

impl Raw {
    fn spelled(key: &str, value: &str) -> Self {
        Self {
            key: key.to_owned(),
            source: key.to_owned(),
            unmapped: key.to_owned(),
            lost: key.to_owned(),
            value: value.to_owned(),
        }
    }

    fn user_text(description: &str, value: &str) -> Self {
        Self {
            key: format!("TXXX:{description}"),
            source: description.to_owned(),
            unmapped: description.to_owned(),
            lost: format!("TXXX:{description}"),
            value: value.to_owned(),
        }
    }

    fn described_comment(description: &str, value: &str) -> Self {
        Self {
            key: format!("COMM:{description}"),
            source: description.to_owned(),
            unmapped: description.to_owned(),
            lost: description.to_owned(),
            value: value.to_owned(),
        }
    }
}

#[derive(Clone, Copy)]
enum Format {
    Flac,
    Mp3,
}

impl Format {
    const fn codec(self) -> Codec {
        match self {
            Self::Flac => Codec::Flac,
            Self::Mp3 => Codec::Mp3,
        }
    }
}

fn read_from<R: MediaSource + 'static>(
    mut source: R,
    path: &Path,
    interner: &mut Interner,
) -> Result<TrackRead, ReadError> {
    let io = |source| ReadError::Io {
        path: path.to_owned(),
        source,
    };
    let layout = bitrate::layout(&mut source).map_err(io)?;
    source.rewind().map_err(io)?;

    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(OsStr::to_str) {
        hint.with_extension(extension);
    }
    let stream = MediaSourceStream::new(Box::new(source), MediaSourceStreamOptions::default());
    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| convert(error, path))?;

    let unsupported = || ReadError::Unsupported {
        path: path.to_owned(),
    };
    let track = reader
        .default_track(TrackType::Audio)
        .ok_or_else(unsupported)?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(unsupported)?;
    let format = match params.codec {
        CODEC_ID_FLAC => Format::Flac,
        CODEC_ID_MP3 => Format::Mp3,
        _ => return Err(unsupported()),
    };
    let sample_rate = params.sample_rate.and_then(SampleRate::new);

    let mut properties = AudioProperties::default();
    properties.codec = Some(format.codec());
    properties.sample_rate = sample_rate;
    properties.channels = params
        .channels
        .as_ref()
        .and_then(|channels| u16::try_from(channels.count()).ok())
        .and_then(Channels::new);
    properties.bit_depth = params
        .bits_per_sample
        .and_then(|bits| u8::try_from(bits).ok())
        .and_then(NonZeroU8::new);
    properties.duration = sample_rate
        .zip(track.num_frames)
        .map(|(rate, frames)| rate.duration_of(frames))
        .filter(|length| !length.is_zero());

    let raws: Vec<Raw> = reader
        .metadata()
        .current()
        .map_or_else(Vec::new, |revision| {
            let tags = revision.media.tags.iter();
            match format {
                Format::Flac => vorbis_raws(tags),
                Format::Mp3 => id3_raws(tags),
            }
        });
    // A FLAC reader has consumed exactly its metadata blocks when probing returns, so where it
    // stands is where the audio starts; an MP3 reader stands one frame further on.
    let flac_start = matches!(format, Format::Flac).then(|| reader.into_inner().pos());
    properties.bitrate_kbps = layout
        .audio_bytes(flac_start)
        .zip(properties.duration)
        .and_then(|(bytes, length)| bitrate::kbps(bytes, length));

    let rules = match format {
        Format::Flac => map::VORBIS,
        Format::Mp3 => map::ID3,
    };

    let entries: Box<[TagEntry]> = map::name(rules, &raws)
        .into_iter()
        .filter(|named| !named.field.is_empty() && !named.raw.value.is_empty())
        .map(|named| TagEntry {
            field: FieldName::from(interner.intern(&named.field)),
            value: interner.intern(&named.raw.value),
            source_key: interner.intern(&named.raw.source),
        })
        .collect();
    let tags = entries
        .iter()
        .map(|entry| (entry.field.clone(), interner.keyed(&entry.value)))
        .collect::<Tags>();
    let mut track = Track::new(Source::File(path.to_owned()));
    track.properties = properties;
    track.tags = tags;
    Ok(TrackRead {
        track,
        tags: entries,
    })
}

pub(crate) fn convert(error: SymphoniaError, path: &Path) -> ReadError {
    match error {
        SymphoniaError::IoError(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            ReadError::Corrupt {
                path: path.to_owned(),
                reason: "the file ends inside its headers",
            }
        }
        SymphoniaError::IoError(source) => ReadError::Io {
            path: path.to_owned(),
            source,
        },
        SymphoniaError::DecodeError(reason) => ReadError::Corrupt {
            path: path.to_owned(),
            reason,
        },
        _ => ReadError::Unsupported {
            path: path.to_owned(),
        },
    }
}

/// The strings of a tag: one, or several for a list.
fn strings(value: &RawValue) -> Vec<&str> {
    match value {
        RawValue::String(text) => vec![text.as_str()],
        RawValue::StringList(list) => list.iter().map(String::as_str).collect(),
        _ => Vec::new(),
    }
}

fn sub_field<'a>(tag: &'a Tag, name: &str) -> Option<&'a str> {
    tag.raw
        .sub_fields
        .as_deref()?
        .iter()
        .find(|sub| sub.field == name)
        .and_then(|sub| strings(&sub.value).into_iter().next())
}

fn vorbis_raws<'a>(tags: impl Iterator<Item = &'a Tag>) -> Vec<Raw> {
    tags.flat_map(|tag| {
        strings(&tag.raw.value)
            .into_iter()
            .map(|value| Raw::spelled(&tag.raw.key, value))
    })
    .collect()
}

fn id3_raws<'a>(tags: impl Iterator<Item = &'a Tag>) -> Vec<Raw> {
    let mut raws = Vec::new();
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for tag in tags {
        let key = tag.raw.key.as_str();
        match key {
            "TXXX" => {
                let description = sub_field(tag, "DESCRIPTION").unwrap_or_default();
                if !description.is_empty() {
                    for value in strings(&tag.raw.value)
                        .iter()
                        .flat_map(|text| text.split('\0'))
                    {
                        raws.push(Raw::user_text(description, value));
                    }
                }
            }
            "COMM" => {
                let description = sub_field(tag, "SHORT_DESCRIPTION").unwrap_or_default();
                for value in strings(&tag.raw.value) {
                    raws.push(if description.is_empty() {
                        Raw::spelled("COMM", value)
                    } else {
                        Raw::described_comment(description, value)
                    });
                }
            }
            "TRCK" | "TPOS" => {
                for value in strings(&tag.raw.value) {
                    if !pairs.contains(&(key, value)) {
                        pairs.push((key, value));
                        let (number, total) = value.split_once('/').unwrap_or((value, ""));
                        raws.push(Raw::spelled(&format!("{key}/NUMBER"), number.trim()));
                        raws.push(Raw::spelled(&format!("{key}/TOTAL"), total.trim()));
                    }
                }
            }
            _ => {
                for value in strings(&tag.raw.value)
                    .iter()
                    .flat_map(|text| text.split('\0'))
                {
                    raws.push(Raw::spelled(key, value));
                }
            }
        }
    }
    raws
}
