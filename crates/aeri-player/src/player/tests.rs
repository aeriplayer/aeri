//! What needs a player over the fake sink with settings no frontend can give it.

use std::num::NonZeroUsize;
use std::path::PathBuf;

use aeri_core::{Channels, FieldName, ReplayGain, SampleRate, Source, StreamSpec, Tags, Track};
use aeri_engine::{DeviceWatch, FakeDecoder, FakeSink};
use tokio::time::timeout;

use super::*;
use crate::{EntryId, Item, PlaylistId, Position, Seek, SettingsChange, TagEdits, TagSelection};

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
    let file = database.with_file_name("config.toml");
    fs_err::write(&file, "[playback]\nfade_ms = 0\ncrossfade_seconds = 1\n").expect("written");
    let player = Player::start(
        DatabaseLock::acquire(database).expect("nobody else has it"),
        settings::load(&file).expect("the settings load"),
        (open_for_tests, |events| {
            let open = |source: &Source| -> aeri_engine::Opened { Ok(Box::new(decoder(source))) };
            Engine::spawn_with(
                Box::new(sink),
                DeviceWatch::fake(),
                Duration::ZERO,
                events,
                Box::new(open),
            )
        }),
        Analyzer::with_opener(Arc::new(aeri_engine::fake_open)),
        1,
    )
    .expect("the player opens");
    (player, observer)
}

/// A copy of the sine fixture in each of `folders` of `music`, which `decoder` tells apart.
fn copies(music: &Path, folders: [&str; 2]) -> Vec<PathBuf> {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../aeri-decode/tests/fixtures/sine.flac");
    folders
        .iter()
        .map(|folder| {
            let folder = music.join(folder);
            fs_err::create_dir_all(&folder).expect("a directory");
            let file = folder.join("sine.flac");
            fs_err::copy(&fixture, &file).expect("the fixture is copied");
            file
        })
        .collect()
}

