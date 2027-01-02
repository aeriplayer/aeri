//! The actor driven directly, with events made by hand, for what the engine cannot be made to
//! produce on demand: stale and failing events, and the bookkeeping behind the slot.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use aeri_core::{FieldName, PlaybackOrder, Source, Tags};
use aeri_engine::{DeviceWatch, FakeSink, FakeSinkObserver};

use super::*;
use crate::ids::{EntryId, PlaylistId};

fn track(file: &str, title: &str) -> Arc<Track> {
    let path = PathBuf::from(file);
    Arc::new(Track {
        tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from(title.to_owned()))]),
        ..Track::new(Source::File(path))
    })
}

struct Harness {
    _directory: tempfile::TempDir,
    actor: Actor,
    observer: FakeSinkObserver,
    list: PlaylistId,
    ids: Vec<EntryId>,
    _inbox: mpsc::UnboundedReceiver<Message>,
}

impl Harness {
    fn at(&self, index: usize) -> Item {
        Item::Entry(Position {
            playlist: self.list,
            entry: self.ids[index],
        })
    }

    fn ask<T>(&mut self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, PlayerError> {
        let (reply, mut response) = tokio::sync::oneshot::channel();
        self.actor.handle(command(reply));
        response.try_recv().expect("the command was answered")
    }

    fn play(&mut self) {
        self.ask(Command::Play).expect("the fixture plays");
    }

    fn calls(&self) -> usize {
        self.observer.calls().len()
    }
}

fn harness(files: &[&str]) -> Harness {
    harness_of(
        files
            .iter()
            .enumerate()
            .map(|(index, file)| track(file, &format!("t{index}")))
            .collect(),
    )
}

fn harness_of(tracks: Vec<Arc<Track>>) -> Harness {
    let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
    let observer = sink.observer();
    observer.hold();
    let (inbox, receiver) = mpsc::unbounded_channel();
    let inbox_for_search = inbox.clone();
    let engine = Engine::spawn_with(
        Box::new(sink),
        DeviceWatch::fake(),
        Duration::ZERO,
        inbox,
        Box::new(aeri_engine::fake_open),
    )
    .expect("the engine starts");
    let mut sequence = Sequence::new(1);
    let list = sequence.create_playlist("list".to_owned());
    let ids = sequence.append(list, tracks).expect("exists");
    let (publisher, _) = watch::channel(Actor::snapshot(
        &sequence,
        None,
        None,
        Volume::UNITY,
        ReplayGainMode::default(),
    ));
    let directory = tempfile::tempdir().expect("the temporary directory is created");
    let library = Library::open(
        &directory.path().join("library.db"),
        mpsc::unbounded_channel::<Message>().0,
    )
    .expect("the library opens");
    Harness {
        _directory: directory,
        actor: Actor::new(
            Restored {
                sequence,
                volume: Volume::UNITY,
                replay_gain: ReplayGainMode::default(),
                resume: None,
            },
            engine,
            Publishers {
                state: publisher,
                jobs: watch::channel(Arc::from([])).0,
            },
            library,
            Searcher::spawn(inbox_for_search).expect("the search thread starts"),
        ),
        observer,
        list,
        ids,
        _inbox: receiver,
    }
}

fn offered(harness: &Harness, index: usize) -> Arc<Track> {
    Arc::clone(&harness.actor.offers[index].track)
}

fn in_slot(harness: &Harness) -> Option<Item> {
    harness
        .actor
        .in_slot
        .as_ref()
        .map(|(next, _)| next.item.clone())
}

fn skip_next(harness: &Harness) -> Option<Item> {
    let next = harness.actor.sequence.peek_skip_next();
    next.map(|next| next.item)
}

/// `item` as a start from outside the queue.
fn upcoming(item: Item) -> Upcoming {
    Upcoming { item, queued: None }
}

fn stored_queue(harness: &Harness) -> Vec<Item> {
    let places = harness.actor.stored_queue.iter();
    places.map(|place| place.item.clone()).collect()
}

fn stranger() -> Arc<Track> {
    track("sine.flac", "stranger")
}

// ---- a track put back by a seek ----

#[test]
fn a_track_put_back_is_still_to_come_and_is_offered_again() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);
    harness
        .actor
        .on_event(EngineEvent::TookNext(Arc::clone(&slot)));

    harness.actor.on_event(EngineEvent::PutBack(slot));

    assert!(harness.actor.ahead.is_empty());
    assert_eq!(harness.actor.sequence.cursor(), Some(harness.ids[0]));
    assert_eq!(in_slot(&harness), Some(harness.at(1)));
}

/// It is offered again after the rewind, and fails again.
#[test]
fn a_file_that_would_not_open_is_not_counted_twice_across_a_put_back() {
    let mut harness = harness(&["sine.flac", "missing.flac", "sine.flac"]);
    harness.play();
    let missing = offered(&harness, 0);
    harness.actor.on_event(EngineEvent::Failed(missing));
    let slot = Arc::clone(&harness.actor.offers.back().expect("offered").track);
    harness
        .actor
        .on_event(EngineEvent::TookNext(Arc::clone(&slot)));

    harness.actor.on_event(EngineEvent::PutBack(slot));

    assert_eq!(harness.actor.failures, 0);
}

#[test]
fn a_put_back_of_a_track_no_longer_ahead_is_ignored() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let calls = harness.calls();
    let offers = harness.actor.offers.len();

    harness.actor.on_event(EngineEvent::PutBack(stranger()));

    assert_eq!(harness.actor.offers.len(), offers);
    assert_eq!(harness.calls(), calls);
}

// ---- is_active and refill ----

#[test]
fn a_stopped_player_is_not_active_and_does_not_fill_the_slot() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);

    assert!(!harness.actor.is_active());
    harness.actor.refill();

    assert!(harness.actor.offers.is_empty());
    assert_eq!(in_slot(&harness), None);
    assert_eq!(harness.calls(), 0);
}

#[test]
fn a_player_is_active_when_something_plays_or_has_been_taken() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    let offer = |item| Offer {
        item,
        place: None,
        queued: None,
        track: stranger(),
        unopened: false,
    };

    harness.actor.ahead.push_back(offer(harness.at(0)));
    assert!(harness.actor.is_active());
    harness.actor.ahead.clear();
    assert!(!harness.actor.is_active());
    harness.actor.playing = Some(offer(harness.at(0)));
    assert!(harness.actor.is_active());
}

#[test]
fn starting_a_track_offers_the_next_one_and_refilling_again_offers_nothing_new() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);

    harness.play();
    assert_eq!(harness.actor.offers.len(), 1);
    assert_eq!(in_slot(&harness), Some(harness.at(1)));
    harness.actor.refill();

    assert_eq!(harness.actor.offers.len(), 1);
}

