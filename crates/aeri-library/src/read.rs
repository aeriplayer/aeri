//! Reading a track from a file.
//!
//! Tags are read as `symphonia` found them, under the key the file used, so a field aeri has no
//! mapping for is kept under its own name. Files are opened read-only.
//!
//! - An empty value is dropped. A value that is not UTF-8 keeps the replacement character
//!   `symphonia` put in its place, so the damage stays visible.
//! - An `ID3v2.2` frame is read under its `ID3v2.3` name, so `TT2` is `TIT2`.
//! - An `ID3v2` text frame's NUL-separated values are several values. `TRCK` and `TPOS` split at
//!   the slash into a number and a total.
//! - A `TCON` value that names an `ID3v1` genre by number reads as that genre's name.
//! - Without a `TDRC`, `ID3v2.3`'s `TYER`, `TDAT` and `TIME` read as one date under `TYER`.
//! - Without a `TDOR`, `TORY` reads as `TDOR`.
//! - An unmapped `TXXX` frame is named by its description. One that lost to another key for the
//!   same field is named `TXXX:` plus its description, so it cannot be mistaken for the field.
//! - A `COMM` frame without a description is the `COMMENT`; one with a description is named by it.
//! - `ID3v1` tags are not read. A frame that is not text is kept under its id when it holds text,
//!   and ignored otherwise.
//! - A FLAC's tags and pictures are its own, not those of an `ID3v2` tag in front of it.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::num::NonZeroU8;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::{AudioProperties, Channels, Codec, FieldName, SampleRate, Source, Tags, Track};
use symphonia::core::codecs::audio::well_known::{CODEC_ID_FLAC, CODEC_ID_MP3};
use symphonia::core::codecs::audio::{AudioCodecParameters, VerificationCheck};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::FORMAT_ID_FLAC;
use symphonia::core::formats::{FormatId, FormatOptions, TrackType};
use symphonia::core::io::{
    MediaSource, MediaSourceStream, MediaSourceStreamOptions, ReadBytes as _,
};
use symphonia::core::meta::{
    Metadata, MetadataOptions, MetadataRevision, RawValue, StandardTag, Tag,
};

use crate::intern::Interner;
use clipped::Clipped;
use identity::AudioId;

mod bitrate;
mod clipped;
pub(crate) mod genre;
pub(crate) mod identity;
pub(crate) mod map;

pub(crate) use map::variants;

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
    /// What the file's audio is known by. `None` when it has none.
    pub(crate) audio: Option<AudioId>,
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
    read_from(open(path)?.into_file(), path, interner)
}

/// As [`read_with`], with the metadata of the very file that was read, which by then another may
/// have replaced at `path`.
pub(crate) fn read_opened(
    path: &Path,
    interner: &mut Interner,
) -> Result<(TrackRead, fs::Metadata), ReadError> {
    let file = open(path)?;
    let metadata = file.metadata().map_err(|source| ReadError::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok((read_from(file.into_file(), path, interner)?, metadata))
}

fn open(path: &Path) -> Result<fs_err::File, ReadError> {
    #[cfg(test)]
    crate::testing::before_open(path);
    fs_err::File::open(path).map_err(|source| ReadError::Io {
        path: path.to_owned(),
        source,
    })
}

/// Reads `bytes` as a track. Exists only for the fuzz target.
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
pub(crate) struct Raw {
    /// What the rules match against.
    pub(crate) key: String,
    /// The key as the file spelled it: for a `TXXX` or described `COMM`, its description.
    pub(crate) source: String,
    /// The field name when no rule matches.
    unmapped: String,
    /// The field name when a rule matches but another key of that rule filled the field.
    lost: String,
    pub(crate) value: String,
    /// Whether spaces around a `TRCK` or `TPOS` half were trimmed to give `value`.
    pub(crate) padded: bool,
    /// Whether this is the total half of a `TRCK` or `TPOS` with a slash and no total after it.
    pub(crate) bare_slash: bool,
    pub(crate) origin: Origin,
    /// Which tag or frame of the file held it, counting from the first.
    pub(crate) frame: usize,
}

/// The kind of thing a value came from, which says whether and how it can be written back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// An `ID3v2` text frame.
    Text,
    /// An `ID3v2.4` timestamp frame.
    Timestamp,
    /// A `TXXX` frame.
    UserText,
    /// A `COMM` frame.
    Comment,
    /// An `ID3v2` frame aeri reads text out of but cannot write, such as `USLT`.
    Kept,
    /// A Vorbis comment.
    Vorbis,
}

