//! What a write changes, and why it is refused.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use aeri_core::FieldName;

/// One change a write makes beyond the edits themselves. `Display` says it in a sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Normalization {
    /// An `ID3v2.2` or `ID3v2.3` tag becomes `ID3v2.4`.
    Id3v2Upgraded {
        /// The version the file has: 2 or 3.
        from_minor: u8,
    },
    /// A frame aeri reads was not UTF-8.
    ReencodedUtf8,
    /// A value moves to another key or frame.
    KeyChanged {
        /// The field.
        field: FieldName,
        /// Where the file has it.
        from: Box<str>,
        /// Where it is written.
        to: Box<str>,
    },
    /// A field that is another name for a field holds the same values, so only one is written.
    FieldMerged {
        /// The name that goes.
        from: FieldName,
        /// The field that stays.
        into: FieldName,
    },
    /// A frame the file repeats is written once, with every value.
    FramesJoined {
        /// The field.
        field: FieldName,
        /// How many frames the file has.
        frames: usize,
    },
    /// A frame `ID3v2.4` has no place for, or one that is not the date it should be, is dropped.
    FrameDropped {
        /// The frame's id.
        id: Box<str>,
    },
    /// A frame or comment that holds no value is not written.
    EmptyDropped {
        /// The frame or the comment's key.
        key: Box<str>,
    },
    /// A frame aeri rebuilds is written without the group identifier it has.
    GroupDropped {
        /// The frame's id.
        id: Box<str>,
    },
    /// Spaces around a track or disc number, or its total, are not written.
    NumberTrimmed {
        /// The field.
        field: FieldName,
    },
    /// The slash of a track or disc number that has no total after it is not written.
    SlashDropped {
        /// The total's field.
        field: FieldName,
    },
    /// A genre the file gives by number is written by name.
    GenreResolved {
        /// What the file holds.
        from: Box<str>,
        /// What is written.
        to: Box<str>,
    },
    /// A tag other than the one aeri writes is removed.
    TagRemoved(OtherTag),
}

/// A tag aeri removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OtherTag {
    /// An `ID3v1` tag at the end of a file.
    Id3v1,
    /// An APE tag at the end of an MP3 or a FLAC.
    Ape,
    /// An `ID3v2` tag in front of a FLAC.
    Id3v2InFlac,
}

impl fmt::Display for Normalization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Id3v2Upgraded { from_minor } => {
                write!(f, "ID3v2.{from_minor} tag upgraded to ID3v2.4")
            }
            Self::ReencodedUtf8 => f.write_str("text re-encoded as UTF-8"),
            Self::KeyChanged { from, to, .. } => write!(
                f,
                "`{}` renamed to `{}`",
                from.escape_debug(),
                to.escape_debug()
            ),
            Self::FieldMerged { from, into } => write!(
                f,
                "`{}` merged into `{}`, which holds the same values",
                from.as_str().escape_debug(),
                into.as_str().escape_debug()
            ),
            Self::FramesJoined { field, frames } => write!(
                f,
                "{frames} `{}` frames joined into one",
                field.as_str().escape_debug()
            ),
            Self::FrameDropped { id } => write!(f, "`{}` frame dropped", id.escape_debug()),
            Self::EmptyDropped { key } => write!(f, "empty `{}` removed", key.escape_debug()),
            Self::GroupDropped { id } => {
                write!(
                    f,
                    "`{}` frame's group identifier dropped",
                    id.escape_debug()
                )
            }
            Self::NumberTrimmed { field } => write!(
                f,
                "spaces around `{}` trimmed",
                field.as_str().escape_debug()
            ),
            Self::SlashDropped { field } => write!(
                f,
                "slash before the empty `{}` dropped",
                field.as_str().escape_debug()
            ),
            Self::GenreResolved { from, to } => write!(f, "genre {from:?} written as {to:?}"),
            Self::TagRemoved(OtherTag::Id3v1) => f.write_str("ID3v1 tag removed"),
            Self::TagRemoved(OtherTag::Ape) => f.write_str("APE tag removed"),
            Self::TagRemoved(OtherTag::Id3v2InFlac) => {
                f.write_str("ID3v2 tag in front of the FLAC removed")
            }
        }
    }
}