#[test]
fn a_changed_answer_is_offered_and_clearing_it_empties_the_slot() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();

    let (playlist, entry) = (harness.list, harness.ids[2]);
    harness
        .ask(|reply| Command::Enqueue {
            playlist,
            entries: vec![entry],
            before: None,
            reply,
        })
        .expect("exists");
    assert_eq!(in_slot(&harness), Some(harness.at(2)));
    assert_eq!(harness.actor.offers.len(), 2);

    harness
        .ask(|reply| Command::SetStopAfterCurrent { stop: true, reply })
        .expect("answered");
    assert_eq!(in_slot(&harness), None);
    assert_eq!(harness.actor.offers.len(), 2);
}

#[test]
fn unreported_offers_are_kept_up_to_a_limit_and_the_oldest_go_first() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let (list, x, y) = (harness.list, harness.ids[1], harness.ids[2]);

    for round in 0..(UNREPORTED_OFFERS + 4) {
        let entry = if round % 2 == 0 { y } else { x };
        harness
            .actor
            .sequence
            .enqueue(list, &[entry], None)
            .expect("exists");
        harness.actor.refill();
        let front = harness.actor.sequence.peek_next().expect("queued");
        harness.actor.sequence.take(front);
        assert_eq!(
            harness.actor.offers.len(),
            (round + 2).min(UNREPORTED_OFFERS),
            "round {round}"
        );
    }
}

// ---- events ----

#[test]
fn taking_a_slot_moves_the_sequence_and_a_stranger_is_ignored() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);

    harness.actor.on_event(EngineEvent::TookNext(stranger()));
    assert_eq!(harness.actor.offers.len(), 1);
    assert!(harness.actor.ahead.is_empty());

    harness.actor.on_event(EngineEvent::TookNext(slot));
    assert_eq!(harness.actor.sequence.current(), Some(harness.at(1)));
    assert_eq!(harness.actor.ahead.len(), 1);
    assert_eq!(in_slot(&harness), Some(harness.at(2)));
    assert_eq!(harness.actor.offers.len(), 1);
}

#[test]
fn hearing_a_taken_track_makes_it_the_current_one_and_clears_the_failure_count() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);
    harness
        .actor
        .on_event(EngineEvent::TookNext(Arc::clone(&slot)));
    harness.actor.failures = 3;

    harness.actor.on_event(EngineEvent::NowPlaying(stranger()));
    assert_eq!(harness.actor.failures, 3);
    assert_eq!(
        harness.actor.playing.as_ref().map(|o| o.item.clone()),
        Some(harness.at(0))
    );

    harness.actor.on_event(EngineEvent::NowPlaying(slot));
    assert_eq!(harness.actor.failures, 0);
    assert_eq!(
        harness.actor.playing.as_ref().map(|o| o.item.clone()),
        Some(harness.at(1))
    );
    assert!(harness.actor.ahead.is_empty());
}

#[test]
fn a_slot_that_failed_to_open_is_passed_over_counted_and_replaced_by_the_next() {
    let mut harness = harness(&["sine.flac", "missing.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);

    harness.actor.on_event(EngineEvent::Failed(slot));

    assert_eq!(harness.actor.failures, 1);
    assert_eq!(harness.actor.sequence.current(), Some(harness.at(1)));
    assert_eq!(in_slot(&harness), Some(harness.at(2)));
    assert_eq!(harness.actor.offers.len(), 1);
}

/// The engine plays on with the first track, so the third is not the next one after it.
#[test]
fn a_track_after_one_that_failed_to_open_follows_the_one_still_playing() {
    let numbered = |file: &str, number: &str| {
        let tags = [("ALBUM", "Takk"), ("TRACKNUMBER", number)];
        Arc::new(Track {
            tags: tags
                .into_iter()
                .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
                .collect(),
            ..Track::new(Source::File(file.into()))
        })
    };
    let mut harness = harness_of(vec![
        numbered("sine.flac", "1"),
        numbered("missing.flac", "2"),
        numbered("sine.flac", "3"),
    ]);
    harness.play();
    let slot = offered(&harness, 0);

    harness.actor.on_event(EngineEvent::Failed(slot));

    let wanted = Upcoming::from(Position {
        playlist: harness.list,
        entry: harness.ids[2],
    });
    assert_eq!(harness.actor.in_slot, Some((wanted, Transition::Crossfade)));
}

#[test]
fn a_failure_while_decoding_a_track_being_heard_or_taken_is_counted() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let playing = Arc::clone(&harness.actor.playing.as_ref().expect("playing").track);
    let slot = offered(&harness, 0);
    harness
        .actor
        .on_event(EngineEvent::TookNext(Arc::clone(&slot)));

    harness.actor.on_event(EngineEvent::Failed(playing));
    assert_eq!(harness.actor.failures, 1);
    harness.actor.on_event(EngineEvent::Failed(slot));
    assert_eq!(harness.actor.failures, 2);
}

#[test]
fn a_failure_event_about_a_track_it_does_not_know_is_ignored() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();

    harness.actor.on_event(EngineEvent::Failed(stranger()));

    assert_eq!(harness.actor.failures, 0);
    assert_eq!(harness.actor.offers.len(), 1);
}

// ---- the end of playback ----

#[test]
fn an_end_event_with_nothing_playing_is_ignored_even_if_the_sequence_has_a_next() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    let before = harness.calls();

    harness.actor.on_event(EngineEvent::Ended);

    assert!(harness.actor.playing.is_none());
    assert_eq!(harness.calls(), before);
}

#[test]
fn an_end_event_while_the_engine_is_playing_is_stale_and_ignored() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();

    harness.actor.on_event(EngineEvent::Ended);

    assert_eq!(
        harness.actor.playing.as_ref().map(|o| o.item.clone()),
        Some(harness.at(0))
    );
    assert_eq!(harness.actor.offers.len(), 1);
}

#[test]
fn when_playback_ended_and_the_sequence_has_a_next_it_is_started() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    block_on(harness.actor.engine.stop()).expect("the engine stops");

    harness.actor.on_event(EngineEvent::Ended);

    assert_eq!(
        harness.actor.playing.as_ref().map(|o| o.item.clone()),
        Some(harness.at(1))
    );
}

