//! What needs a player over the fake sink with settings no frontend can give it.

use std::num::NonZeroUsize;
use std::path::PathBuf;

use aeri_core::{Channels, ReplayGain, SampleRate, Source, StreamSpec};
use aeri_engine::{FakeDecoder, FakeSink};
use tokio::time::timeout;

use super::*;

const PATIENCE: Duration = Duration::from_secs(10);
const RATE: u32 = 44_100;

/// The fixture's name, for a second of audio, or two for the file in the folder `1`.
fn decoder(source: &Source) -> FakeDecoder {
    let longer = source
        .file()
        .and_then(Path::parent)
        .is_some_and(|folder| folder.ends_with("1"));
    let spec = StreamSpec {
        sample_rate: SampleRate::new(RATE).expect("non-zero"),
        channels: Channels::new(2).expect("non-zero"),
    };
    let frames = u64::from(RATE) * if longer { 2 } else { 1 };
    FakeDecoder::new(spec, frames, ReplayGain::default())
}

fn crossfading(database: &Path) -> (Player, aeri_engine::FakeSinkObserver) {
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let observer = sink.observer();
    observer.hold();
    let settings = Settings {
        crossfade: Duration::from_secs(1),
        ..without_fades()
    };
    let player = Player::start(
        database,
        settings,
        |events| {
            let open = |source: &Source| -> aeri_engine::Opened { Ok(Box::new(decoder(source))) };
            Engine::spawn_with(Box::new(sink), Duration::ZERO, events, Box::new(open))
        },
        Analyzer::with_opener(Arc::new(aeri_engine::fake_open)),
        1,
    )
    .expect("the player opens");
    (player, observer)
}

/// Nearly all of the first track is heard only under the second, and all that is heard of
/// the second only over the first: neither would count without the overlap.
#[tokio::test]
async fn both_tracks_of_a_crossfade_count_as_played_by_all_that_was_heard_of_them() {
    let directory = tempfile::tempdir().expect("a directory");
    let music = directory.path().join("music");
    let files: Vec<PathBuf> = ["0", "1"]
        .iter()
        .map(|folder| {
            let folder = music.join(folder);
            fs_err::create_dir_all(&folder).expect("a directory");
            let file = folder.join("sine.flac");
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-decode/tests/fixtures/sine.flac");
            fs_err::copy(fixture, &file).expect("the fixture is copied");
            file
        })
        .collect();
    let database = directory.path().join("library.db");
    let (player, observer) = crossfading(&database);
    player.scan(music).await.expect("scans");
    let list = player
        .create_playlist("all".to_owned())
        .await
        .expect("creates");
    player.append(list, files).await.expect("appends");
    player.play().await.expect("plays");

    // Paces the device: while it is held the engine reads the whole of the first track, which
    // is then what overlaps the second. Nothing says when it has, and it takes microseconds.
    tokio::time::sleep(Duration::from_millis(200)).await;
    observer.allow(u64::from(RATE));
    let mut playback = player.playback();
    timeout(
        PATIENCE,
        playback.wait_for(|state| {
            matches!(state, PlaybackState::Active { track, position, .. }
                if track.source.file().and_then(Path::parent).is_some_and(|folder| folder.ends_with("1"))
                    && *position >= Duration::from_millis(600))
        }),
    )
    .await
    .expect("that much is heard")
    .expect("the engine is running");
    player.stop().await.expect("stops");
    drop(player);

    let (player, _observer) = crossfading(&database);
    let counts: Vec<u64> = player
        .subscribe()
        .borrow()
        .playlists
        .iter()
        .find(|playlist| playlist.id() == list)
        .expect("the playlist is kept")
        .entries()
        .iter()
        .map(|entry| entry.track.play_count())
        .collect();
    assert_eq!(counts, [1, 1]);
}
