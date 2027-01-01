//! What is played.

use std::fmt;
use std::num::{NonZeroU8, NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::ZonedDateTime;

use crate::stream::{Channels, SampleRate};
use crate::tags::Tags;

/// Where a track's audio comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Source {
    /// A file on the local filesystem.
    File(PathBuf),
}

impl Source {
    /// The file this source reads, if it reads one.
    #[must_use]
    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => path.display().fmt(f),
        }
    }
}

/// A format aeri decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
    /// Free Lossless Audio Codec.
    Flac,
    /// MPEG-1/2 Audio Layer III.
    Mp3,
}

impl Codec {
    /// Every codec aeri decodes.
    pub const ALL: [Self; 2] = [Self::Flac, Self::Mp3];

    /// Whether encoding audio in it loses some.
    #[must_use]
    pub const fn is_lossy(self) -> bool {
        match self {
            Self::Flac => false,
            Self::Mp3 => true,
        }
    }

    /// The codec's name as a person writes it: `FLAC`, `MP3`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
        }
    }

    /// The file extensions this codec is stored under: lowercase, without the dot.
    #[must_use]
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Flac => &["flac"],
            Self::Mp3 => &["mp3"],
        }
    }

    /// The codec stored under `extension`, matched ignoring ASCII case, with no leading dot.
    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|codec| {
            codec
                .extensions()
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
    }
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

/// The plays of a track that was played at least once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plays {
    /// How many there are.
    pub count: NonZeroU64,
    /// When the latest one began, in the time zone it is to be read in.
    pub last: ZonedDateTime,
}

/// A track: where its audio is, what the stream says about itself, its tags, and its plays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// Where the audio is read from.
    pub source: Source,
    /// What the stream says about itself.
    pub properties: AudioProperties,
    /// The track's tags.
    pub tags: Tags,
    /// The times aeri has played it, or `None` for a track never played.
    pub plays: Option<Plays>,
}

impl Track {
    /// A track at `source` with no known properties, no tags and no plays.
    #[must_use]
    pub fn new(source: Source) -> Self {
        Self {
            source,
            properties: AudioProperties::default(),
            tags: Tags::default(),
            plays: None,
        }
    }

    /// How many times aeri has played it.
    #[must_use]
    pub fn play_count(&self) -> u64 {
        self.plays.as_ref().map_or(0, |plays| plays.count.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_source_names_its_file() {
        let source = Source::File(PathBuf::from("music/song.flac"));

        assert_eq!(source.file(), Some(Path::new("music/song.flac")));
    }

    #[test]
    fn only_an_mp3_is_lossy() {
        assert!(!Codec::Flac.is_lossy());
        assert!(Codec::Mp3.is_lossy());
    }

    #[test]
    fn a_codec_is_named_as_a_person_writes_it() {
        assert_eq!(Codec::Flac.name(), "FLAC");
        assert_eq!(Codec::Mp3.name(), "MP3");
    }

    #[test]
    fn a_file_source_displays_as_its_path() {
        let source = Source::File(PathBuf::from("music/song.flac"));

        assert_eq!(source.to_string(), "music/song.flac");
    }

    #[test]
    fn every_extension_is_lowercase_undotted_and_maps_back_to_its_codec() {
        for codec in Codec::ALL {
            assert!(!codec.extensions().is_empty(), "{codec:?}");
            for extension in codec.extensions() {
                assert_eq!(*extension, extension.to_ascii_lowercase());
                assert!(!extension.starts_with('.'));
                assert_eq!(Codec::from_extension(extension), Some(codec));
            }
        }
    }

    #[test]
    fn an_extension_is_matched_ignoring_case() {
        assert_eq!(Codec::from_extension("FLAC"), Some(Codec::Flac));
        assert_eq!(Codec::from_extension("Mp3"), Some(Codec::Mp3));
    }

    #[test]
    fn anything_else_is_no_codec() {
        for extension in ["", "ogg", ".flac", "flac ", "mp3x"] {
            assert_eq!(Codec::from_extension(extension), None, "{extension:?}");
        }
    }

    #[test]
    fn a_new_track_knows_only_its_source() {
        let track = Track::new(Source::File(PathBuf::from("a.flac")));

        assert_eq!(track.source, Source::File(PathBuf::from("a.flac")));
        assert_eq!(track.properties, AudioProperties::default());
        assert_eq!(track.tags, Tags::default());
        assert_eq!(track.plays, None);
        assert_eq!(track.play_count(), 0);
    }

    #[test]
    fn a_played_track_counts_its_plays() {
        let mut track = Track::new(Source::File(PathBuf::from("a.flac")));
        track.plays = Some(Plays {
            count: NonZeroU64::MIN.saturating_add(2),
            last: ZonedDateTime::default(),
        });

        assert_eq!(track.play_count(), 3);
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
