//! What a format parses to. The tree is private: [`Format`](crate::Format) is the public face.

use aeri_core::FieldName;

use crate::function::Function;

/// One piece of a format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    /// Literal text, with the escapes already resolved. Inside a section it holds no `[` or `]`,
    /// which there always open or close a section.
    Text(Box<str>),
    /// A `{…}`.
    Expr(Expr),
    /// A `[…]`, shown only when every `{…}` directly inside it is present.
    Section(Box<[Self]>),
}

/// What goes between braces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expr {
    Field(Field),
    /// A string literal.
    Text(Box<str>),
    Number(i64),
    /// `a ?? b ?? …`: at least two terms, the first present one.
    Or(Box<[Self]>),
    /// `name(arg, …)`, its argument count already checked against the function's arity.
    Call(Function, Box<[Self]>),
}

/// A name, resolved when the format is parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Field {
    Property(Property),
    Tag(FieldName),
}

impl Field {
    /// What `name` stands for: a property when it is one's name, ignoring case, otherwise a tag.
    pub(crate) fn resolve(name: &str) -> Self {
        Property::from_name(name).map_or_else(|| Self::Tag(FieldName::from(name)), Self::Property)
    }
}

/// A value aeri computes from the file or its plays, not a tag (`docs/SCRIPTING.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Property {
    Path,
    Filename,
    Ext,
    Directory,
    Length,
    LengthSeconds,
    SampleRate,
    Channels,
    BitDepth,
    Bitrate,
    Codec,
    PlayCount,
    LastPlayed,
}

impl Property {
    pub(crate) const ALL: [Self; 13] = [
        Self::Path,
        Self::Filename,
        Self::Ext,
        Self::Directory,
        Self::Length,
        Self::LengthSeconds,
        Self::SampleRate,
        Self::Channels,
        Self::BitDepth,
        Self::Bitrate,
        Self::Codec,
        Self::PlayCount,
        Self::LastPlayed,
    ];

    /// The name a script writes, in lower case.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Filename => "filename",
            Self::Ext => "ext",
            Self::Directory => "directory",
            Self::Length => "length",
            Self::LengthSeconds => "length_seconds",
            Self::SampleRate => "samplerate",
            Self::Channels => "channels",
            Self::BitDepth => "bitdepth",
            Self::Bitrate => "bitrate",
            Self::Codec => "codec",
            Self::PlayCount => "play_count",
            Self::LastPlayed => "last_played",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|property| property.name().eq_ignore_ascii_case(name))
    }
}