/// Why a file's tags cannot be written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WriteError {
    /// The file could not be read or written.
    #[error(
        "cannot read or write {}; check that it is there, that aeri may, and that the disk has room",
        .path.display()
    )]
    Io {
        /// The file.
        path: PathBuf,
        /// What the operating system reported.
        #[source]
        source: io::Error,
    },

    /// The file is not as it was when the change was planned.
    #[error("{} changed since it was read; read it again and retry", .path.display())]
    Changed {
        /// The file.
        path: PathBuf,
    },

    /// The file is not FLAC or MP3.
    #[error(
        "cannot write {}: it is not a FLAC or MP3 file, the only ones aeri writes",
        .path.display()
    )]
    Unsupported {
        /// The file.
        path: PathBuf,
    },

    /// The file does not pass a strict parse.
    #[error(
        "cannot write {}: its tags are damaged ({reason}); repair them with another tool",
        .path.display()
    )]
    NotStrict {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        reason: Box<str>,
    },

    /// A field has more values than its place in this file holds.
    #[error(
        "cannot write {}: {} has {count} values, but an MP3 comment holds one; keep one",
        .path.display(), .field.as_str().escape_debug()
    )]
    OneValueOnly {
        /// The file.
        path: PathBuf,
        /// The field.
        field: FieldName,
        /// How many values it has.
        count: usize,
    },

    /// The tags could not be encoded.
    #[error(
        "cannot encode the tags of {}: {reason}; change what it names",
        .path.display()
    )]
    Encode {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        reason: Box<str>,
    },

    /// The two parsers do not read a field the same way.
    #[error(
        "cannot write {}: its {} is damaged, so two parsers read it differently; \
         repair it with another tool",
        .path.display(), .field.as_str().escape_debug()
    )]
    ReadersDiffer {
        /// The file.
        path: PathBuf,
        /// The field.
        field: FieldName,
    },

    /// A field of the written tag would not be as planned.
    #[error(
        "cannot write {}: {} would not read back as planned; leave that field as the file has it",
        .path.display(), .field.as_str().escape_debug()
    )]
    ReadBack {
        /// The file.
        path: PathBuf,
        /// The field.
        field: FieldName,
    },

    /// Something the file holds would be gone or changed.
    #[error(
        "cannot write {}: the write would lose or change {what}; remove it with another tool first",
        .path.display()
    )]
    WouldLose {
        /// The file.
        path: PathBuf,
        /// The frame, comment or picture.
        what: Box<str>,
    },
}

impl WriteError {
    /// The file it is about.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Io { path, .. }
            | Self::Changed { path }
            | Self::Unsupported { path }
            | Self::NotStrict { path, .. }
            | Self::OneValueOnly { path, .. }
            | Self::Encode { path, .. }
            | Self::ReadersDiffer { path, .. }
            | Self::ReadBack { path, .. }
            | Self::WouldLose { path, .. } => path,
        }
    }
}

/// Two errors are equal when they say the same of the same file. Of what the operating system
/// reported, its kind and number count.
impl PartialEq for WriteError {
    fn eq(&self, other: &Self) -> bool {
        // By the variant of `self`, without a catch-all, so that a new one is not left unequal to
        // itself.
        match self {
            Self::Io { path, source } => matches!(
                other,
                Self::Io { path: of, source: by }
                    if path == of
                        && source.kind() == by.kind()
                        && source.raw_os_error() == by.raw_os_error()
            ),
            Self::Changed { path } => matches!(other, Self::Changed { path: of } if path == of),
            Self::Unsupported { path } => {
                matches!(other, Self::Unsupported { path: of } if path == of)
            }
            Self::NotStrict { path, reason } => matches!(
                other,
                Self::NotStrict { path: of, reason: why } if path == of && reason == why
            ),
            Self::OneValueOnly { path, field, count } => matches!(
                other,
                Self::OneValueOnly { path: of, field: at, count: held }
                    if path == of && field == at && count == held
            ),
            Self::Encode { path, reason } => matches!(
                other,
                Self::Encode { path: of, reason: why } if path == of && reason == why
            ),
            Self::ReadersDiffer { path, field } => matches!(
                other,
                Self::ReadersDiffer { path: of, field: at } if path == of && field == at
            ),
            Self::ReadBack { path, field } => matches!(
                other,
                Self::ReadBack { path: of, field: at } if path == of && field == at
            ),
            Self::WouldLose { path, what } => matches!(
                other,
                Self::WouldLose { path: of, what: lost } if path == of && what == lost
            ),
        }
    }
}

impl Eq for WriteError {}

#[cfg(test)]
mod tests;