impl Origin {
    /// What a frame with the four-letter `id` is.
    pub(crate) fn of(id: &str) -> Self {
        match id {
            "TXXX" => Self::UserText,
            "COMM" => Self::Comment,
            "TDEN" | "TDOR" | "TDRC" | "TDRL" | "TDTG" => Self::Timestamp,
            // Lists of people, which a text field cannot hold as they are.
            "TIPL" | "TMCL" => Self::Kept,
            // The three of Apple's text frames that do not start with `T`.
            "GRP1" | "MVIN" | "MVNM" => Self::Text,
            // Every other `T` frame is a text frame.
            _ if id.starts_with('T') => Self::Text,
            _ => Self::Kept,
        }
    }
}

impl Raw {
    pub(crate) fn spelled(key: &str, value: &str, origin: Origin, frame: usize) -> Self {
        Self {
            key: key.to_owned(),
            source: key.to_owned(),
            unmapped: key.to_owned(),
            lost: key.to_owned(),
            value: value.to_owned(),
            padded: false,
            bare_slash: false,
            origin,
            frame,
        }
    }

    fn user_text(description: &str, value: &str, frame: usize) -> Self {
        Self {
            key: format!("TXXX:{description}"),
            source: description.to_owned(),
            unmapped: description.to_owned(),
            lost: format!("TXXX:{description}"),
            value: value.to_owned(),
            padded: false,
            bare_slash: false,
            origin: Origin::UserText,
            frame,
        }
    }

    fn described_comment(description: &str, value: &str, frame: usize) -> Self {
        Self {
            key: format!("COMM:{description}"),
            source: description.to_owned(),
            unmapped: description.to_owned(),
            lost: description.to_owned(),
            value: value.to_owned(),
            padded: false,
            bare_slash: false,
            origin: Origin::Comment,
            frame,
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
    source: R,
    path: &Path,
    interner: &mut Interner,
) -> Result<TrackRead, ReadError> {
    inspect(source, path, interner, |_| ()).map(|(read, _, ())| read)
}

/// Reads a track, and also gives its raw tags and what `take` makes of the metadata they are in.
pub(crate) fn inspect<R: MediaSource + 'static, T>(
    mut source: R,
    path: &Path,
    interner: &mut Interner,
    take: impl FnOnce(Option<&MetadataRevision>) -> T,
) -> Result<(TrackRead, Vec<Raw>, T), ReadError> {
    #[cfg(any(test, feature = "test-util"))]
    crate::hooks::before_read(path);
    #[cfg(test)]
    crate::testing::trip(path);
    let io = |source| ReadError::Io {
        path: path.to_owned(),
        source,
    };
    let layout = bitrate::layout(&mut source).map_err(io)?;
    // Without a header that states it, `symphonia` estimates an MP3's length from the size.
    let source = Clipped::new(source, layout.decoder_len()).map_err(io)?;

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
    let decoded_md5 = match params.verification_check {
        Some(VerificationCheck::Md5(md5)) => Some(AudioId(md5)),
        _ => None,
    };
    let mut properties = stated_properties(format, params, track.num_frames);

    let container = reader.format_info().format;
    let mut metadata = reader.metadata();
    let revision = revision(container, &mut metadata);
    let raws = revision.map_or_else(Vec::new, |revision| {
        let tags = revision.media.tags.iter();
        match format {
            Format::Flac => vorbis_raws(tags),
            Format::Mp3 => id3_raws(tags.map(id3_frame)),
        }
    });
    let taken = take(revision);
    let mut stream = reader.into_inner();
    // A FLAC reader has consumed exactly its metadata blocks when probing returns, so where it
    // stands is where the audio starts; an MP3 reader stands one frame further on.
    let flac_start = matches!(format, Format::Flac).then(|| stream.pos());
    let audio = match decoded_md5 {
        Some(md5) => Some(md5),
        None => identity::of_window(&mut stream, flac_start).map_err(io)?,
    };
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
    let read = TrackRead {
        track,
        tags: entries,
        audio,
    };
    Ok((read, raws, taken))
}

/// The properties a file's headers state.
fn stated_properties(
    format: Format,
    params: &AudioCodecParameters,
    frames: Option<u64>,
) -> AudioProperties {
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
        .zip(frames)
        .map(|(rate, frames)| rate.duration_of(frames))
        .filter(|length| !length.is_zero());
    properties
}

/// The metadata that holds a file's tags and pictures: the only one of an MP3, and a FLAC's own
/// rather than that of an `ID3v2` tag in front of it, which comes first.
pub(crate) fn revision<'a>(
    container: FormatId,
    metadata: &'a mut Metadata<'_>,
) -> Option<&'a MetadataRevision> {
    if container == FORMAT_ID_FLAC {
        metadata.skip_to_latest()
    } else {
        metadata.current()
    }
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
pub(crate) fn strings(value: &RawValue) -> Vec<&str> {
    match value {
        RawValue::String(text) => vec![text.as_str()],
        RawValue::StringList(list) => list.iter().map(String::as_str).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn sub_field<'a>(tag: &'a Tag, name: &str) -> Option<&'a str> {
    tag.raw
        .sub_fields
        .as_deref()?
        .iter()
        .find(|sub| sub.field == name)
        .and_then(|sub| strings(&sub.value).into_iter().next())
}

