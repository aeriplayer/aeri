//! Searching, rendering and sorting 100,000 tracks (the Phase 6 brief's D8). Run with
//! `cargo bench -p aeri-script`; CI does not run it, because a hundred thousand tracks is far too
//! slow under `CodSpeed`'s simulation.
//!
//! The tracks are generated in memory: twelve tags each, 2,000 artists, 8,000 albums, and a share
//! of names with accents, folded keys included, as the library holds them.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aeri_core::{Codec, FieldName, Keyed, Source, Track};
use aeri_script::{Fallbacks, Format, Key, Query, facet, search};
use divan::{Bencher, black_box};

const TRACKS: usize = 100_000;

fn main() {
    divan::main();
}

/// A small deterministic generator, so every run measures the same library.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % below
    }
}

#[derive(Default)]
struct Pool(HashMap<String, Keyed>);

impl Pool {
    fn keyed(&mut self, text: &str) -> Keyed {
        self.0
            .entry(text.to_owned())
            .or_insert_with(|| Keyed::new(Arc::from(text)))
            .clone()
    }
}

const PLAIN: [&str; 10] = [
    "Radiohead",
    "Metallica",
    "Portishead",
    "Blur",
    "Pulp",
    "Slowdive",
    "Ride",
    "Low",
    "Can",
    "Cream",
];
const ACCENTED: [&str; 10] = [
    "Dødheimsgard",
    "Mgła",
    "Motörhead",
    "Sólstafir",
    "Ævangelist",
    "Þursaflokkurinn",
    "Ðrudkh",
    "Mötley Crüe",
    "Blue Öyster Cült",
    "Sigur Rós",
];
const GENRES: [&str; 12] = [
    "Rock",
    "Jazz",
    "Metal",
    "Ambient",
    "Electronic",
    "Folk",
    "Blues",
    "Classical",
    "Pop",
    "Punk",
    "Soul",
    "Hip Hop",
];

fn library() -> &'static [Arc<Track>] {
    static LIBRARY: OnceLock<Vec<Arc<Track>>> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        let mut random = Lcg(0x5eed);
        let mut pool = Pool::default();
        let artists: Vec<String> = (0..2_000)
            .map(|n| {
                let names = if random.next(100) < 25 {
                    &ACCENTED
                } else {
                    &PLAIN
                };
                format!("{} {n}", names[random.next(names.len())])
            })
            .collect();
        let albums: Vec<(usize, String)> = (0..8_000)
            .map(|n| {
                (
                    random.next(artists.len()),
                    format!("Album {n} {}", GENRES[n % GENRES.len()]),
                )
            })
            .collect();

        (0..TRACKS)
            .map(|n| {
                let (artist, album) = &albums[random.next(albums.len())];
                let artist = &artists[*artist];
                let year = 1960 + random.next(65);
                let tags = [
                    (
                        "TITLE",
                        format!("Song {n} {}", if n % 7 == 0 { "(live)" } else { "" }),
                    ),
                    ("ARTIST", artist.clone()),
                    ("ALBUMARTIST", artist.clone()),
                    ("ALBUM", album.clone()),
                    (
                        "DATE",
                        format!(
                            "{year}-{:02}-{:02}",
                            1 + random.next(12),
                            1 + random.next(28)
                        ),
                    ),
                    ("GENRE", GENRES[random.next(GENRES.len())].to_owned()),
                    ("TRACKNUMBER", format!("{}", 1 + n % 14)),
                    ("TOTALTRACKS", "14".to_owned()),
                    ("DISCNUMBER", "1".to_owned()),
                    ("TOTALDISCS", "1".to_owned()),
                    (
                        "REPLAYGAIN_TRACK_GAIN",
                        format!("-{}.{} dB", random.next(12), random.next(100)),
                    ),
                    (
                        "REPLAYGAIN_ALBUM_GAIN",
                        format!("-{}.{} dB", random.next(12), random.next(100)),
                    ),
                ];
                let mut track = Track::new(Source::File(PathBuf::from(format!(
                    "/music/{artist}/{album}/{n}.flac"
                ))));
                track.tags = tags
                    .into_iter()
                    .map(|(name, value)| (FieldName::from(name), pool.keyed(&value)))
                    .collect();
                track.properties.duration =
                    Some(Duration::from_secs(120 + random.next(400) as u64));
                track.properties.codec = Some(Codec::Flac);
                track.properties.bitrate_kbps = NonZeroU32::new(900);
                Arc::new(track)
            })
            .collect()
    })
}

fn query(source: &str) -> Query {
    Query::parse(source, &Fallbacks::defaults()).expect("the query parses")
}

#[divan::bench(sample_count = 10)]
fn three_terms(bencher: Bencher) {
    let tracks = library();
    let query = query("metallica -live date:1990..1999");

    bencher.bench_local(|| black_box(search(&query, black_box(tracks))).len());
}

#[divan::bench(sample_count = 10)]
fn a_bare_word_in_every_default_field(bencher: Bencher) {
    let tracks = library();
    let query = query("motorhead");

    bencher.bench_local(|| black_box(search(&query, black_box(tracks))).len());
}

#[divan::bench(sample_count = 10)]
fn a_word_that_matches_nothing(bencher: Bencher) {
    let tracks = library();
    let query = query("zzzzzz");

    bencher.bench_local(|| black_box(search(&query, black_box(tracks))).len());
}

#[divan::bench(sample_count = 10)]
fn render_a_two_field_format_for_every_track(bencher: Bencher) {
    let tracks = library();
    let format: Format =
        Format::parse("[{artist} — ]{title}", &Fallbacks::defaults()).expect("the format parses");

    bencher.bench_local(|| {
        let mut out = String::new();
        let mut total = 0;
        for track in tracks {
            out.clear();
            format.render_into(track, &mut out);
            total += out.len();
        }
        total
    });
}

#[divan::bench(sample_count = 10)]
fn sort_by_a_tag(bencher: Bencher) {
    let tracks = library();
    let query = query("sort:artist sort:album sort:tracknumber");

    bencher.bench_local(|| black_box(search(&query, black_box(tracks))).len());
}

#[divan::bench(sample_count = 10)]
fn sort_by_a_format(bencher: Bencher) {
    let tracks = library();
    let query = query("sort:{caps(title)}");

    bencher.bench_local(|| black_box(search(&query, black_box(tracks))).len());
}

#[divan::bench(sample_count = 10)]
fn facet_by_artist(bencher: Bencher) {
    let tracks = library();
    let key: Key = Key::parse("artist", &Fallbacks::defaults()).expect("the key parses");

    bencher.bench_local(|| black_box(facet(&key, black_box(tracks))).len());
}
