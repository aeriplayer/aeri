//! What is played.

use std::fmt;
use std::num::{NonZeroU8, NonZeroU32};
use std::path::PathBuf;
use std::time::Duration;

use crate::stream::{Channels, SampleRate};
use crate::tags::Tags;

/// Where a track's audio comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Source {
    /// A file on the local filesystem.
    File(PathBuf),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => path.display().fmt(f),
        }
    }
}

/// A format aeri decodes (ADR 0007).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
    /// Free Lossless Audio Codec.
    Flac,
    /// MPEG-1/2 Audio Layer III.
    Mp3,
}

/// What the stream says about itself, independent of tags. Any of it may be unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AudioProperties {
    /// Length of the audio, when the container states it.
    pub duration: Option<Duration>,
    /// Frames per second.
    pub sample_rate: Option<SampleRate>,
    /// Samples per frame.
    pub channels: Option<Channels>,
    /// Bits per sample as stored, for lossless formats.
    pub bit_depth: Option<NonZeroU8>,
    /// Average bitrate in kilobits per second.
    pub bitrate_kbps: Option<NonZeroU32>,
    /// The format the audio is stored in.
    pub codec: Option<Codec>,
}

/// A track: where its audio is, what the stream says about itself, and its tags (ADR 0009).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// Where the audio is read from.
    pub source: Source,
    /// What the stream says about itself.
    pub properties: AudioProperties,
    /// The track's tags.
    pub tags: Tags,
}

impl Track {
    /// A track at `source` with no known properties and no tags.
    #[must_use]
    pub fn new(source: Source) -> Self {
        Self {
            source,
            properties: AudioProperties::default(),
            tags: Tags::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_source_displays_as_its_path() {
        let source = Source::File(PathBuf::from("music/song.flac"));

        assert_eq!(source.to_string(), "music/song.flac");
    }

    #[test]
    fn a_new_track_knows_only_its_source() {
        let track = Track::new(Source::File(PathBuf::from("a.flac")));

        assert_eq!(track.source, Source::File(PathBuf::from("a.flac")));
        assert_eq!(track.properties, AudioProperties::default());
        assert_eq!(track.tags, Tags::default());
    }

    #[test]
    fn unknown_properties_default_to_none() {
        let properties = AudioProperties::default();

        assert_eq!(properties.duration, None);
        assert_eq!(properties.sample_rate, None);
        assert_eq!(properties.channels, None);
        assert_eq!(properties.bit_depth, None);
        assert_eq!(properties.bitrate_kbps, None);
        assert_eq!(properties.codec, None);
    }
}