/// Nearly all of the first track is heard only under the second, and all that is heard of
/// the second only over the first: neither would count without the overlap.
#[tokio::test]
async fn both_tracks_of_a_crossfade_count_as_played_by_all_that_was_heard_of_them() {
    let directory = tempfile::tempdir().expect("a directory");
    let music = directory.path().join("music");
    let files = copies(&music, ["0", "1"]);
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

/// Track `number` of one album.
fn of_album(number: u32) -> Arc<Track> {
    let tags = [
        ("ALBUM", "Takk".to_owned()),
        ("TRACKNUMBER", number.to_string()),
    ];
    Arc::new(Track {
        tags: tags
            .into_iter()
            .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
            .collect::<Tags>(),
        ..Track::new(Source::File(format!("{number}.flac").into()))
    })
}

/// How far past a track's start the device is let play. The engine is then at most this and the
/// device's buffer into the track, short of the half second after which it takes the next one.
const PAST_START: u64 = 8_192;

/// Lets the device play `frames` more, then hold, and waits until `entry` is heard. The slot has
/// been refilled by then: the player hears from the engine, in order, that the track was taken
/// before it hears that it is playing.
async fn play_until_heard(
    player: &Player,
    observer: &aeri_engine::FakeSinkObserver,
    frames: u64,
    playlist: PlaylistId,
    entry: EntryId,
) {
    let mut state = player.subscribe();
    observer.allow(frames);
    let heard = Some(Item::Entry(Position { playlist, entry }));
    timeout(PATIENCE, state.wait_for(|state| state.current == heard))
        .await
        .expect("the track is heard")
        .expect("the player is running");
}

/// How many frames are heard of three tracks of a second each, numbered `numbers` on their
/// album, played in that order with a crossfade of a second. Each is expected to start `apart`
/// frames after the one before it.
async fn frames_heard_of(numbers: [u32; 3], apart: u64) -> u64 {
    let directory = tempfile::tempdir().expect("a directory");
    let (player, observer) = crossfading(&directory.path().join("library.db"));
    let list = player
        .create_playlist("all".to_owned())
        .await
        .expect("creates");
    let ids = player
        .append_tracks(list, numbers.map(of_album).to_vec())
        .await
        .expect("appends");
    player.play().await.expect("plays");
    play_until_heard(&player, &observer, apart + PAST_START, list, ids[1]).await;
    play_until_heard(&player, &observer, apart, list, ids[2]).await;
    frames_until_stopped(&player, &observer).await
}

#[tokio::test]
async fn an_album_played_in_order_is_gapless_with_crossfade_on() {
    let heard = frames_heard_of([1, 2, 3], u64::from(RATE)).await;

    assert_eq!(heard, 3 * u64::from(RATE));
}

#[tokio::test]
async fn an_album_played_out_of_order_crossfades() {
    let heard = frames_heard_of([3, 2, 1], u64::from(RATE) / 2).await;

    // Each of the two changes overlaps half of the track coming in.
    assert_eq!(heard, 2 * u64::from(RATE));
}

/// The track in the slot is the same, but whether it follows on is not.
#[tokio::test]
async fn an_edit_that_makes_the_next_track_follow_on_makes_the_change_gapless() {
    let directory = tempfile::tempdir().expect("a directory");
    let music = directory.path().join("music");
    fs_err::create_dir_all(&music).expect("a directory");
    // As the library names it, so that the files are found in its snapshot.
    let music = fs_err::canonicalize(music).expect("the directory is there");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../aeri-decode/tests/fixtures/sine.flac");
    let files: Vec<PathBuf> = ["one.flac", "two.flac"]
        .iter()
        .map(|name| {
            let file = music.join(name);
            fs_err::copy(&fixture, &file).expect("the fixture is copied");
            file
        })
        .collect();
    let (player, observer) = crossfading(&directory.path().join("library.db"));
    player.scan(music).await.expect("scans");
    let list = player
        .create_playlist("all".to_owned())
        .await
        .expect("creates");
    player.append(list, files.clone()).await.expect("appends");
    player.play().await.expect("plays");

    for (file, number) in files.into_iter().zip(["1", "2"]) {
        let mut edits = TagEdits::default();
        edits.set("ALBUM".into(), vec!["Takk".into()]);
        edits.set("TRACKNUMBER".into(), vec![number.into()]);
        let snapshot = Arc::clone(&player.library().borrow());
        let selection = TagSelection::new(&snapshot, [file]).expect("the file is scanned");
        let report = player
            .apply(Arc::new(selection.plan(&edits)))
            .await
            .expect("writes the tags");
        assert!(report.failed.is_none(), "{report:?}");
    }
    observer.release();
    let mut playback = player.playback();
    timeout(
        PATIENCE,
        playback.wait_for(|state| matches!(state, PlaybackState::Stopped)),
    )
    .await
    .expect("the last track ends")
    .expect("the engine is running");

    assert_eq!(observer.played().len() as u64 / 2, 2 * u64::from(RATE));
}

/// What is heard of the first track before the seek back: short of the crossfade, which starts
/// half way, but by less than the device has room for, so the next track has been taken.
const BEFORE_SEEK: u64 = RATE as u64 / 2 - 1_000;

/// Plays three tracks of a second each, out of album order, so that they crossfade, seeks back
/// to the start once the second has been taken and is not yet heard, makes `change`, and lets
/// them all play. The frames heard. The device is held while `change` is made.
async fn frames_heard_after_a_seek_back(
    change: impl AsyncFnOnce(&Player, &aeri_engine::FakeSinkObserver, PlaylistId, &[EntryId]),
) -> u64 {
    let directory = tempfile::tempdir().expect("a directory");
    let (player, observer) = crossfading(&directory.path().join("library.db"));
    let list = player
        .create_playlist("all".to_owned())
        .await
        .expect("creates");
    let ids = player
        .append_tracks(list, [3, 2, 1].map(of_album).to_vec())
        .await
        .expect("appends");
    player.play().await.expect("plays");
    observer.allow(BEFORE_SEEK);
    let mut playback = player.playback();
    let nearly = Duration::from_millis(470);
    timeout(
        PATIENCE,
        playback.wait_for(
            |state| matches!(state, PlaybackState::Active { position, .. } if *position >= nearly),
        ),
    )
    .await
    .expect("that much is heard")
    .expect("the engine is running");
    // Nothing says when the engine has taken the next track, and it takes microseconds.
    tokio::time::sleep(Duration::from_millis(200)).await;
    player.seek(Seek::To(Duration::ZERO)).await.expect("seeks");

    change(&player, &observer, list, &ids).await;
    frames_until_stopped(&player, &observer).await
}

#[tokio::test]
async fn a_crossfade_not_yet_heard_at_a_seek_back_still_comes() {
    let heard = frames_heard_after_a_seek_back(async |player, observer, list, ids| {
        // Paced past the second change, for which the slot has to hold the third track.
        let second_heard = u64::from(RATE) / 2 + PAST_START;
        play_until_heard(player, observer, second_heard, list, ids[1]).await;
    })
    .await;

    // Each of the two changes overlaps half of the track coming in.
    assert_eq!(heard, BEFORE_SEEK + 2 * u64::from(RATE));
}

#[tokio::test]
async fn stop_after_current_holds_after_a_seek_back_with_crossfade_on() {
    let heard = frames_heard_after_a_seek_back(async |player, _, _, _| {
        player.set_stop_after_current(true).await.expect("sets");
    })
    .await;

    assert_eq!(heard, BEFORE_SEEK + u64::from(RATE));
}

#[tokio::test]
async fn a_taken_track_removed_after_a_seek_back_does_not_crossfade_in() {
    let heard = frames_heard_after_a_seek_back(async |player, _, list, ids| {
        player.remove(list, vec![ids[1]]).await.expect("removes");
    })
    .await;

    // The third follows the first, overlapping by half.
    assert_eq!(heard, BEFORE_SEEK + u64::from(RATE) * 3 / 2);
}

/// A crossfade saved after the start is the one the engine plays with.
#[tokio::test]
async fn a_crossfade_saved_while_aeri_runs_reaches_the_engine() {
    let directory = tempfile::tempdir().expect("a directory");
    let (player, observer) = crossfading(&directory.path().join("library.db"));
    let list = player
        .create_playlist("all".to_owned())
        .await
        .expect("creates");
    let tracks = ["0.flac", "1.flac"].map(|name| Arc::new(Track::new(Source::File(name.into()))));
    player
        .append_tracks(list, tracks.to_vec())
        .await
        .expect("appends");

    player
        .change_setting(SettingsChange::CrossfadeSeconds(0))
        .await
        .expect("saves");
    player.play().await.expect("plays");
    assert_eq!(
        frames_until_stopped(&player, &observer).await,
        2 * u64::from(RATE),
        "gapless"
    );
}

/// The engine makes the fade in after a seek itself, over the length last saved.
#[tokio::test]
async fn a_fade_length_saved_while_aeri_runs_reaches_the_engine() {
    let directory = tempfile::tempdir().expect("a directory");
    let (player, observer) = crossfading(&directory.path().join("library.db"));
    let list = player
        .create_playlist("all".to_owned())
        .await
        .expect("creates");
    let track = Arc::new(Track::new(Source::File("0.flac".into())));
    player
        .append_tracks(list, vec![track])
        .await
        .expect("appends");
    player.play().await.expect("plays");

    player
        .change_setting(SettingsChange::FadeMs(150))
        .await
        .expect("saves");
    player
        .seek(Seek::To(Duration::from_millis(500)))
        .await
        .expect("seeks");
    frames_until_stopped(&player, &observer).await;

    let samples = observer.played_since_flush();
    let peak = |frames: std::ops::Range<usize>| {
        samples[frames.start * 2..frames.end * 2]
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
    };
    // Ten milliseconds are the first fifteenth of the fade; the fade is over at 6,615 frames.
    assert!(peak(0..441) < peak(6_615..7_056) / 10.0);
}

async fn frames_until_stopped(player: &Player, observer: &aeri_engine::FakeSinkObserver) -> u64 {
    observer.release();
    let mut playback = player.playback();
    timeout(
        PATIENCE,
        playback.wait_for(|state| matches!(state, PlaybackState::Stopped)),
    )
    .await
    .expect("the last track ends")
    .expect("the engine is running");
    observer.played().len() as u64 / 2
}
