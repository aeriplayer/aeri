//! A generated library for the measurements: rows, not audio files.

use std::error::Error;
use std::path::Path;

use aeri_library::Library;
use rusqlite::Connection;

const ARTISTS: u32 = 2_000;
const ALBUMS: u32 = 8_000;
const GENRES: [&str; 24] = [
    "Rock",
    "Pop",
    "Jazz",
    "Classical",
    "Electronic",
    "Hip-Hop",
    "Folk",
    "Blues",
    "Metal",
    "Soul",
    "Funk",
    "Reggae",
    "Country",
    "Ambient",
    "Punk",
    "Soundtrack",
    "Latin",
    "World",
    "Gospel",
    "Disco",
    "House",
    "Techno",
    "Indie",
    "Opera",
];

/// Writes `tracks` tracks of twelve tags each into a new database at `path`: 2,000 artists and
/// 8,000 albums, a title and two `ReplayGain` values unique to each track.
///
/// # Errors
///
/// Anything the database reports.
pub(crate) fn generate_database(path: &Path, tracks: u32) -> Result<(), Box<dyn Error>> {
    // Opening the library creates the schema.
    drop(Library::open(
        path,
        tokio::sync::mpsc::unbounded_channel::<aeri_library::LibraryEvent>().0,
    )?);

    let mut connection = Connection::open(path)?;
    let transaction = connection.transaction()?;
    // The folder the tracks are under, without which none of them is in the library.
    transaction.execute(
        "INSERT INTO root (path) VALUES (?1)",
        [b"/music".as_slice()],
    )?;
    {
        let mut insert_track = transaction.prepare(
            "INSERT INTO track (id, path, size, mtime_ns, duration_ns, sample_rate, channels, \
             bit_depth, bitrate, codec) VALUES (?1, ?2, ?3, ?4, ?5, 44100, 2, 16, ?6, 'flac')",
        )?;
        let mut insert_tag = transaction.prepare(
            "INSERT INTO tag (track_id, field, ordinal, value, source_key) VALUES (?1, ?2, 0, ?3, ?2)",
        )?;
        let mut insert_play =
            transaction.prepare("INSERT INTO play (track_id, began_ns) VALUES (?1, ?2)")?;
        for id in 1..=tracks {
            let album = (id - 1) * ALBUMS / tracks;
            let artist = album * ARTISTS / ALBUMS;
            let title = format!("Track {id:06}");
            let path = format!("/music/Artist {artist:04}/Album {album:04}/{id:06} {title}.flac");
            // Values that differ from track to track, the same on every run.
            let spread = i64::from(id) * 2_654_435_761 % 1_000_003;
            insert_track.execute(rusqlite::params![
                id,
                path.as_bytes(),
                10_000_000 + spread * 30,
                1_700_000_000_000_000_000_i64 + i64::from(id),
                120_000_000_000 + spread * 300_000,
                600 + spread % 400,
            ])?;
            // Five plays of each track, as of a library long listened to.
            for play in 0..5 {
                insert_play.execute(rusqlite::params![
                    id,
                    1_700_000_000_000_000_000_i64 + spread * 1_000_000_000 + play,
                ])?;
            }
            let tags: [(&str, String); 12] = [
                ("TITLE", title),
                ("ARTIST", format!("Artist {artist:04}")),
                ("ALBUMARTIST", format!("Artist {artist:04}")),
                ("ALBUM", format!("Album {album:04}")),
                ("DATE", format!("{}", 1960 + album % 60)),
                ("GENRE", GENRES[(artist % 24) as usize].to_owned()),
                ("TRACKNUMBER", format!("{}", id % 13 + 1)),
                ("TOTALTRACKS", "13".to_owned()),
                ("DISCNUMBER", "1".to_owned()),
                ("TOTALDISCS", "1".to_owned()),
                (
                    "REPLAYGAIN_TRACK_GAIN",
                    format!("-{}.{:02} dB", spread % 14, spread / 14 % 100),
                ),
                (
                    "REPLAYGAIN_TRACK_PEAK",
                    format!("0.{:06}", 500_000 + spread % 500_000),
                ),
            ];
            for (field, value) in tags {
                insert_tag.execute(rusqlite::params![id, field, value])?;
            }
        }
    }
    transaction.commit()?;
    Ok(())
}