#[test]
fn when_playback_ended_with_stop_after_current_it_stays_stopped_and_the_flag_clears() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    harness.actor.sequence.set_stop_after_current(true);
    block_on(harness.actor.engine.stop()).expect("the engine stops");
    harness.actor.failures = 2;

    harness.actor.on_event(EngineEvent::Ended);

    assert!(harness.actor.playing.is_none());
    assert!(!harness.actor.sequence.stop_after_current());
    assert_eq!(harness.actor.failures, 0);
}

#[test]
fn an_output_failure_stops_even_with_a_next_track_and_a_queue() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    harness
        .actor
        .sequence
        .enqueue(harness.list, &[harness.ids[1]], None)
        .expect("exists");
    let playing = Arc::clone(&harness.actor.playing.as_ref().expect("plays").track);

    harness.actor.on_event(EngineEvent::OutputFailed {
        track: playing,
        at: Some(Duration::from_millis(500)),
    });

    assert!(harness.actor.playing.is_none());
    assert!(harness.actor.offers.is_empty());
    assert_eq!(in_slot(&harness), None);
    assert_eq!(harness.actor.transport(), None);
}

#[test]
fn an_output_failure_from_before_the_last_play_is_ignored() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();

    harness.actor.on_event(EngineEvent::OutputFailed {
        track: stranger(),
        at: Some(Duration::from_millis(500)),
    });

    assert_eq!(
        harness.actor.playing.as_ref().map(|o| o.item.clone()),
        Some(harness.at(0))
    );
    assert!(harness.actor.transport().is_some());
}

fn lost(harness: &mut Harness, track: Arc<Track>, at: Option<Duration>) {
    harness
        .actor
        .on_event(EngineEvent::OutputFailed { track, at });
}

fn heard(harness: &Harness) -> Arc<Track> {
    Arc::clone(&harness.actor.playing.as_ref().expect("plays").track)
}

const HALF: Duration = Duration::from_millis(500);

#[test]
fn an_output_failure_after_a_take_leaves_the_order_at_the_entry_heard() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let (playing, slot) = (heard(&harness), offered(&harness, 0));
    harness.actor.on_event(EngineEvent::TookNext(slot));

    lost(&mut harness, playing, Some(HALF));

    let item = harness.at(0);
    assert_eq!(
        harness.actor.resume,
        Some(ResumePoint {
            item: item.clone(),
            at: HALF
        })
    );
    assert_eq!(harness.actor.sequence.current(), Some(item));
    assert_eq!(skip_next(&harness), Some(harness.at(1)));
}

/// Playing a queued file after the first entry, the order's next one taken and not yet heard.
fn taken_ahead_of_a_queued_file() -> Harness {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let loose = vec![track("sine.flac", "loose")];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks: loose,
            before: None,
            reply,
        })
        .expect("queued");
    harness.ask(Command::Next).expect("skips to the queued one");
    let slot = offered(&harness, 0);
    harness.actor.on_event(EngineEvent::TookNext(slot));
    harness.actor.publish();
    harness
}

#[test]
fn an_output_failure_during_a_queued_file_keeps_the_entry_taken_after_it_next() {
    let mut harness = taken_ahead_of_a_queued_file();
    let playing = heard(&harness);

    lost(&mut harness, playing, Some(HALF));

    assert_eq!(skip_next(&harness), Some(harness.at(1)));
}

#[test]
fn quitting_during_a_queued_file_stores_the_place_before_the_entry_taken_after_it() {
    let harness = taken_ahead_of_a_queued_file();

    assert_eq!(harness.actor.kept(None).cursor, Some(harness.ids[0]));
}

#[test]
fn an_output_failure_during_a_queued_file_played_before_the_order_keeps_its_start_next() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    let loose = vec![track("sine.flac", "loose")];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks: loose,
            before: None,
            reply,
        })
        .expect("queued");
    harness.play();
    let slot = offered(&harness, 0);
    harness.actor.on_event(EngineEvent::TookNext(slot));
    let playing = heard(&harness);

    lost(&mut harness, playing, Some(HALF));

    assert_eq!(skip_next(&harness), Some(harness.at(0)));
}

#[test]
fn quitting_while_the_next_entry_is_only_decoded_stores_the_place_of_the_one_heard() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);

    harness.actor.on_event(EngineEvent::TookNext(slot));

    assert_eq!(harness.actor.kept(None).cursor, Some(harness.ids[0]));
    harness.actor.publish();
    assert_eq!(harness.actor.stored_queue, []);
}

#[test]
fn removing_the_place_behind_a_queued_file_moves_it_back_one() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    harness.ask(Command::Next).expect("skips to the second");
    let loose = vec![track("sine.flac", "loose")];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks: loose,
            before: None,
            reply,
        })
        .expect("queued");
    harness.ask(Command::Next).expect("skips to the queued one");
    let slot = offered(&harness, 0);
    harness.actor.on_event(EngineEvent::TookNext(slot));
    harness.actor.publish();
    let (from, entries) = (harness.list, vec![harness.ids[1]]);

    harness
        .ask(|reply| {
            Command::Playlist(PlaylistCommand::Remove {
                from,
                entries,
                reply,
            })
        })
        .expect("removed");

    assert_eq!(harness.actor.kept(None).cursor, Some(harness.ids[0]));
    let playing = heard(&harness);
    lost(&mut harness, playing, Some(HALF));
    assert_eq!(skip_next(&harness), Some(harness.at(2)));
}

/// Playing the first entry, a queued file taken after it and not yet heard.
fn queued_file_taken() -> (Harness, Item) {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    let loose = track("sine.flac", "loose");
    let tracks = vec![Arc::clone(&loose)];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks,
            before: None,
            reply,
        })
        .expect("queued");
    let slot = Arc::clone(&harness.actor.offers.back().expect("offered").track);
    harness.actor.on_event(EngineEvent::TookNext(slot));
    harness.actor.publish();
    (harness, Item::Track(loose))
}

#[test]
fn quitting_while_a_queued_file_is_only_decoded_keeps_it_queued() {
    let (harness, queued) = queued_file_taken();

    assert_eq!(stored_queue(&harness), [queued]);
}

#[test]
fn a_queued_file_taken_and_not_heard_goes_back_as_the_place_it_was() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    let tracks = vec![track("sine.flac", "loose")];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks,
            before: None,
            reply,
        })
        .expect("queued");
    let places: Vec<Queued> = harness.actor.sequence.queue().collect();
    let slot = Arc::clone(&harness.actor.offers.back().expect("offered").track);
    harness.actor.on_event(EngineEvent::TookNext(slot));
    assert_eq!(harness.actor.sequence.queue().len(), 0);

    stop(&mut harness);

    assert_eq!(harness.actor.sequence.queue().collect::<Vec<_>>(), places);
}