fn vorbis_raws<'a>(tags: impl Iterator<Item = &'a Tag>) -> Vec<Raw> {
    let mut raws = Vec::new();
    let mut numbered: Option<&Tag> = None;
    for (frame, tag) in tags.enumerate() {
        // `symphonia` gives `3/10` under a number's key twice: as the number and as the total.
        let echo = matches!(
            tag.std,
            Some(StandardTag::TrackTotal(_) | StandardTag::DiscTotal(_))
        ) && numbered.is_some_and(|number| {
            number.raw.key == tag.raw.key && number.raw.value == tag.raw.value
        });
        numbered = matches!(
            tag.std,
            Some(StandardTag::TrackNumber(_) | StandardTag::DiscNumber(_))
        )
        .then_some(tag);
        if !echo {
            for value in strings(&tag.raw.value) {
                raws.push(Raw::spelled(&tag.raw.key, value, Origin::Vorbis, frame));
            }
        }
    }
    raws
}

/// One `ID3v2` frame that holds text, as either parser gives it.
pub(crate) struct Id3Frame<'a> {
    /// The id, of three or four letters.
    pub(crate) id: &'a str,
    /// The description of a `TXXX` or `COMM` frame.
    pub(crate) description: &'a str,
    pub(crate) text: Vec<&'a str>,
}

fn id3_frame(tag: &Tag) -> Id3Frame<'_> {
    let description = match four_letter_id(&tag.raw.key) {
        "TXXX" => sub_field(tag, "DESCRIPTION"),
        "COMM" => sub_field(tag, "SHORT_DESCRIPTION"),
        _ => None,
    };
    Id3Frame {
        id: &tag.raw.key,
        description: description.unwrap_or_default(),
        text: strings(&tag.raw.value),
    }
}

