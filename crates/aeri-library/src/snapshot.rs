//! The in-memory view of the library (ADR 0008, ADR 0032).

use std::ffi::OsStr;
use std::num::{NonZeroU8, NonZeroU32};
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{AudioProperties, Channels, Codec, FieldName, SampleRate, Source, Tags, Track};
use rusqlite::{Connection, Row};

/// Every track whose file is present, immutable and shared by `Arc`.
///
/// A track marked missing is not in it.
#[derive(Debug, Default)]
pub struct Snapshot {
    tracks: Box<[Arc<Track>]>,
}

impl Snapshot {
    /// The tracks, in the order they were first added to the library.
    #[must_use]
    pub fn tracks(&self) -> &[Arc<Track>] {
        &self.tracks
    }
}

const TRACKS: &str = "SELECT id, path, duration_ns, sample_rate, channels, bit_depth, bitrate, codec \
                      FROM track WHERE missing = 0 ORDER BY id";

const TAGS: &str = "SELECT track_id, field, value FROM tag \
                    WHERE track_id IN (SELECT id FROM track WHERE missing = 0) \
                    ORDER BY track_id, field, ordinal";

pub(crate) fn load(connection: &Connection) -> rusqlite::Result<Snapshot> {
    let mut track_statement = connection.prepare(TRACKS)?;
    let mut tag_statement = connection.prepare(TAGS)?;
    let track_rows =
        track_statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, track(row)?)))?;
    let mut tag_rows = tag_statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                FieldName::from(row.get::<_, String>(1)?.as_str()),
                Arc::<str>::from(row.get::<_, String>(2)?),
            ))
        })?
        .peekable();

    let mut tracks = Vec::new();
    for row in track_rows {
        let (id, mut track) = row?;
        let mut pairs = Vec::new();
        while let Some(tag) =
            tag_rows.next_if(|tag| tag.as_ref().map_or(true, |(owner, ..)| *owner == id))
        {
            let (_, field, value) = tag?;
            pairs.push((field, value));
        }
        track.tags = pairs.into_iter().collect::<Tags>();
        tracks.push(Arc::new(track));
    }
    Ok(Snapshot {
        tracks: tracks.into_boxed_slice(),
    })
}

fn track(row: &Row<'_>) -> rusqlite::Result<Track> {
    let path: Vec<u8> = row.get(1)?;
    let mut track = Track::new(Source::File(PathBuf::from(OsStr::from_bytes(&path))));
    track.properties = properties(row)?;
    Ok(track)
}

fn properties(row: &Row<'_>) -> rusqlite::Result<AudioProperties> {
    let mut properties = AudioProperties::default();
    properties.duration = row
        .get::<_, Option<i64>>(2)?
        .and_then(|nanos| u64::try_from(nanos).ok())
        .map(Duration::from_nanos);
    properties.sample_rate = row.get::<_, Option<u32>>(3)?.and_then(SampleRate::new);
    properties.channels = row.get::<_, Option<u16>>(4)?.and_then(Channels::new);
    properties.bit_depth = row.get::<_, Option<u8>>(5)?.and_then(NonZeroU8::new);
    properties.bitrate_kbps = row.get::<_, Option<u32>>(6)?.and_then(NonZeroU32::new);
    properties.codec = row
        .get::<_, Option<String>>(7)?
        .and_then(|name| Codec::from_extension(&name));
    Ok(properties)
}