#[test]
fn an_entry_passed_over_does_not_count_in_the_saved_place() {
    let mut harness = harness(&["sine.flac", "missing.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);

    harness.actor.on_event(EngineEvent::Failed(slot));

    assert_eq!(harness.actor.kept(None).cursor, Some(harness.ids[0]));
}

/// The entry of an autoplaylist being heard, dropped because an older one takes its file.
#[test]
fn a_place_behind_a_dropped_entry_moves_to_the_one_kept() {
    let mut harness = harness(&[]);
    let list = harness.list;
    let query = Query::parse("", &aeri_script::Fallbacks::default()).expect("parses");
    harness.actor.fill(list, query);
    harness.actor.searched(Found {
        playlist: list,
        version: 0,
        tracks: vec![
            track("sine.flac", "kept"),
            track("sine.mp3", "between"),
            track("sine-48k.flac", "dropped"),
        ],
    });
    let ids: Vec<EntryId> = harness
        .actor
        .sequence
        .playlist(list)
        .expect("exists")
        .entries()
        .iter()
        .map(|entry| entry.id)
        .collect();
    harness.play();
    harness.ask(Command::Next).expect("skips to the second");
    harness.ask(Command::Next).expect("skips to the third");
    harness.actor.publish();

    harness.actor.on_library(LibraryEvent::Moved(vec![(
        "sine-48k.flac".into(),
        "sine.flac".into(),
    )]));

    let playing = harness.actor.playing.as_ref().expect("plays");
    assert_eq!(playing.place, Some(ids[0]));
}

/// An autoplaylist playing its first entry, with its last queued and then moved onto the file
/// of the second, before the engine said that it had taken it.
#[test]
fn a_queued_entry_taken_as_it_is_dropped_leaves_the_queue_and_plays_as_the_one_kept() {
    let mut harness = harness(&[]);
    let list = harness.list;
    let query = Query::parse("", &aeri_script::Fallbacks::default()).expect("parses");
    harness.actor.fill(list, query);
    harness.actor.searched(Found {
        playlist: list,
        version: 0,
        tracks: vec![
            track("sine.flac", "first"),
            track("sine.mp3", "kept"),
            track("sine-48k.flac", "dropped"),
        ],
    });
    let entries: Vec<Position> = harness
        .actor
        .sequence
        .playlist(list)
        .expect("exists")
        .entries()
        .iter()
        .map(|entry| Position {
            playlist: list,
            entry: entry.id,
        })
        .collect();
    harness.play();
    harness
        .actor
        .sequence
        .enqueue(list, &[entries[2].entry], None)
        .expect("the entry exists");
    harness.actor.refill();
    let slot = Arc::clone(&harness.actor.offers.back().expect("offered").track);

    harness.actor.on_library(LibraryEvent::Moved(vec![(
        "sine-48k.flac".into(),
        "sine.mp3".into(),
    )]));
    harness.actor.on_event(EngineEvent::TookNext(slot));

    assert_eq!(queued(&harness), []);
    assert_eq!(
        harness.actor.sequence.current(),
        Some(Item::Entry(entries[1]))
    );
}

#[test]
fn an_output_failure_naming_a_taken_track_carries_on_with_it() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);
    harness
        .actor
        .on_event(EngineEvent::TookNext(Arc::clone(&slot)));

    lost(&mut harness, slot, Some(Duration::ZERO));

    assert_eq!(
        harness
            .actor
            .resume
            .as_ref()
            .map(|resume| resume.item.clone()),
        Some(harness.at(1))
    );
}

#[test]
fn next_after_an_interrupted_queued_entry_follows_the_order_from_before_it() {
    let mut harness = harness(&["sine.flac", "sine.flac", "sine.flac"]);
    harness
        .actor
        .sequence
        .enqueue(harness.list, &[harness.ids[2]], None)
        .expect("exists");
    harness.play();
    let playing = heard(&harness);

    lost(&mut harness, playing, Some(HALF));

    assert_eq!(skip_next(&harness), Some(harness.at(0)));
}

#[test]
fn a_track_lost_once_heard_to_its_end_leaves_nothing_to_resume() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    harness.actor.sequence.set_stop_after_current(true);
    let playing = heard(&harness);

    lost(&mut harness, playing, None);

    assert!(!harness.actor.sequence.stop_after_current());

    assert!(harness.actor.playing.is_none());
    assert_eq!(harness.actor.resume, None);
    harness.play();
    assert_eq!(
        harness.actor.playing.as_ref().map(|o| o.item.clone()),
        Some(harness.at(1))
    );
}

#[test]
fn an_output_failure_about_a_removed_entry_leaves_nothing_to_resume() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness.play();
    let playing = heard(&harness);
    harness
        .actor
        .sequence
        .remove(harness.list, &[harness.ids[0]])
        .expect("exists");

    lost(&mut harness, playing, Some(HALF));

    assert_eq!(harness.actor.resume, None);
}

#[test]
fn where_an_output_failure_left_off_is_stored_at_once() {
    let mut harness = harness(&["sine.flac"]);
    // The harness builds its sequence in memory; the library keeps only entries it has.
    let (list, ids) = (harness.list, harness.ids.clone());
    harness.actor.send(persist::create_playlist(list, "list"));
    let entry = harness.actor.track_at(&harness.at(0)).expect("exists");
    harness
        .actor
        .send(persist::insert(list, None, &ids, &[entry]));
    harness.play();
    // The entry is already stored as playing, so only how far in has changed.
    harness.actor.persist();
    let playing = heard(&harness);

    lost(&mut harness, playing, Some(HALF));
    // As the actor does once it has handled the event.
    harness.actor.flush();

    let stored = harness.actor.library.session().expect("the library loads");
    assert_eq!(
        stored
            .state
            .and_then(|state| state.resume)
            .map(|resume| resume.position),
        Some(HALF)
    );
}

// ---- starting a track ----

#[test]
fn a_jump_does_not_consume_the_queue_but_an_ordinary_start_does() {
    let mut harness = harness(&["sine.flac", "sine.flac"]);
    harness
        .actor
        .sequence
        .enqueue(harness.list, &[harness.ids[0]], None)
        .expect("exists");

    harness
        .actor
        .begin(upcoming(harness.at(0)), true)
        .expect("plays");
    assert_eq!(harness.actor.sequence.queue().len(), 1);
    let front = harness.actor.sequence.peek_skip_next().expect("queued");
    harness.actor.begin(front, false).expect("plays");
    assert_eq!(harness.actor.sequence.queue().len(), 0);
}