pub(crate) fn id3_raws<'a>(frames: impl Iterator<Item = Id3Frame<'a>>) -> Vec<Raw> {
    let mut raws = Vec::new();
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for (
        frame,
        Id3Frame {
            id,
            description,
            text,
        },
    ) in frames.enumerate()
    {
        let key = four_letter_id(id);
        let values = || text.iter().flat_map(|text| text.split('\0'));
        match key {
            "TXXX" => {
                if !description.is_empty() {
                    for value in values() {
                        raws.push(Raw::user_text(description, value, frame));
                    }
                }
            }
            "COMM" => {
                for value in &text {
                    raws.push(if description.is_empty() {
                        Raw::spelled("COMM", value, Origin::Comment, frame)
                    } else {
                        Raw::described_comment(description, value, frame)
                    });
                }
            }
            "TRCK" | "TPOS" => {
                for value in values() {
                    if !pairs.contains(&(key, value)) {
                        pairs.push((key, value));
                        let (number, total) = value.split_once('/').unwrap_or((value, ""));
                        let bare_slash = value.contains('/') && total.trim().is_empty();
                        for (half, value) in [("NUMBER", number), ("TOTAL", total)] {
                            let key = format!("{key}/{half}");
                            let trimmed = value.trim();
                            raws.push(Raw {
                                padded: trimmed != value,
                                bare_slash: bare_slash && half == "TOTAL",
                                ..Raw::spelled(&key, trimmed, Origin::Text, frame)
                            });
                        }
                    }
                }
            }
            "TCON" => {
                for name in values().flat_map(genre::names) {
                    raws.push(Raw::spelled(key, &name, Origin::Text, frame));
                }
            }
            _ => {
                for value in values() {
                    raws.push(Raw::spelled(key, value, Origin::of(key), frame));
                }
            }
        }
    }
    upgrade_dates(&mut raws);
    raws
}

/// The `ID3v2.3` name of a frame `ID3v2.2` gave three letters. Any other id is returned as it is.
pub(crate) fn four_letter_id(id: &str) -> &str {
    // `upgrade_v2` goes on to `ID3v2.4`, where `TYE` cannot be joined with its date, and it does
    // not know every id.
    match id {
        "TYE" => "TYER",
        "TDA" => "TDAT",
        "TIM" => "TIME",
        "TOR" => "TORY",
        "TRD" => "TRDA",
        "TSI" => "TSIZ",
        "IPL" => "IPLS",
        "EQU" => "EQUA",
        "RVA" => "RVAD",
        _ => lofty::id3::v2::upgrade_v2(id).unwrap_or(id),
    }
}

/// Reads `ID3v2.3`'s date frames as their `ID3v2.4` successors, unless the tag has those.
fn upgrade_dates(raws: &mut Vec<Raw>) {
    if !raws.iter().any(|raw| raw.key == "TDOR") {
        for raw in raws.iter_mut().filter(|raw| raw.key == "TORY") {
            *raw = Raw {
                source: "TORY".to_owned(),
                ..Raw::spelled("TDOR", &raw.value, Origin::Timestamp, raw.frame)
            };
        }
    }
    if !raws.iter().any(|raw| raw.key == "TDRC") {
        join_date(raws);
    }
}

/// Joins `TDAT`, and then `TIME`, onto `TYER`, as far as each holds what it should.
fn join_date(raws: &mut Vec<Raw>) {
    let find = |key| raws.iter().position(|raw| raw.key == key);
    let (Some(year), Some(date)) = (find("TYER"), find("TDAT")) else {
        return;
    };
    let (Some(_), Some((day, month))) = (
        four_digits(&raws[year].value),
        two_pairs(&raws[date].value, 1..=31, 1..=12),
    ) else {
        return;
    };
    let time = find("TIME")
        .and_then(|time| two_pairs(&raws[time].value, 0..=23, 0..=59).map(|pairs| (time, pairs)));

    let clock = time.map(|(_, (hour, minute))| format!("T{hour:02}:{minute:02}"));
    raws[year].value = format!(
        "{}-{month:02}-{day:02}{}",
        raws[year].value,
        clock.unwrap_or_default()
    );
    let mut used: Vec<usize> = std::iter::once(date)
        .chain(time.map(|(at, _)| at))
        .collect();
    used.sort_unstable();
    for index in used.into_iter().rev() {
        raws.remove(index);
    }
}

fn four_digits(value: &str) -> Option<u16> {
    (value.len() == 4 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

/// Four digits as two numbers of two, each in its range.
fn two_pairs(
    value: &str,
    first: RangeInclusive<u16>,
    second: RangeInclusive<u16>,
) -> Option<(u16, u16)> {
    let number = four_digits(value)?;
    let pairs = (number / 100, number % 100);
    (first.contains(&pairs.0) && second.contains(&pairs.1)).then_some(pairs)
}