#[test]
fn starting_a_track_that_is_gone_is_an_error() {
    let mut harness = harness(&["sine.flac"]);
    let gone = harness.at(0);
    harness
        .actor
        .sequence
        .remove(harness.list, &[harness.ids[0]])
        .expect("exists");

    let result = harness.actor.begin(upcoming(gone), false);

    assert!(
        matches!(result, Err(PlayerError::Sequence(_))),
        "{result:?}"
    );
}

#[derive(Debug, thiserror::Error)]
#[error("the disk is full")]
struct Inner;

#[derive(Debug, thiserror::Error)]
#[error("cannot write")]
struct Middle(#[source] Inner);

#[derive(Debug, thiserror::Error)]
#[error("cannot save the file")]
struct Outer(#[source] Middle);

#[test]
fn a_logged_error_names_every_cause_outermost_first() {
    assert_eq!(
        chain(&Outer(Middle(Inner))),
        "cannot save the file: cannot write: the disk is full"
    );
}

#[test]
fn an_error_without_a_cause_is_just_its_message() {
    assert_eq!(chain(&Inner), "the disk is full");
}

#[test]
fn once_as_many_slots_have_failed_as_the_playlist_has_entries_the_slot_is_left_empty() {
    let mut harness = harness(&["sine.flac", "missing.flac"]);
    harness
        .actor
        .sequence
        .set_order(PlaybackOrder::RepeatPlaylist);
    harness.play();
    let slot = offered(&harness, 0);
    harness.actor.failures = 1;

    harness.actor.on_event(EngineEvent::Failed(slot));

    assert_eq!(harness.actor.failures, 2);
    assert_eq!(in_slot(&harness), None);
    assert!(harness.actor.offers.is_empty());
}

// ---- autoplaylist searches ----

#[test]
fn only_the_newest_search_answer_for_a_playlist_is_applied() {
    let mut harness = harness(&[]);
    let list = harness.list;
    let query = Query::parse("", &aeri_script::Fallbacks::default()).expect("parses");
    harness
        .actor
        .sequence
        .set_fill(list, Some(Fill::Query(query)))
        .expect("the playlist exists");
    harness.actor.search(list);
    harness.actor.search(list);
    let entries = |harness: &Harness| harness.actor.sequence.playlist(list).map(|list| list.len());

    harness.actor.searched(Found {
        playlist: list,
        version: 0,
        tracks: vec![track("sine.flac", "stale")],
    });
    assert_eq!(entries(&harness), Some(0), "the older answer is ignored");

    harness.actor.searched(Found {
        playlist: list,
        version: 1,
        tracks: vec![track("sine.flac", "current")],
    });
    assert_eq!(entries(&harness), Some(1), "the newest answer is applied");

    harness.actor.searched(Found {
        playlist: list,
        version: 1,
        tracks: Vec::new(),
    });
    assert_eq!(entries(&harness), Some(1), "an answer is applied once");
}

#[test]
fn a_caller_has_its_autoplaylist_only_once_the_entries_are_sent_to_be_stored() {
    let mut harness = harness(&[]);
    let query = Query::parse("", &aeri_script::Fallbacks::default()).expect("parses");
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    harness.actor.create_autoplaylist("auto", query, reply);
    // As the actor does once it has handled the command.
    harness.actor.flush();
    assert!(answer.try_recv().is_err(), "the search is under way");
    let playlists = harness.actor.sequence.playlists();
    let created = playlists.last().expect("it is created").id();

    harness.actor.searched(Found {
        playlist: created,
        version: 0,
        tracks: vec![track("sine.flac", "found")],
    });

    answer.try_recv().expect("answered").expect("it is created");
    let stored = harness.actor.library.session().expect("the library loads");
    let entries = stored.playlists.iter().map(|list| list.entries.len());
    assert_eq!(entries.collect::<Vec<_>>(), [1]);
}

/// The library tells of a move before it publishes the snapshot that has it, so a query set in
/// between is run over the old paths.
#[test]
fn a_search_over_the_library_from_before_a_move_leaves_the_entry_its_id_and_queue_place() {
    let mut harness = harness(&[]);
    let list = harness.list;
    let query = Query::parse("", &aeri_script::Fallbacks::default()).expect("parses");
    harness.actor.fill(list, query.clone());
    harness.actor.searched(Found {
        playlist: list,
        version: 0,
        tracks: vec![track("old.flac", "t")],
    });
    let entries = |harness: &Harness| -> Vec<(EntryId, Source)> {
        let list = harness.actor.sequence.playlist(list).expect("exists");
        list.entries()
            .iter()
            .map(|entry| (entry.id, entry.track.source.clone()))
            .collect()
    };
    let id = entries(&harness)[0].0;
    let position = Position {
        playlist: list,
        entry: id,
    };
    harness
        .actor
        .sequence
        .enqueue(position.playlist, &[position.entry], None)
        .expect("the entry exists");
    let moved = vec![(id, Source::File("new.flac".into()))];

    harness.actor.on_library(LibraryEvent::Moved(vec![(
        "old.flac".into(),
        "new.flac".into(),
    )]));
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    harness
        .actor
        .handle(Command::Playlist(PlaylistCommand::SetQuery {
            playlist: list,
            query,
            reply,
        }));
    harness.actor.searched(Found {
        playlist: list,
        version: 1,
        tracks: vec![track("old.flac", "t")],
    });

    assert_eq!(entries(&harness), moved);
    assert_eq!(queued(&harness), [Item::Entry(position)]);

    // The snapshot with the move is published, and the query is run over it.
    harness.actor.on_library(LibraryEvent::Changed);
    harness.actor.searched(Found {
        playlist: list,
        version: 2,
        tracks: vec![track("new.flac", "t")],
    });

    assert_eq!(entries(&harness), moved);
    assert_eq!(queued(&harness), [Item::Entry(position)]);
    answer
        .try_recv()
        .expect("the query is answered")
        .expect("the query was set");
}

// ---- skipping after the engine took ahead ----

/// Plays `files`, with the engine one track ahead of what is heard.
fn ran_ahead(files: &[&str]) -> Harness {
    let mut harness = harness(files);
    harness.play();
    take_slot(&mut harness);
    harness
}

fn take_slot(harness: &mut Harness) {
    let slot = offered(harness, 0);
    harness.actor.on_event(EngineEvent::TookNext(slot));
    harness.actor.publish();
}

fn playing(harness: &Harness) -> Option<Item> {
    harness
        .actor
        .playing
        .as_ref()
        .map(|offer| offer.item.clone())
}

#[test]
fn next_after_a_take_plays_the_track_taken() {
    let mut harness = ran_ahead(&["sine.flac"; 4]);

    harness.ask(Command::Next).expect("skips");

    assert_eq!(playing(&harness), Some(harness.at(1)));
}

fn enqueue(harness: &mut Harness, index: usize) {
    let (list, entry) = (harness.list, harness.ids[index]);
    harness
        .actor
        .sequence
        .enqueue(list, &[entry], None)
        .expect("exists");
    harness.actor.refill();
}

#[test]
fn next_after_a_queued_entry_was_taken_plays_it() {
    for order in [PlaybackOrder::Default, PlaybackOrder::Shuffle] {
        let mut harness = harness(&["sine.flac"; 4]);
        harness.actor.sequence.set_order(order);
        harness.play();
        enqueue(&mut harness, 3);
        harness.actor.offers.pop_front();
        take_slot(&mut harness);

        harness.ask(Command::Next).expect("skips");

        assert_eq!(playing(&harness), Some(harness.at(3)), "{order:?}");
        assert_eq!(harness.actor.sequence.queue().count(), 0, "{order:?}");
    }
}

#[test]
fn previous_after_a_take_goes_to_the_track_before_the_one_heard() {
    let mut harness = ran_ahead(&["sine.flac"; 4]);
    let slot = Arc::clone(&harness.actor.ahead[0].track);
    harness.actor.on_event(EngineEvent::NowPlaying(slot));
    take_slot(&mut harness);

    harness.ask(Command::Previous).expect("goes back");

    assert_eq!(playing(&harness), Some(harness.at(0)));
}

#[test]
fn previous_with_nothing_before_the_track_heard_changes_nothing() {
    let mut harness = ran_ahead(&["sine.flac"; 4]);
    let (calls, current) = (harness.calls(), harness.actor.sequence.current());

    harness
        .ask(Command::Previous)
        .expect("nothing to do is fine");

    assert_eq!(playing(&harness), Some(harness.at(0)));
    assert_eq!(harness.actor.sequence.current(), current);
    assert_eq!(harness.actor.ahead.len(), 1);
    assert_eq!(harness.calls(), calls);
}

#[test]
fn previous_under_repeat_leaves_the_only_entry_playing() {
    let mut harness = harness(&["sine.flac"]);
    harness
        .actor
        .sequence
        .set_order(PlaybackOrder::RepeatPlaylist);
    harness.play();
    let calls = harness.calls();

    harness
        .ask(Command::Previous)
        .expect("nothing to do is fine");

    assert_eq!(playing(&harness), Some(harness.at(0)));
    assert_eq!(harness.calls(), calls);
}

#[test]
fn previous_after_a_queued_entry_was_taken_leaves_it_queued() {
    let mut harness = harness(&["sine.flac"; 4]);
    harness.play();
    harness.ask(Command::Next).expect("skips");
    enqueue(&mut harness, 3);
    harness.actor.offers.pop_front();
    take_slot(&mut harness);

    harness.ask(Command::Previous).expect("goes back");

    assert_eq!(playing(&harness), Some(harness.at(0)));
    assert_eq!(queued(&harness), vec![harness.at(3)]);
}

#[test]
fn skipping_after_a_take_in_shuffle_moves_from_the_track_heard() {
    for skipped in [true, false] {
        let mut harness = harness(&["sine.flac"; 6]);
        harness.actor.sequence.set_order(PlaybackOrder::Shuffle);
        harness.play();
        let first = playing(&harness);
        harness.ask(Command::Next).expect("skips");
        let second = playing(&harness);
        let third = in_slot(&harness);
        take_slot(&mut harness);

        if !skipped {
            harness.ask(Command::Previous).expect("goes back");
            assert_eq!(playing(&harness), first);
            harness.ask(Command::Next).expect("skips");
            assert_eq!(playing(&harness), second);
        }
        // What was taken and not heard still has its turn.
        harness.ask(Command::Next).expect("skips");
        assert_eq!(playing(&harness), third);
    }
}

#[test]
fn a_skip_that_plays_nothing_keeps_what_was_taken_as_taken() {
    let mut harness = harness(&["sine.flac", "missing.flac", "missing.flac"]);
    harness.play();
    take_slot(&mut harness);
    let taken = harness.actor.sequence.current();

    harness
        .ask(Command::Next)
        .expect_err("nothing else can be played");

    assert_eq!(playing(&harness), Some(harness.at(0)));
    assert_eq!(harness.actor.sequence.current(), taken);
}

#[test]
fn next_in_shuffle_plays_the_first_of_the_pass_taken_during_a_queued_file() {
    for seed_entries in [4, 6, 9] {
        let mut harness = harness(&vec!["sine.flac"; seed_entries]);
        harness.actor.sequence.set_order(PlaybackOrder::Shuffle);
        harness
            .actor
            .sequence
            .enqueue_tracks(vec![track("sine.flac", "loose")], None);
        harness.play();
        let taken = in_slot(&harness);
        take_slot(&mut harness);

        harness.ask(Command::Next).expect("skips");

        assert_eq!(playing(&harness), taken, "{seed_entries} entries");
    }
}

// ---- going back to what is heard ----

fn stop(harness: &mut Harness) {
    harness.ask(Command::Stop).expect("stops");
}

fn queued(harness: &Harness) -> Vec<Item> {
    let places = harness.actor.sequence.queue();
    places.map(|place| place.item).collect()
}

#[test]
fn stopping_after_a_take_leaves_the_track_taken_still_to_come() {
    for order in [PlaybackOrder::Default, PlaybackOrder::Shuffle] {
        let mut harness = harness(&["sine.flac"; 6]);
        harness.actor.sequence.set_order(order);
        harness.play();
        let taken = in_slot(&harness);
        take_slot(&mut harness);

        stop(&mut harness);

        assert_eq!(skip_next(&harness), taken, "{order:?}");
    }
}

#[test]
fn starting_another_track_leaves_the_track_taken_still_to_come() {
    let mut harness = harness(&["sine.flac"; 6]);
    harness.actor.sequence.set_order(PlaybackOrder::Shuffle);
    harness.play();
    let taken = in_slot(&harness);
    take_slot(&mut harness);
    let heard = playing(&harness);
    let other = (0..6)
        .map(|index| harness.at(index))
        .find(|item| Some(item) != taken.as_ref() && Some(item) != heard.as_ref())
        .expect("six entries");

    harness.actor.begin(upcoming(other), true).expect("plays");

    assert_eq!(skip_next(&harness), taken);
}

#[test]
fn stopping_or_starting_another_track_keeps_a_queued_entry_that_was_taken() {
    for stopped in [true, false] {
        let mut harness = harness(&["sine.flac"; 4]);
        harness.play();
        enqueue(&mut harness, 3);
        harness.actor.offers.pop_front();
        take_slot(&mut harness);

        if stopped {
            stop(&mut harness);
        } else {
            harness
                .actor
                .begin(upcoming(harness.at(2)), true)
                .expect("plays");
        }

        assert_eq!(queued(&harness), [harness.at(3)], "stopped: {stopped}");
    }
}

#[test]
fn stopping_after_a_take_from_a_newly_active_playlist_starts_that_one_from_the_top() {
    let mut harness = harness(&["sine.flac"; 2]);
    harness.play();
    let other = harness.actor.sequence.create_playlist("other".to_owned());
    let ids = harness
        .actor
        .sequence
        .append(
            other,
            vec![track("sine.flac", "x"), track("sine.flac", "y")],
        )
        .expect("exists");
    harness
        .ask(|reply| Command::SetActive {
            playlist: other,
            reply,
        })
        .expect("exists");
    let slot = Arc::clone(&harness.actor.offers.back().expect("offered").track);
    harness.actor.on_event(EngineEvent::TookNext(slot));

    stop(&mut harness);

    let first = Item::Entry(Position {
        playlist: other,
        entry: ids[0],
    });
    assert_eq!(skip_next(&harness), Some(first));
}

/// `a` heard from the order, the third entry queued and playing, `b` taken after it.
fn taken_ahead_of_a_queued_entry() -> Harness {
    let mut harness = harness(&["sine.flac"; 4]);
    harness.play();
    enqueue(&mut harness, 2);
    harness.ask(Command::Next).expect("skips to the queued one");
    take_slot(&mut harness);
    harness
}

#[test]
fn an_output_failure_in_a_queued_entry_leaves_the_order_where_the_queue_interrupted_it() {
    let mut harness = taken_ahead_of_a_queued_entry();
    let track = heard(&harness);

    lost(&mut harness, track, Some(HALF));

    assert_eq!(skip_next(&harness), Some(harness.at(1)));
    harness.play();
    assert_eq!(playing(&harness), Some(harness.at(2)));
    assert_eq!(skip_next(&harness), Some(harness.at(1)));
}

#[test]
fn resuming_a_queued_entry_from_another_playlist_leaves_the_active_one() {
    let mut harness = harness(&["sine.flac"; 3]);
    harness.play();
    let other = harness.actor.sequence.create_playlist("other".to_owned());
    let ids = harness
        .actor
        .sequence
        .append(other, vec![track("sine.flac", "x")])
        .expect("exists");
    harness
        .ask(|reply| Command::Enqueue {
            playlist: other,
            entries: ids,
            before: None,
            reply,
        })
        .expect("exists");
    harness.ask(Command::Next).expect("skips to the queued one");
    let track = heard(&harness);

    lost(&mut harness, track, Some(HALF));
    harness.play();

    assert_eq!(harness.actor.sequence.active(), Some(harness.list));
    assert_eq!(skip_next(&harness), Some(harness.at(1)));
}

#[test]
fn an_output_failure_keeps_a_queued_entry_that_was_taken() {
    let mut harness = harness(&["sine.flac"; 4]);
    harness.play();
    enqueue(&mut harness, 3);
    harness.actor.offers.pop_front();
    take_slot(&mut harness);
    let track = heard(&harness);

    lost(&mut harness, track, Some(HALF));

    assert_eq!(queued(&harness), [harness.at(3)]);
    assert_eq!(skip_next(&harness), Some(harness.at(3)));
    assert_eq!(stored_queue(&harness), [harness.at(3)]);
}

/// Passing over the file that would not open moved the order past the track heard.
#[test]
fn an_output_failure_after_a_broken_slot_puts_the_order_back_at_the_entry_heard() {
    let mut harness = harness(&["sine.flac", "missing.flac", "sine.flac"]);
    harness.play();
    let slot = offered(&harness, 0);
    harness.actor.on_event(EngineEvent::Failed(slot));
    let track = heard(&harness);

    lost(&mut harness, track, Some(HALF));

    assert_eq!(harness.actor.sequence.current(), Some(harness.at(0)));
    assert_eq!(harness.actor.sequence.cursor(), Some(harness.ids[0]));
}

#[test]
fn an_output_failure_in_a_queued_file_after_a_broken_slot_puts_the_order_back() {
    let mut harness = harness(&["sine.flac", "missing.flac", "sine.flac"]);
    harness.play();
    let loose = vec![track("sine.flac", "loose")];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks: loose,
            before: None,
            reply,
        })
        .expect("queued");
    harness.ask(Command::Next).expect("skips to the queued one");
    let slot = offered(&harness, 0);
    harness.actor.on_event(EngineEvent::Failed(slot));
    let track = heard(&harness);

    lost(&mut harness, track, Some(HALF));

    assert_eq!(harness.actor.sequence.cursor(), Some(harness.ids[0]));
}

// ---- passing over a file that cannot be opened ----

fn fail_slot(harness: &mut Harness) {
    let slot = Arc::clone(&harness.actor.offers.back().expect("offered").track);
    harness.actor.on_event(EngineEvent::Failed(slot));
}

fn hear_next(harness: &mut Harness) {
    take_slot(harness);
    let taken = Arc::clone(&harness.actor.ahead.back().expect("taken").track);
    harness.actor.on_event(EngineEvent::NowPlaying(taken));
}

/// The entries of `count` as shuffle plays them, which the names of the files do not change.
fn shuffled(count: usize) -> Vec<usize> {
    let mut harness = harness(&vec!["sine.flac"; count]);
    harness.actor.sequence.set_order(PlaybackOrder::Shuffle);
    harness.play();
    let mut order = Vec::new();
    for _ in 0..count {
        let heard = playing(&harness).expect("plays");
        order.extend((0..count).find(|&index| harness.at(index) == heard));
        harness.ask(Command::Next).expect("skips");
    }
    order
}

/// Four entries playing in `order`, the one `broken` turns into being a file that cannot be
/// opened. Also returns the entries in the order they play.
fn with_broken(order: PlaybackOrder, broken: &[usize]) -> (Harness, Vec<usize>) {
    let turns = if order == PlaybackOrder::Shuffle {
        shuffled(4)
    } else {
        (0..4).collect()
    };
    let mut files = ["sine.flac"; 4];
    for &turn in broken {
        files[turns[turn]] = "missing.flac";
    }
    let mut harness = harness(&files);
    harness.actor.sequence.set_order(order);
    harness
        .actor
        .begin(upcoming(harness.at(turns[0])), false)
        .expect("plays");
    (harness, turns)
}

#[test]
fn previous_after_a_broken_slot_goes_to_the_track_before_the_one_heard() {
    for order in [PlaybackOrder::Default, PlaybackOrder::Shuffle] {
        let (mut harness, turns) = with_broken(order, &[2]);
        hear_next(&mut harness);
        fail_slot(&mut harness);

        harness.ask(Command::Previous).expect("goes back");

        assert_eq!(playing(&harness), Some(harness.at(turns[0])), "{order:?}");
    }
}

#[test]
fn previous_passes_over_a_broken_file_going_back() {
    for order in [PlaybackOrder::Default, PlaybackOrder::Shuffle] {
        let (mut harness, turns) = with_broken(order, &[1]);
        fail_slot(&mut harness);
        hear_next(&mut harness);
        assert_eq!(playing(&harness), Some(harness.at(turns[2])), "{order:?}");

        harness.ask(Command::Previous).expect("goes back");

        assert_eq!(playing(&harness), Some(harness.at(turns[0])), "{order:?}");
    }
}

#[test]
fn previous_with_only_broken_files_before_the_track_heard_does_not_start_it_again() {
    for order in [PlaybackOrder::Default, PlaybackOrder::Shuffle] {
        let turns = if order == PlaybackOrder::Shuffle {
            shuffled(4)
        } else {
            (0..4).collect()
        };
        let mut files = ["sine.flac"; 4];
        files[turns[0]] = "missing.flac";
        let mut harness = harness(&files);
        harness.actor.sequence.set_order(order);
        harness.play();
        assert_eq!(playing(&harness), Some(harness.at(turns[1])), "{order:?}");
        let (calls, current) = (harness.calls(), harness.actor.sequence.current());

        harness
            .ask(Command::Previous)
            .expect_err("nothing before can be played");

        assert_eq!(playing(&harness), Some(harness.at(turns[1])), "{order:?}");
        assert_eq!(harness.actor.sequence.current(), current, "{order:?}");
        assert!(
            harness.observer.calls().len() == calls,
            "{order:?}: {:?}",
            harness.observer.calls()
        );
    }
}

#[test]
fn an_output_failure_after_a_broken_first_file_leaves_the_pass_whole() {
    let mut harness = harness(&["sine.flac"; 4]);
    harness.actor.sequence.set_order(PlaybackOrder::Shuffle);
    harness.play();
    for _ in 0..3 {
        harness.ask(Command::Next).expect("skips");
    }
    let last = playing(&harness).expect("plays");
    fail_slot(&mut harness);
    let broken = harness.actor.sequence.current().expect("passed over");
    take_slot(&mut harness);
    let track = heard(&harness);

    lost(&mut harness, track, Some(HALF));

    let mut pass = Vec::new();
    for _ in 0..4 {
        let next = harness.actor.sequence.advance().expect("shuffle goes on");
        pass.push(next.item);
    }
    for index in 0..4 {
        assert!(
            pass.contains(&harness.at(index)),
            "{index} is left out of {pass:?}, after {last:?}"
        );
    }
    assert_eq!(pass.first(), Some(&broken), "it was never heard");
}

#[test]
fn skipping_after_a_broken_slot_under_repeat_still_comes_round_to_the_track_heard() {
    let mut harness = harness(&["sine.flac", "missing.flac"]);
    harness
        .actor
        .sequence
        .set_order(PlaybackOrder::RepeatPlaylist);
    harness.play();
    fail_slot(&mut harness);

    harness.ask(Command::Next).expect("skips");

    assert_eq!(playing(&harness), Some(harness.at(0)));
}

#[test]
fn previous_does_not_wrap_past_broken_files_round_to_the_track_heard() {
    let mut harness = harness(&["missing.flac", "sine.flac", "missing.flac"]);
    harness
        .actor
        .sequence
        .set_order(PlaybackOrder::RepeatPlaylist);
    harness
        .actor
        .begin(upcoming(harness.at(1)), true)
        .expect("plays");
    let calls = harness.calls();

    harness
        .ask(Command::Previous)
        .expect_err("nothing before can be played");

    assert_eq!(playing(&harness), Some(harness.at(1)));
    assert_eq!(harness.actor.sequence.current(), Some(harness.at(1)));
    assert_eq!(harness.calls(), calls);
}

#[test]
fn stopping_after_a_broken_queued_file_was_passed_over_keeps_it_queued() {
    let mut harness = harness(&["sine.flac"; 2]);
    harness.play();
    let loose = track("missing.flac", "loose");
    let tracks = vec![Arc::clone(&loose)];
    harness
        .ask(|reply| Command::EnqueueTracks {
            tracks,
            before: None,
            reply,
        })
        .expect("queued");
    fail_slot(&mut harness);

    stop(&mut harness);

    assert_eq!(queued(&harness), [Item::Track(loose)]);
}

#[test]
fn switching_the_active_playlist_with_nothing_ahead_saves_no_place_from_the_old_one() {
    let mut harness = harness(&["sine.flac"]);
    harness.play();
    let other = harness.actor.sequence.create_playlist("other".to_owned());

    harness
        .ask(|reply| Command::SetActive {
            playlist: other,
            reply,
        })
        .expect("exists");

    assert_eq!(harness.actor.kept(None).cursor, None);
}

// ---- the end of a playlist whose last file cannot be opened ----

/// Plays the first two of three entries, the third being a file that cannot be opened.
fn before_a_broken_end() -> Harness {
    let mut harness = harness(&["sine.flac", "sine.flac", "missing.flac"]);
    harness.play();
    hear_next(&mut harness);
    harness
}

fn end(harness: &mut Harness) {
    block_on(harness.actor.engine.stop()).expect("the engine stops");
    harness.actor.on_event(EngineEvent::Ended);
}

#[test]
fn previous_after_an_end_on_a_broken_file_goes_to_the_track_before_the_one_heard() {
    let mut harness = before_a_broken_end();
    fail_slot(&mut harness);
    let calls = harness.calls();

    end(&mut harness);

    assert_eq!(playing(&harness), None);
    assert_eq!(harness.calls(), calls + 1, "only the stop");
    harness.ask(Command::Previous).expect("goes back");
    assert_eq!(playing(&harness), Some(harness.at(0)));
}

#[test]
fn previous_after_an_end_that_could_not_open_the_next_file_goes_before_the_one_heard() {
    let mut harness = before_a_broken_end();

    // The engine ended before it had said anything about the slot.
    end(&mut harness);

    assert_eq!(playing(&harness), None);
    harness.ask(Command::Previous).expect("goes back");
    assert_eq!(playing(&harness), Some(harness.at(0)));
}
