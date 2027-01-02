//! The engine against `FakeSink`. The tests decide when the fake device
//! plays (`hold`, `allow`, `release`), so no outcome depends on how fast the engine runs.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime};

    use aeri_audio::{
        Device, DeviceId, DeviceWatch, Devices, FakeSink, FakeSinkObserver, OutputSink, SinkCall,
        SinkError,
    };
    use aeri_core::{
        Channels, FieldName, PlaybackState, ReplayGain, ReplayGainMode, SampleRate, Source,
        StreamSpec, Tags, Track, Transport, Volume,
    };
    use aeri_decode::{DecodeError, Decoder};
    use aeri_engine::{
        Engine, EngineError, EngineEvent, FadeLength, FakeDecoder, Next, Opener, Transition,
    };
    use tokio::sync::{Notify, mpsc, watch};
    use tokio::time::timeout;

    const FRAMES: usize = 44_100;
    /// Small enough that a held device stops the engine long before a fixture ends.
    const CAPACITY: usize = 4_096;
    const PATIENCE: Duration = Duration::from_secs(5);

    fn spec(hz: u32) -> StreamSpec {
        StreamSpec {
            sample_rate: SampleRate::new(hz).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        }
    }

    fn track(file: &str, title: &str) -> Arc<Track> {
        let path = PathBuf::from(file);
        Arc::new(Track {
            tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from(title.to_owned()))]),
            ..Track::new(Source::File(path))
        })
    }

    fn next(track: Arc<Track>) -> Next {
        Next {
            track,
            transition: Transition::Crossfade,
        }
    }

    fn held_sink() -> (FakeSink, FakeSinkObserver) {
        let sink = FakeSink::new(NonZeroUsize::new(CAPACITY).expect("non-zero"));
        let observer = sink.observer();
        observer.hold();
        (sink, observer)
    }

    type Events = mpsc::UnboundedReceiver<EngineEvent>;

    fn engine(sink: impl OutputSink + 'static) -> (Engine, watch::Receiver<PlaybackState>, Events) {
        let (events, received) = mpsc::unbounded_channel();
        let engine = Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::fake(),
            Duration::ZERO,
            events,
            Box::new(aeri_engine::fake_open),
        )
        .expect("the playback thread starts");
        let state = engine.subscribe();
        (engine, state, received)
    }

    /// Like a device sink part-way through a fade: it takes a pause and plays on. The test's
    /// allowances stand in for the audio the fade plays.
    struct Trailing(FakeSink);

    impl OutputSink for Trailing {
        fn configure(
            &mut self,
            device: &DeviceId,
            requested: StreamSpec,
        ) -> Result<StreamSpec, SinkError> {
            self.0.configure(device, requested)
        }

        fn write(&mut self, interleaved: &[f32]) -> Result<usize, SinkError> {
            self.0.write(interleaved)
        }

        fn set_paused(&mut self, paused: bool) {
            if !paused {
                self.0.set_paused(false);
            }
        }

        fn flush(&mut self) {
            self.0.flush();
        }

        fn frames_played(&self) -> u64 {
            self.0.frames_played()
        }

        fn is_drained(&self) -> bool {
            self.0.is_drained()
        }
    }

    /// An engine whose sink plays on after a pause, told that fades last 150 ms.
    fn fading_engine() -> (
        Engine,
        watch::Receiver<PlaybackState>,
        Events,
        FakeSinkObserver,
    ) {
        let (sink, observer) = held_sink();
        let (events, received) = mpsc::unbounded_channel();
        let engine = Engine::spawn_with(
            Box::new(Trailing(sink)),
            DeviceWatch::fake(),
            Duration::from_millis(150),
            events,
            Box::new(aeri_engine::fake_open),
        )
        .expect("the playback thread starts");
        let state = engine.subscribe();
        (engine, state, received, observer)
    }

    async fn until(
        state: &mut watch::Receiver<PlaybackState>,
        what: &str,
        condition: impl FnMut(&PlaybackState) -> bool,
    ) -> PlaybackState {
        let found = match timeout(PATIENCE, state.wait_for(condition)).await {
            Ok(Ok(found)) => Some(found.clone()),
            Ok(Err(_)) => panic!("the engine exited while waiting for {what}"),
            Err(_) => None,
        };
        found.unwrap_or_else(|| {
            panic!(
                "timed out waiting for {what}; state is {:?}",
                *state.borrow()
            )
        })
    }

    fn transport(state: &PlaybackState) -> Option<Transport> {
        match state {
            PlaybackState::Active { transport, .. } => Some(*transport),
            _ => None,
        }
    }

    fn title(state: &PlaybackState) -> Option<&str> {
        match state {
            PlaybackState::Active { track, .. } => track.tags.title(),
            _ => None,
        }
    }

    fn position(state: &PlaybackState) -> Option<Duration> {
        match state {
            PlaybackState::Active { position, .. } => Some(*position),
            _ => None,
        }
    }

    fn stopped(state: &PlaybackState) -> bool {
        matches!(state, PlaybackState::Stopped)
    }

    fn configures(observer: &FakeSinkObserver) -> Vec<StreamSpec> {
        observer
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                SinkCall::Configure { requested, .. } => Some(requested),
                _ => None,
            })
            .collect()
    }

    fn frames(observer: &FakeSinkObserver) -> u64 {
        observer.played().len() as u64 / 2
    }

    fn flushes(observer: &FakeSinkObserver) -> usize {
        observer
            .calls()
            .iter()
            .filter(|call| matches!(call, SinkCall::Flush))
            .count()
    }

    #[tokio::test]
    async fn one_track_buffers_plays_every_frame_and_stops() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);

        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        until(&mut state, "buffering", |s| {
            transport(s) == Some(Transport::Buffering)
        })
        .await;
        observer.allow(1_000);
        until(&mut state, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;
        observer.allow(30_000);
        until(&mut state, "the position to pass 0.6 s", |s| {
            position(s) >= Some(Duration::from_millis(600))
        })
        .await;
        observer.release();
        until(&mut state, "stopped", stopped).await;

        let played = observer.played();
        assert_eq!(played.len() / 2, FRAMES);
        assert!(
            played.iter().any(|sample| sample.abs() > 0.05),
            "played silence"
        );
    }

    #[tokio::test]
    async fn a_pause_publishes_where_the_fade_left_off() {
        let (engine, mut state, _events, observer) = fading_engine();
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(4_410);
        until(&mut state, "0.1 s", |s| {
            position(s) == Some(Duration::from_millis(100))
        })
        .await;

        engine.pause().await.expect("pause is answered");
        assert_eq!(transport(&state.borrow()), Some(Transport::Paused));
        observer.allow(4_410);

        let paused = until(&mut state, "the end of the fade", |s| {
            position(s) == Some(Duration::from_millis(200))
        })
        .await;
        assert_eq!(transport(&paused), Some(Transport::Paused));
    }

    #[tokio::test]
    async fn once_the_fade_is_over_a_paused_engine_waits() {
        let (engine, mut state, _events, observer) = fading_engine();
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(4_410);
        until(&mut state, "0.1 s", |s| {
            position(s) == Some(Duration::from_millis(100))
        })
        .await;
        engine.pause().await.expect("pause is answered");

        // Past the fade, and then long enough that a working engine would have seen more play.
        tokio::time::sleep(Duration::from_millis(400)).await;
        observer.allow(4_410);
        tokio::time::sleep(Duration::from_millis(200)).await;

        assert_eq!(position(&state.borrow()), Some(Duration::from_millis(100)));
    }

    #[tokio::test]
    async fn a_fade_that_plays_out_the_track_does_not_end_it_while_paused() {
        let (engine, mut state, mut events, observer) = fading_engine();
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        // All but what fits in the output, so the engine is waiting for it to drain.
        observer.allow(FRAMES as u64 - 100);
        until(&mut state, "the end to be near", |s| {
            position(s) >= Some(Duration::from_millis(990))
        })
        .await;

        engine.pause().await.expect("pause is answered");
        observer.allow(100);
        until(&mut state, "the whole track", |s| {
            position(s) == Some(Duration::from_secs(1))
        })
        .await;
        // Proving that nothing happens needs a span of time in which it could have.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(transport(&state.borrow()), Some(Transport::Paused));

        engine.resume().await.expect("resume is answered");
        until(&mut state, "stopped", stopped).await;
        assert_eq!(events_until_ended(&mut events).await, ["ended"]);
    }

    #[tokio::test]
    async fn pausing_holds_playback_and_resuming_loses_no_frames() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(10_000);
        until(&mut state, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;

        engine.pause().await.expect("pause is answered");
        assert_eq!(transport(&state.borrow()), Some(Transport::Paused));
        let before = observer.played().len();
        observer.release();
        // Proving that nothing happens needs a span of time in which it could have.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(observer.played().len(), before);

        engine.resume().await.expect("resume is answered");
        until(&mut state, "stopped", stopped).await;
        assert_eq!(observer.played().len() / 2, FRAMES);
    }

    #[tokio::test]
    async fn seeking_flushes_once_and_plays_from_near_the_target() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        engine
            .seek(Duration::from_millis(500))
            .await
            .expect("the fixture seeks");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(flushes(&observer), 1);
        let after_seek = observer.played_since_flush().len() / 2;
        // FLAC seeks to a block boundary at or before the target; this fixture's blocks
        // are 4608 frames or fewer.
        assert!(
            after_seek.abs_diff(FRAMES / 2) <= 4_608,
            "played {after_seek} frames after seeking"
        );
    }

    #[tokio::test]
    async fn playing_from_an_offset_starts_there_and_plays_only_what_follows() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);

        engine
            .play_from(track("sine.flac", "one"), Duration::from_millis(500))
            .await
            .expect("the fixture plays");
        let held = until(&mut state, "active", |state| {
            matches!(state, PlaybackState::Active { .. })
        })
        .await;
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert!(
            matches!(held, PlaybackState::Active { position, .. } if position == Duration::from_millis(500)),
            "{held:?}"
        );
        assert_eq!(observer.played().len() / 2, FRAMES / 2);
        assert_eq!(flushes(&observer), 0);
    }

    #[tokio::test]
    async fn an_offset_the_track_cannot_seek_to_starts_it_at_the_beginning() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);

        engine
            .play_from(track("sine.flac", "one"), Duration::from_secs(60))
            .await
            .expect("the fixture plays");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(observer.played().len() / 2, FRAMES);
    }

    #[tokio::test]
    async fn playing_from_an_offset_replaces_the_next_track_as_playing_does() {
        let (sink, observer) = held_sink();
        let (engine, mut state, mut events) = engine(sink);
        engine
            .set_next(Some(next(track("sine.flac", "queued"))))
            .await
            .expect("the slot is filled");

        engine
            .play_from(track("sine.flac", "now"), Duration::from_millis(500))
            .await
            .expect("the fixture plays");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(observer.played().len() / 2, FRAMES / 2);
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, EngineEvent::TookNext(_)), "{event:?}");
        }
    }

    #[tokio::test]
    async fn playing_from_an_offset_a_track_cannot_open_fails_and_leaves_playback_as_it_was() {
        let (sink, _observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        let error = engine
            .play_from(track("nonexistent.flac", "two"), Duration::from_secs(1))
            .await
            .expect_err("it cannot be opened");

        assert!(matches!(error, EngineError::Decode(_)), "{error:?}");
        until(&mut state, "still playing", |state| {
            matches!(state, PlaybackState::Active { .. })
        })
        .await;
    }

    #[tokio::test]
    async fn a_next_track_with_the_same_spec_follows_without_reopening_or_stopping() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        observer.allow(FRAMES as u64 - 2_000);
        until(&mut state, "the end of the first track", |s| {
            position(s) >= Some(Duration::from_millis(900))
        })
        .await;
        // Let the engine fill the output past the boundary, so it has moved on to decoding
        // the second track while the first is still audible.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(title(&state.borrow()), Some("first"));

        observer.allow(3_000);
        let switched = until(&mut state, "the second track playing", |s| {
            title(s) == Some("second") && transport(s) == Some(Transport::Playing)
        })
        .await;
        assert!(
            position(&switched) < Some(Duration::from_millis(100)),
            "the second track started at {switched:?}"
        );
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(configures(&observer), [spec(44_100)]);
        assert_eq!(flushes(&observer), 0);
        assert_eq!(observer.played().len() / 2, 2 * FRAMES);
    }

    #[tokio::test]
    async fn a_next_track_with_another_spec_reopens_the_output_after_draining() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine-48k.flac", "second"))))
            .await
            .expect("set_next is answered");

        // Held part-way into the second track: a state that only passes by can be missed.
        observer.allow(FRAMES as u64 + 1_000);
        until(&mut state, "the second track", |s| {
            title(s) == Some("second")
        })
        .await;
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(configures(&observer), [spec(44_100), spec(48_000)]);
    }

    #[tokio::test]
    async fn a_missing_file_is_refused_and_leaves_playback_stopped() {
        let (sink, observer) = held_sink();
        let (engine, state, _events) = engine(sink);

        let result = engine.play(track("missing.flac", "none")).await;

        assert!(matches!(result, Err(EngineError::Decode(_))), "{result:?}");
        assert!(stopped(&state.borrow()));
        assert_eq!(observer.calls(), []);
    }

    #[tokio::test]
    async fn the_state_reports_the_spec_the_output_negotiated() {
        let sink =
            FakeSink::new(NonZeroUsize::new(CAPACITY).expect("non-zero")).negotiating(spec(48_000));
        sink.observer().hold();
        let (engine, state, _events) = engine(sink);

        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        let output = match &*state.borrow() {
            PlaybackState::Active { output, .. } => *output,
            _ => None,
        };
        assert_eq!(output, Some(spec(48_000)));
    }

    #[tokio::test]
    async fn dropping_every_handle_stops_and_joins_the_thread() {
        let (sink, _observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        drop(engine.clone());

        timeout(PATIENCE, tokio::task::spawn_blocking(move || drop(engine)))
            .await
            .expect("the thread joined in time")
            .expect("dropping the engine did not panic");
        assert!(
            state.has_changed().is_err(),
            "the drop returned before the thread exited"
        );

        timeout(PATIENCE, async { while state.changed().await.is_ok() {} })
            .await
            .expect("the thread released the state channel");
        assert!(
            stopped(&state.borrow()),
            "the last published state was not Stopped"
        );
    }

    #[tokio::test]
    async fn clearing_the_next_slot_stops_after_the_current_track() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");
        engine.set_next(None).await.expect("set_next is answered");

        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(observer.played().len() / 2, FRAMES);
        assert_eq!(configures(&observer), [spec(44_100)]);
    }

    #[tokio::test]
    async fn stopping_discards_buffered_audio_and_plays_no_more() {
        let (sink, observer) = held_sink();
        let (engine, state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        engine.stop().await.expect("stop is answered");
        assert!(stopped(&state.borrow()));
        observer.release();
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert_eq!(flushes(&observer), 1);
        assert_eq!(observer.played(), [0.0_f32; 0]);
    }

    /// Every sample of a fixture, decoded without the engine.
    fn decoded(file: &str) -> Vec<f32> {
        let mut decoder = aeri_engine::fake_open(&track(file, "").source).expect("fixtures decode");
        let mut samples = Vec::new();
        while let Some(block) = decoder.next_block().expect("fixtures decode cleanly") {
            samples.extend_from_slice(block);
        }
        samples
    }

    fn scaled(samples: &[f32], factor: f32) -> Vec<f32> {
        samples.iter().map(|sample| sample * factor).collect()
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|sample| sample.to_bits()).collect()
    }

    fn half() -> Volume {
        Volume::from_linear(0.5).expect("in range")
    }

    async fn any_event(events: &mut Events) -> EngineEvent {
        timeout(PATIENCE, events.recv())
            .await
            .expect("an event arrived in time")
            .expect("the engine is still sending")
    }

    /// The next event about what plays. What was heard of a track has its own tests, below.
    async fn next_event(events: &mut Events) -> EngineEvent {
        loop {
            let event = any_event(events).await;
            if !matches!(event, EngineEvent::Heard { .. }) {
                return event;
            }
        }
    }

    fn label(event: &EngineEvent) -> String {
        let name = |track: &Arc<Track>| track.tags.title().unwrap_or_default().to_owned();
        match event {
            EngineEvent::TookNext(track) => format!("took {}", name(track)),
            EngineEvent::PutBack(track) => format!("put back {}", name(track)),
            EngineEvent::NowPlaying(track) => format!("now {}", name(track)),
            EngineEvent::Failed(track) => format!("failed {}", name(track)),
            EngineEvent::Ended => "ended".to_owned(),
            EngineEvent::OutputFailed { track, .. } => format!("output failed {}", name(track)),
            _ => "unknown".to_owned(),
        }
    }

    /// Events up to and including `Ended`.
    async fn events_until_ended(events: &mut Events) -> Vec<String> {
        let mut seen = Vec::new();
        loop {
            let event = next_event(events).await;
            seen.push(label(&event));
            if matches!(event, EngineEvent::Ended) {
                return seen;
            }
        }
    }

    #[tokio::test]
    async fn taking_the_slot_is_announced_before_the_track_is_heard_then_the_end() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        observer.release();

        assert_eq!(
            events_until_ended(&mut events).await,
            ["took second", "now second", "ended"]
        );
    }

    #[tokio::test]
    async fn a_next_track_that_cannot_be_opened_fails_at_once_and_the_current_one_plays_on() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");

        engine
            .set_next(Some(next(track("missing.flac", "gone"))))
            .await
            .expect("set_next is answered");

        assert_eq!(label(&next_event(&mut events).await), "failed gone");
        assert_eq!(observer.played().len(), 0, "nothing had played yet");
        observer.release();
        assert_eq!(events_until_ended(&mut events).await, ["ended"]);
        assert_eq!(frames(&observer), FRAMES as u64);
    }

    #[tokio::test]
    async fn a_good_track_offered_after_a_failed_one_follows_gaplessly() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("missing.flac", "gone"))))
            .await
            .expect("set_next is answered");
        assert_eq!(label(&next_event(&mut events).await), "failed gone");

        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");
        observer.release();

        assert_eq!(
            events_until_ended(&mut events).await,
            ["took second", "now second", "ended"]
        );
        assert_eq!(flushes(&observer), 0);
        assert_eq!(frames(&observer), 2 * FRAMES as u64);
    }

    #[tokio::test]
    async fn a_failed_offer_leaves_the_slot_empty_even_if_a_good_one_was_there() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        engine
            .set_next(Some(next(track("missing.flac", "gone"))))
            .await
            .expect("set_next is answered");
        observer.release();

        assert_eq!(
            events_until_ended(&mut events).await,
            ["failed gone", "ended"]
        );
        assert_eq!(frames(&observer), FRAMES as u64);
    }

    #[tokio::test]
    async fn a_slot_set_after_the_take_is_for_the_track_after_the_taken_one() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        observer.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut events).await), "took second");
        engine
            .set_next(Some(next(track("sine.flac", "third"))))
            .await
            .expect("set_next is answered");
        observer.release();

        assert_eq!(
            events_until_ended(&mut events).await,
            ["now second", "took third", "now third", "ended"]
        );
        assert_eq!(observer.played().len() / 2, 3 * FRAMES);
    }

    #[tokio::test]
    async fn a_seek_while_a_reopen_is_pending_keeps_the_taken_track() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine-48k.flac", "second"))))
            .await
            .expect("set_next is answered");

        observer.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut events).await), "took second");
        engine
            .seek(Duration::from_millis(500))
            .await
            .expect("the fixture seeks");
        observer.release();

        assert_eq!(
            events_until_ended(&mut events).await,
            ["put back second", "took second", "now second", "ended"]
        );
        assert_eq!(configures(&observer), [spec(44_100), spec(48_000)]);
    }

    #[tokio::test]
    async fn play_announces_nothing_and_a_stop_is_silent() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);

        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine.stop().await.expect("stop is answered");
        observer.release();
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_device_lost_while_the_last_audio_drains_ends_playback() {
        let (sink, observer) = held_sink();
        let (engine, mut state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        // A next track of another spec is taken once the first is all written, to wait for the drain.
        engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("set_next is answered");
        // Room for the whole track now, so the engine has only to wait for it to play.
        observer.allow(FRAMES as u64 - 100);
        assert!(matches!(
            next_event(&mut events).await,
            EngineEvent::TookNext(_)
        ));

        observer.lose();

        // The failure names the track still being played out, not the one taken after it.
        assert_eq!(label(&next_event(&mut events).await), "output failed one");
        assert!(stopped(&state.borrow_and_update()));
    }

    #[tokio::test]
    async fn a_device_lost_while_playing_is_an_output_failure_not_an_end() {
        let (sink, observer) = held_sink();
        let (engine, mut state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "two"))))
            .await
            .expect("set_next is answered");

        observer.lose();

        assert_eq!(label(&next_event(&mut events).await), "output failed one");
        assert!(stopped(&state.borrow_and_update()));
        assert_eq!(configures(&observer), [spec(44_100)]);
    }

    fn dac() -> Device {
        Device {
            id: DeviceId::new("dac"),
            name: "DAC".into(),
        }
    }

    /// An engine whose system default is "speakers", with "dac" connected beside it.
    fn engine_with_two(sink: FakeSink) -> Engine {
        let speakers = Device {
            id: DeviceId::new("speakers"),
            name: "Speakers".into(),
        };
        let default = speakers.id.clone();
        let (_, devices) = watch::channel(Devices::new(vec![speakers, dac()], Some(&default)));
        let (events, _) = mpsc::unbounded_channel::<EngineEvent>();
        Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::from(devices),
            Duration::ZERO,
            events,
            Box::new(aeri_engine::fake_open),
        )
        .expect("the playback thread starts")
    }

    #[tokio::test]
    async fn the_next_track_opens_the_device_chosen_by_then() {
        let (sink, observer) = held_sink();
        let engine = engine_with_two(sink);
        let mut in_use = engine.device_in_use();
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("it plays");
        in_use.mark_unchanged();

        engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");

        engine
            .play(track("sine.flac", "two"))
            .await
            .expect("it plays");
        assert_eq!(
            observer.opened(),
            [DeviceId::new("speakers"), DeviceId::new("dac")]
        );
        assert!(in_use.has_changed().expect("the engine is there"));
        assert_eq!(*in_use.borrow(), Some(dac()));
        let connected = engine.devices().await.expect("watched");
        assert_eq!(connected.borrow().connected().len(), 2);
    }

    #[tokio::test]
    async fn no_device_is_in_use_once_it_is_lost() {
        let (sink, observer) = held_sink();
        let (engine, _, mut events) = engine(sink);
        let in_use = engine.device_in_use();
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("it plays");
        assert!(in_use.borrow().is_some());

        observer.lose();

        assert_eq!(label(&next_event(&mut events).await), "output failed one");
        assert_eq!(*in_use.borrow(), None);
    }

    fn speakers() -> Device {
        Device {
            id: DeviceId::new("speakers"),
            name: "Speakers".into(),
        }
    }

    /// `connected`, of which `default` is the system default.
    fn list(connected: &[Device], default: &Device) -> Devices {
        Devices::new(connected.to_vec(), Some(&default.id))
    }

    /// An engine with a held sink and lists of devices the test sends.
    struct Rig {
        engine: Engine,
        state: watch::Receiver<PlaybackState>,
        events: Events,
        sink: FakeSinkObserver,
        devices: watch::Sender<Devices>,
    }

    /// A [`Rig`] that follows a change of the lists after `wait`, which starts with the
    /// speakers, the system default, and the DAC.
    fn rig(wait: Duration) -> Rig {
        let (sink, observer) = held_sink();
        rig_over(sink, observer, wait, Box::new(aeri_engine::fake_open))
    }

    fn rig_over(
        sink: impl OutputSink + 'static,
        observer: FakeSinkObserver,
        wait: Duration,
        open: Opener,
    ) -> Rig {
        let (devices, connected) = watch::channel(list(&[speakers(), dac()], &speakers()));
        let (events, received) = mpsc::unbounded_channel();
        let engine = Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::from(connected).following_after(wait),
            Duration::ZERO,
            events,
            open,
        )
        .expect("the playback thread starts");
        let state = engine.subscribe();
        Rig {
            engine,
            state,
            events: received,
            sink: observer,
            devices,
        }
    }

    /// Long enough that no test sees it pass.
    const NEVER: Duration = Duration::from_secs(3_600);

    impl Rig {
        /// Plays a track and lets `frames` of it be heard.
        async fn hear(&mut self, title: &str, frames: usize) {
            self.engine
                .play(track("sine.flac", title))
                .await
                .expect("it plays");
            self.sink.allow(frames as u64);
            position_reaches(&mut self.state, lasting(frames)).await;
        }

        /// Returns once the engine has seen every list sent before the call.
        async fn sync(&self) {
            self.engine
                .set_crossfade(Duration::ZERO)
                .await
                .expect("it is answered");
        }

        fn opened(&self) -> Vec<String> {
            self.sink
                .opened()
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect()
        }

        async fn in_use(&self, wanted: Option<&Device>) {
            let mut in_use = self.engine.device_in_use();
            timeout(
                PATIENCE,
                in_use.wait_for(|device| device.as_ref() == wanted),
            )
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {wanted:?} to be in use"))
            .expect("the engine is there");
        }
    }

    /// Every sample of a fixture, as the fake decoder gives it.
    fn whole() -> Vec<f32> {
        let mut decoder =
            aeri_engine::fake_open(&Source::File("sine.flac".into())).expect("the fixture opens");
        let mut samples = Vec::new();
        while let Some(block) = decoder.next_block().expect("it decodes") {
            samples.extend_from_slice(block);
        }
        samples
    }

    /// A whole number of hundredths of a second, which a position names to the frame: one that
    /// falls between two nanoseconds seeks to the frame before it.
    const HEARD: usize = 28 * 441;

    #[tokio::test]
    async fn choosing_another_device_moves_the_sound_from_the_position_heard() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;
        rig.engine
            .set_next(Some(next(track("sine.flac", "two"))))
            .await
            .expect("it is answered");

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");

        assert_eq!(rig.opened(), ["speakers", "dac"]);
        assert_eq!(title(&rig.state.borrow()), Some("one"));
        assert_eq!(position(&rig.state.borrow()), Some(lasting(HEARD)));
        rig.sink.release();
        assert_eq!(
            events_until_ended(&mut rig.events).await,
            ["took two", "now two", "ended"]
        );
        assert_eq!(bits(&rig.sink.played()), bits(&[whole(), whole()].concat()));
    }

    #[tokio::test]
    async fn a_new_system_default_moves_the_sound() {
        let mut rig = rig(Duration::ZERO);
        rig.hear("one", HEARD).await;

        rig.devices.send_replace(list(&[speakers(), dac()], &dac()));

        rig.in_use(Some(&dac())).await;
        assert_eq!(rig.opened(), ["speakers", "dac"]);
        rig.sink.release();
        until(&mut rig.state, "stopped", stopped).await;
        assert_eq!(bits(&rig.sink.played()), bits(&whole()));
    }

    #[tokio::test]
    async fn the_chosen_device_coming_back_moves_the_sound() {
        let mut rig = rig(Duration::ZERO);
        rig.devices.send_replace(list(&[speakers()], &speakers()));
        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");
        rig.hear("one", HEARD).await;

        rig.devices
            .send_replace(list(&[speakers(), dac()], &speakers()));

        rig.in_use(Some(&dac())).await;
        assert_eq!(rig.opened(), ["speakers", "dac"]);
    }

    #[tokio::test]
    async fn a_change_made_outside_aeri_is_not_followed_before_its_wait_is_over() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;

        rig.devices.send_replace(list(&[speakers(), dac()], &dac()));
        rig.sync().await;

        assert_eq!(rig.opened(), ["speakers"]);
        // The choice aeri already has is no choice: a reload of the settings sends it again.
        rig.engine.set_device(None).await.expect("it is answered");
        assert_eq!(rig.opened(), ["speakers"]);
    }

    #[tokio::test]
    async fn the_wait_passes_while_the_engine_is_paused_and_waiting() {
        let mut rig = rig(Duration::from_millis(20));
        rig.hear("one", HEARD).await;
        rig.engine.pause().await.expect("it is answered");

        rig.devices.send_replace(list(&[speakers(), dac()], &dac()));

        rig.in_use(Some(&dac())).await;
    }

    #[tokio::test]
    async fn a_new_default_that_comes_with_the_loss_stops_and_opens_nothing() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;

        rig.devices.send_replace(list(&[dac()], &dac()));

        assert_eq!(
            resume(&next_event(&mut rig.events).await),
            ("one".to_owned(), Some(lasting(HEARD)))
        );
        assert!(stopped(&rig.state.borrow()));
        assert_eq!(rig.opened(), ["speakers"]);
    }

    #[tokio::test]
    async fn a_new_default_just_before_the_loss_stops_and_opens_nothing() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;

        rig.devices.send_replace(list(&[speakers(), dac()], &dac()));
        rig.sync().await;
        rig.devices.send_replace(list(&[dac()], &dac()));

        assert_eq!(
            label(&next_event(&mut rig.events).await),
            "output failed one"
        );
        assert_eq!(rig.opened(), ["speakers"]);
    }

    #[tokio::test]
    async fn a_new_default_just_after_the_loss_opens_nothing() {
        let mut rig = rig(Duration::ZERO);
        rig.hear("one", HEARD).await;

        rig.devices.send_replace(Devices::new(vec![dac()], None));
        assert_eq!(
            label(&next_event(&mut rig.events).await),
            "output failed one"
        );
        rig.devices.send_replace(list(&[dac()], &dac()));
        rig.sync().await;

        assert_eq!(rig.opened(), ["speakers"]);
        assert!(stopped(&rig.state.borrow()));
    }

    #[tokio::test]
    async fn the_loss_of_the_device_while_its_last_audio_drains_is_an_output_failure() {
        let mut rig = rig(NEVER);
        rig.engine
            .play(track("sine.flac", "one"))
            .await
            .expect("it plays");
        rig.engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("it is answered");
        rig.sink.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut rig.events).await), "took two");
        position_reaches(&mut rig.state, lasting(FRAMES - 100)).await;

        rig.devices.send_replace(list(&[dac()], &dac()));

        assert_eq!(
            resume(&next_event(&mut rig.events).await),
            ("one".to_owned(), Some(lasting(FRAMES - 100)))
        );
    }

    #[tokio::test]
    async fn a_list_that_leaves_the_right_device_as_it_was_opens_nothing() {
        let mut rig = rig(Duration::ZERO);
        rig.hear("one", HEARD).await;
        let tv = Device {
            id: DeviceId::new("tv"),
            name: "TV".into(),
        };

        rig.devices
            .send_replace(list(&[speakers(), dac(), tv], &speakers()));
        rig.sync().await;

        assert_eq!(rig.opened(), ["speakers"]);
    }

    /// The device in use may yet be lost: the change of format waits for the change of default.
    #[tokio::test]
    async fn a_change_of_format_does_not_follow_a_new_default_before_its_wait_is_over() {
        let mut rig = rig(NEVER);
        rig.engine
            .play(track("sine.flac", "one"))
            .await
            .expect("it plays");
        rig.engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("it is answered");
        rig.sink.allow(FRAMES as u64 - 441);
        assert_eq!(label(&next_event(&mut rig.events).await), "took two");
        rig.devices.send_replace(list(&[speakers(), dac()], &dac()));
        rig.sync().await;

        rig.sink.release();
        position_reaches(&mut rig.state, lasting(FRAMES)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert_eq!(rig.opened(), ["speakers"]);
        rig.devices.send_replace(list(&[dac()], &dac()));
        assert_eq!(
            label(&next_event(&mut rig.events).await),
            "output failed two"
        );
        assert_eq!(rig.opened(), ["speakers"]);
    }

    /// Like a device sink, each of whose outputs starts unpaused.
    struct Unpaused(FakeSink);

    impl OutputSink for Unpaused {
        fn configure(
            &mut self,
            device: &DeviceId,
            requested: StreamSpec,
        ) -> Result<StreamSpec, SinkError> {
            self.0.set_paused(false);
            self.0.configure(device, requested)
        }

        fn write(&mut self, interleaved: &[f32]) -> Result<usize, SinkError> {
            self.0.write(interleaved)
        }

        fn set_paused(&mut self, paused: bool) {
            self.0.set_paused(paused);
        }

        fn flush(&mut self) {
            self.0.flush();
        }

        fn frames_played(&self) -> u64 {
            self.0.frames_played()
        }

        fn is_drained(&self) -> bool {
            self.0.is_drained()
        }
    }

    #[tokio::test]
    async fn a_move_while_paused_stays_paused() {
        let (sink, observer) = held_sink();
        let mut rig = rig_over(
            Unpaused(sink),
            observer,
            NEVER,
            Box::new(aeri_engine::fake_open),
        );
        rig.hear("one", HEARD).await;
        rig.engine.pause().await.expect("it is answered");

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");
        rig.sink.release();

        assert_eq!(rig.opened(), ["speakers", "dac"]);
        assert_eq!(transport(&rig.state.borrow()), Some(Transport::Paused));
        assert_eq!(position(&rig.state.borrow()), Some(lasting(HEARD)));
        assert_eq!(frames(&rig.sink), HEARD as u64);
        rig.engine.resume().await.expect("it is answered");
        until(&mut rig.state, "stopped", stopped).await;
        assert_eq!(bits(&rig.sink.played()), bits(&whole()));
    }

    #[tokio::test]
    async fn a_loss_while_paused_stops_and_the_next_play_succeeds() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;
        rig.engine.pause().await.expect("it is answered");

        rig.devices.send_replace(list(&[dac()], &dac()));

        assert_eq!(
            resume(&next_event(&mut rig.events).await),
            ("one".to_owned(), Some(lasting(HEARD)))
        );
        assert!(stopped(&rig.state.borrow()));
        rig.hear("two", HEARD).await;
        assert_eq!(rig.opened(), ["speakers", "dac"]);
    }

    #[tokio::test]
    async fn a_device_unplugged_while_nothing_plays_is_no_longer_in_use() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;
        rig.engine.stop().await.expect("it is answered");
        rig.in_use(Some(&speakers())).await;

        rig.devices.send_replace(list(&[dac()], &dac()));

        rig.in_use(None).await;
        assert!(stopped(&rig.state.borrow()));
    }

    #[tokio::test]
    async fn nothing_moves_while_nothing_plays() {
        let mut rig = rig(Duration::ZERO);
        rig.hear("one", HEARD).await;
        rig.engine.stop().await.expect("it is answered");

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");

        assert_eq!(rig.opened(), ["speakers"]);
    }

    /// `wanted` frames were heard, with at most the one before the position heard again.
    fn assert_all_heard(rig: &Rig, wanted: usize) {
        let heard = frames(&rig.sink);
        assert!(
            (wanted as u64..=wanted as u64 + 1).contains(&heard),
            "{heard} frames heard, not {wanted}"
        );
    }

    /// A move asked for while the second track has been taken and the first is still heard,
    /// which is then heard into the second.
    async fn move_during_a_change(mut rig: Rig, named: &str, at: usize) -> Rig {
        rig.engine
            .play(track("sine.flac", "one"))
            .await
            .expect("it plays");
        rig.engine
            .set_next(Some(next(track("sine.flac", "two"))))
            .await
            .expect("it is answered");
        rig.sink.allow(FRAMES as u64 - 441);
        assert_eq!(label(&next_event(&mut rig.events).await), "took two");
        until(&mut rig.state, "that much to be heard", |s| {
            title(s) == Some(named) && position(s) >= Some(lasting(at))
        })
        .await;

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");
        assert_eq!(rig.opened(), ["speakers"], "the change is waited for");
        rig.sink.allow(882);

        rig.in_use(Some(&dac())).await;
        assert_eq!(title(&rig.state.borrow()), Some("two"));
        rig.sink.release();
        assert_eq!(
            events_until_ended(&mut rig.events).await,
            ["now two", "ended"]
        );
        rig
    }

    #[tokio::test]
    async fn a_move_during_a_gapless_change_waits_and_then_names_the_new_track() {
        let rig = move_during_a_change(rig(NEVER), "one", FRAMES - 441).await;

        assert_all_heard(&rig, 2 * FRAMES);
    }

    #[tokio::test]
    async fn a_move_during_a_crossfade_waits_and_then_names_the_new_track() {
        let rig = rig(NEVER);
        rig.engine
            .set_crossfade(Duration::from_millis(500))
            .await
            .expect("it is answered");

        // The second track is the one named from the start of the overlap.
        let rig = move_during_a_change(rig, "two", FRAMES / 2 - 441).await;

        assert_all_heard(&rig, 2 * FRAMES - FRAMES / 2);
    }

    #[tokio::test]
    async fn a_move_before_a_change_of_format_takes_the_next_track_again() {
        let mut rig = rig(NEVER);
        rig.engine
            .play(track("sine.flac", "one"))
            .await
            .expect("it plays");
        rig.engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("it is answered");
        rig.sink.allow(FRAMES as u64 - 441);
        assert_eq!(label(&next_event(&mut rig.events).await), "took two");
        position_reaches(&mut rig.state, lasting(FRAMES - 441)).await;

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");
        rig.sink.release();

        assert_eq!(
            events_until_ended(&mut rig.events).await,
            ["put back two", "took two", "now two", "ended"]
        );
        assert_eq!(rig.opened(), ["speakers", "dac", "dac"]);
        assert_eq!(
            configures(&rig.sink),
            [spec(44_100), spec(44_100), spec(48_000)]
        );
    }

    /// A decoder that cannot seek.
    struct Unseekable(Box<dyn Decoder>);

    impl Decoder for Unseekable {
        fn spec(&self) -> StreamSpec {
            self.0.spec()
        }

        fn duration(&self) -> Option<Duration> {
            self.0.duration()
        }

        fn replay_gain(&self) -> ReplayGain {
            self.0.replay_gain()
        }

        fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
            self.0.next_block()
        }

        fn seek(&mut self, _: Duration) -> Result<Duration, DecodeError> {
            Err(DecodeError::Seek("the stream cannot seek"))
        }
    }

    #[tokio::test]
    async fn a_track_that_cannot_seek_continues_on_the_new_device() {
        let (sink, observer) = held_sink();
        let open: Opener = Box::new(|source| {
            let decoder = aeri_engine::fake_open(source)?;
            Ok(Box::new(Unseekable(decoder)))
        });
        let mut rig = rig_over(sink, observer, NEVER, open);
        rig.hear("one", HEARD).await;

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");

        let at = position(&rig.state.borrow()).expect("it plays");
        assert!(
            at >= lasting(HEARD) && at <= lasting(HEARD + CAPACITY),
            "{at:?}"
        );
        rig.sink.release();
        until(&mut rig.state, "stopped", stopped).await;
        let lost = FRAMES - usize::try_from(frames(&rig.sink)).expect("fits");
        assert!(lost <= CAPACITY, "{lost} frames lost");
        // What is lost is one piece: the rest runs on to the end of the track.
        let played = rig.sink.played();
        let resumed = (HEARD + lost) * 2;
        assert_eq!(bits(&played[HEARD * 2..]), bits(&whole()[resumed..]));
    }

    #[tokio::test]
    async fn a_play_carried_over_without_seeking_counts_what_both_devices_played() {
        let (sink, observer) = held_sink();
        let open: Opener = Box::new(|source| {
            let decoder = aeri_engine::fake_open(source)?;
            Ok(Box::new(Unseekable(decoder)))
        });
        let mut rig = rig_over(sink, observer, NEVER, open);
        rig.hear("one", HEARD).await;
        let moved = SystemTime::now();

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");
        rig.sink.release();

        let (heard, began) = loop {
            if let EngineEvent::Heard { heard, began, .. } = any_event(&mut rig.events).await {
                break (heard, began);
            }
        };
        assert_eq!(
            heard,
            lasting(usize::try_from(frames(&rig.sink)).expect("fits"))
        );
        assert!(began <= moved, "it began before the move");
    }

    #[tokio::test]
    async fn a_new_device_that_cannot_be_opened_stops_with_an_output_failure() {
        let mut rig = rig(NEVER);
        rig.hear("one", HEARD).await;
        rig.sink.refuse();

        rig.engine
            .set_device(Some(dac()))
            .await
            .expect("it is answered");

        assert_eq!(
            resume(&next_event(&mut rig.events).await),
            ("one".to_owned(), Some(lasting(HEARD)))
        );
        assert!(stopped(&rig.state.borrow()));
        rig.in_use(None).await;
        rig.sink.accept();
        rig.hear("two", HEARD).await;
        assert_eq!(rig.opened(), ["speakers", "dac"]);
    }

    /// The track an output failure names, and how far into it.
    fn resume(event: &EngineEvent) -> (String, Option<Duration>) {
        match event {
            EngineEvent::OutputFailed { track, at } => {
                (track.tags.title().unwrap_or_default().to_owned(), *at)
            }
            other => panic!("not an output failure: {other:?}"),
        }
    }

    fn lasting(frames: usize) -> Duration {
        spec(44_100).sample_rate.duration_of(frames as u64)
    }

    async fn position_reaches(state: &mut watch::Receiver<PlaybackState>, at: Duration) {
        until(
            state,
            "that much to be heard",
            |s| matches!(s, PlaybackState::Active { position, .. } if *position >= at),
        )
        .await;
    }

    #[tokio::test]
    async fn an_output_failure_says_how_far_the_track_was_heard() {
        let (sink, observer) = held_sink();
        let (engine, mut state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(FRAMES as u64 / 2);
        position_reaches(&mut state, lasting(FRAMES / 2)).await;

        observer.lose();

        assert_eq!(
            resume(&next_event(&mut events).await),
            ("one".to_owned(), Some(lasting(FRAMES / 2)))
        );
    }

    #[tokio::test]
    async fn a_loss_after_the_next_track_was_taken_names_the_one_still_heard() {
        let (sink, observer) = held_sink();
        let (engine, mut state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "two"))))
            .await
            .expect("set_next is answered");
        observer.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut events).await), "took two");
        position_reaches(&mut state, lasting(FRAMES - 100)).await;

        observer.lose();

        assert_eq!(
            resume(&next_event(&mut events).await),
            ("one".to_owned(), Some(lasting(FRAMES - 100)))
        );
    }

    /// Like `CoreAudioSink`, which discards what it holds, and its count, when it reports a loss.
    struct Forgetful {
        inner: FakeSink,
        lost: bool,
    }

    impl OutputSink for Forgetful {
        fn configure(
            &mut self,
            device: &DeviceId,
            requested: StreamSpec,
        ) -> Result<StreamSpec, SinkError> {
            self.inner.configure(device, requested)
        }

        fn write(&mut self, interleaved: &[f32]) -> Result<usize, SinkError> {
            let written = self.inner.write(interleaved);
            self.lost |= written.is_err();
            written
        }

        fn set_paused(&mut self, paused: bool) {
            self.inner.set_paused(paused);
        }

        fn flush(&mut self) {
            self.inner.flush();
        }

        fn frames_played(&self) -> u64 {
            if self.lost {
                0
            } else {
                self.inner.frames_played()
            }
        }

        fn is_drained(&self) -> bool {
            self.inner.is_drained()
        }
    }

    #[tokio::test]
    async fn how_far_was_heard_is_read_before_the_output_reports_its_loss() {
        let (inner, observer) = held_sink();
        let (engine, mut state, mut events) = engine(Forgetful { inner, lost: false });
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(FRAMES as u64 / 2);
        position_reaches(&mut state, lasting(FRAMES / 2)).await;

        observer.lose();

        assert_eq!(
            resume(&next_event(&mut events).await),
            ("one".to_owned(), Some(lasting(FRAMES / 2)))
        );
    }

    #[tokio::test]
    async fn a_loss_while_draining_says_how_far_was_heard_even_if_the_output_forgets() {
        let (inner, observer) = held_sink();
        let (engine, mut state, mut events) = engine(Forgetful { inner, lost: false });
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("set_next is answered");
        observer.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut events).await), "took two");
        position_reaches(&mut state, lasting(FRAMES - 100)).await;

        observer.lose();

        assert_eq!(
            resume(&next_event(&mut events).await),
            ("one".to_owned(), Some(lasting(FRAMES - 100)))
        );
    }

    /// When an empty write starts to say that a [`Failing`] sink's device is gone.
    #[derive(PartialEq)]
    enum Gone {
        Never,
        /// At the first one, though the sink looks drained.
        WhileItLooksDrained,
        /// At the first one after everything has been played.
        OnceHeard,
    }

    /// A sink whose device goes at a moment `FakeSinkObserver::lose` cannot choose.
    struct Failing {
        inner: FakeSink,
        gone: Gone,
        /// Only the first `configure` succeeds.
        opens_once: bool,
        opened: bool,
    }

    fn lost() -> SinkError {
        SinkError::DeviceLost {
            source: "the test took the device away".into(),
        }
    }

    impl OutputSink for Failing {
        fn configure(
            &mut self,
            device: &DeviceId,
            requested: StreamSpec,
        ) -> Result<StreamSpec, SinkError> {
            if self.opens_once && std::mem::replace(&mut self.opened, true) {
                return Err(lost());
            }
            self.inner.configure(device, requested)
        }

        fn write(&mut self, interleaved: &[f32]) -> Result<usize, SinkError> {
            let gone = match self.gone {
                Gone::Never => false,
                Gone::WhileItLooksDrained => true,
                Gone::OnceHeard => self.inner.is_drained(),
            };
            if gone && interleaved.is_empty() {
                return Err(lost());
            }
            self.inner.write(interleaved)
        }

        fn set_paused(&mut self, paused: bool) {
            self.inner.set_paused(paused);
        }

        fn flush(&mut self) {
            self.inner.flush();
        }

        fn frames_played(&self) -> u64 {
            self.inner.frames_played()
        }

        fn is_drained(&self) -> bool {
            self.gone == Gone::WhileItLooksDrained || self.inner.is_drained()
        }
    }

    fn failing(gone: Gone, opens_once: bool) -> Failing {
        Failing {
            inner: FakeSink::new(NonZeroUsize::new(FRAMES * 2).expect("non-zero")),
            gone,
            opens_once,
            opened: false,
        }
    }

    #[tokio::test]
    async fn a_device_gone_by_the_time_the_audio_has_drained_is_not_an_end() {
        let (engine, _state, mut events) = engine(failing(Gone::WhileItLooksDrained, false));

        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        // Heard to its end with nothing after it, so there is nowhere in it to continue from.
        assert_eq!(
            resume(&next_event(&mut events).await),
            ("one".to_owned(), None)
        );
    }

    #[tokio::test]
    async fn a_loss_once_a_track_is_heard_to_its_end_names_the_start_of_the_next() {
        let (inner, observer) = held_sink();
        let sink = Failing {
            inner,
            ..failing(Gone::OnceHeard, false)
        };
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("set_next is answered");
        observer.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut events).await), "took two");

        observer.release();

        assert_eq!(
            resume(&next_event(&mut events).await),
            ("two".to_owned(), Some(Duration::ZERO))
        );
    }

    #[tokio::test]
    async fn an_output_that_cannot_be_reopened_for_the_next_track_is_an_output_failure() {
        let (inner, observer) = held_sink();
        let sink = Failing {
            inner,
            ..failing(Gone::Never, true)
        };
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        engine
            .set_next(Some(next(track("sine-48k.flac", "two"))))
            .await
            .expect("set_next is answered");
        observer.release();

        assert_eq!(label(&next_event(&mut events).await), "took two");
        assert_eq!(
            resume(&next_event(&mut events).await),
            ("two".to_owned(), Some(Duration::ZERO))
        );
    }

    #[tokio::test]
    async fn a_device_lost_while_stopped_is_replaced_by_the_next_play() {
        let (sink, observer) = held_sink();
        let (engine, mut state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine.stop().await.expect("stop is answered");
        observer.lose();

        engine
            .play(track("sine.flac", "two"))
            .await
            .expect("the output reopens");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(configures(&observer), [spec(44_100), spec(44_100)]);
        assert!(matches!(next_event(&mut events).await, EngineEvent::Ended));
        assert_eq!(observer.played().len() / 2, FRAMES);
    }

    #[tokio::test]
    async fn playback_carries_on_when_nobody_is_listening_for_events() {
        let (sink, observer) = held_sink();
        let (engine, mut state, events) = engine(sink);
        drop(events);

        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(observer.played().len() / 2, FRAMES);
    }

    #[tokio::test]
    async fn half_volume_halves_every_frame_the_sink_receives() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine.set_volume(half()).await.expect("volume is answered");
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(
            bits(&observer.played()),
            bits(&scaled(&decoded("sine.flac"), 0.5))
        );
    }

    #[tokio::test]
    async fn a_volume_change_during_playback_ramps_and_then_holds() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(1_000);
        until(&mut state, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;

        engine.set_volume(half()).await.expect("volume is answered");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        let expected = decoded("sine.flac");
        let played = observer.played();
        assert_eq!(played.len(), expected.len());
        let head = 2_000;
        let tail = 2 * 20_000;
        assert_eq!(bits(&played[..head]), bits(&expected[..head]));
        let from = played.len() - tail;
        assert_eq!(bits(&played[from..]), bits(&scaled(&expected[from..], 0.5)));
    }

    #[tokio::test]
    async fn unity_volume_with_replaygain_off_delivers_the_decoded_samples_untouched() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .set_replay_gain(ReplayGainMode::Off)
            .await
            .expect("the mode is answered");
        engine
            .play(track("sine-rg.flac", "tagged"))
            .await
            .expect("the fixture plays");

        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(bits(&observer.played()), bits(&decoded("sine-rg.flac")));
    }

    #[tokio::test]
    async fn track_gain_changes_on_the_first_frame_of_the_next_track_with_one_configure() {
        let tagged = aeri_engine::fake_open(&track("sine-rg.flac", "").source)
            .expect("fixtures decode")
            .replay_gain()
            .factor(ReplayGainMode::Track);
        assert!(tagged < 1.0, "the fixture should be turned down");
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .set_replay_gain(ReplayGainMode::Track)
            .await
            .expect("the mode is answered");
        engine
            .play(track("sine-rg.flac", "tagged"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "untagged"))))
            .await
            .expect("set_next is answered");

        observer.release();
        until(&mut state, "stopped", stopped).await;

        let played = observer.played();
        let boundary = 2 * FRAMES;
        assert_eq!(played.len(), 2 * boundary);
        assert_eq!(
            bits(&played[..boundary]),
            bits(&scaled(&decoded("sine-rg.flac"), tagged))
        );
        assert_eq!(bits(&played[boundary..]), bits(&decoded("sine.flac")));
        assert_eq!(configures(&observer), [spec(44_100)]);
    }

    #[tokio::test]
    async fn the_chosen_mode_applies_to_a_track_taken_gaplessly() {
        let tagged = aeri_engine::fake_open(&track("sine-rg.flac", "").source)
            .expect("fixtures decode")
            .replay_gain()
            .factor(ReplayGainMode::Track);
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .set_replay_gain(ReplayGainMode::Track)
            .await
            .expect("the mode is answered");
        engine
            .play(track("sine.flac", "untagged"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine-rg.flac", "tagged"))))
            .await
            .expect("set_next is answered");

        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(
            bits(&observer.played()[2 * FRAMES..]),
            bits(&scaled(&decoded("sine-rg.flac"), tagged))
        );
    }

    #[tokio::test]
    async fn a_mode_change_during_playback_reaches_the_track_playing() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .set_replay_gain(ReplayGainMode::Off)
            .await
            .expect("the mode is answered");
        engine
            .play(track("sine-rg.flac", "tagged"))
            .await
            .expect("the fixture plays");
        observer.allow(1_000);
        until(&mut state, "playing", |s| {
            transport(s) == Some(Transport::Playing)
        })
        .await;

        engine
            .set_replay_gain(ReplayGainMode::Track)
            .await
            .expect("the mode is answered");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        let expected = decoded("sine-rg.flac");
        let tagged = aeri_engine::fake_open(&track("sine-rg.flac", "").source)
            .expect("fixtures decode")
            .replay_gain()
            .factor(ReplayGainMode::Track);
        let from = expected.len() - 2 * 20_000;
        assert_eq!(
            bits(&observer.played()[from..]),
            bits(&scaled(&expected[from..], tagged))
        );
    }

    #[tokio::test]
    async fn a_seek_resets_the_chain_so_a_pending_volume_change_does_not_ramp() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine.set_volume(half()).await.expect("volume is answered");

        engine
            .seek(Duration::from_millis(500))
            .await
            .expect("the fixture seeks");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        let mut decoder = aeri_engine::fake_open(&track("sine.flac", "").source).expect("decodes");
        decoder.seek(Duration::from_millis(500)).expect("seeks");
        let mut expected = Vec::new();
        while let Some(block) = decoder.next_block().expect("decodes cleanly") {
            expected.extend_from_slice(block);
        }
        assert_eq!(
            bits(&observer.played_since_flush()),
            bits(&scaled(&expected, 0.5))
        );
    }

    #[tokio::test]
    async fn now_playing_fires_when_the_new_track_is_heard_and_not_before() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        observer.allow(FRAMES as u64 - 1_000);
        assert_eq!(label(&next_event(&mut events).await), "took second");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            events.try_recv().is_err(),
            "the second track was announced before it was heard"
        );

        observer.allow(2_000);
        assert_eq!(label(&next_event(&mut events).await), "now second");
    }

    /// The next `Heard`, past any other event: its title, how much was heard, and when it began.
    async fn next_heard(events: &mut Events) -> (String, Duration, SystemTime) {
        loop {
            if let EngineEvent::Heard {
                track,
                heard,
                began,
            } = any_event(events).await
            {
                let title = track.tags.title().unwrap_or_default().to_owned();
                return (title, heard, began);
            }
        }
    }

    async fn heard_part(events: &mut Events) -> (String, Duration) {
        let (title, heard, _) = next_heard(events).await;
        (title, heard)
    }

    fn part(title: &str, frames: usize) -> (String, Duration) {
        (title.to_owned(), lasting(frames))
    }

    /// A held engine playing a second of audio called "one".
    async fn playing_one() -> (
        Engine,
        watch::Receiver<PlaybackState>,
        Events,
        FakeSinkObserver,
    ) {
        let (sink, observer) = held_sink();
        let (engine, state, events) = engine(sink);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        (engine, state, events, observer)
    }

    #[tokio::test]
    async fn a_track_played_through_was_heard_whole_from_when_it_began() {
        let before = SystemTime::now();
        let (_engine, _state, mut events, observer) = playing_one().await;

        observer.release();
        let (title, heard, began) = next_heard(&mut events).await;

        assert_eq!((title, heard), part("one", FRAMES));
        assert!(before <= began && began <= SystemTime::now(), "{began:?}");
    }

    #[tokio::test]
    async fn a_stopped_track_was_heard_as_far_as_it_played() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        observer.allow(FRAMES as u64 / 2);
        position_reaches(&mut state, lasting(FRAMES / 2)).await;

        engine.stop().await.expect("stop is answered");

        assert_eq!(heard_part(&mut events).await, part("one", FRAMES / 2));
    }

    #[tokio::test]
    async fn a_skipped_track_was_heard_as_far_as_it_played() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        observer.allow(10_000);
        position_reaches(&mut state, lasting(10_000)).await;

        engine
            .play(track("sine.flac", "two"))
            .await
            .expect("the fixture plays");

        assert_eq!(heard_part(&mut events).await, part("one", 10_000));
    }

    #[tokio::test]
    async fn time_paused_adds_nothing_to_what_was_heard() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        observer.allow(10_000);
        position_reaches(&mut state, lasting(10_000)).await;
        engine.pause().await.expect("pause is answered");
        observer.release();
        tokio::time::sleep(Duration::from_millis(50)).await;

        engine.stop().await.expect("stop is answered");

        assert_eq!(heard_part(&mut events).await, part("one", 10_000));
    }

    #[tokio::test]
    async fn what_a_seek_skips_is_not_heard_and_what_it_replays_is_heard_again() {
        for (to, rest) in [(750, FRAMES / 4), (0, FRAMES)] {
            let (engine, mut state, mut events, observer) = playing_one().await;
            observer.allow(10_000);
            position_reaches(&mut state, lasting(10_000)).await;

            engine
                .seek(Duration::from_millis(to))
                .await
                .expect("the fixture seeks");
            observer.release();

            assert_eq!(
                heard_part(&mut events).await,
                part("one", 10_000 + rest),
                "after a seek to {to} ms"
            );
        }
    }

    #[tokio::test]
    async fn a_track_followed_gaplessly_is_heard_once_the_output_reaches_the_next() {
        let (engine, _state, mut events, observer) = playing_one().await;
        engine
            .set_next(Some(next(track("sine.flac", "two"))))
            .await
            .expect("set_next is answered");

        // All of the first and none of the second: the output then holds still.
        observer.allow(FRAMES as u64);

        assert_eq!(heard_part(&mut events).await, part("one", FRAMES));
    }

    #[tokio::test]
    async fn a_seek_does_not_move_when_the_track_began_to_be_heard() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        observer.allow(10_000);
        position_reaches(&mut state, lasting(10_000)).await;
        let began_by = SystemTime::now();
        // So that a time taken after the seek is a later one.
        thread::sleep(Duration::from_millis(20));

        engine
            .seek(Duration::ZERO)
            .await
            .expect("the fixture seeks");
        observer.release();

        let (_, _, began) = next_heard(&mut events).await;
        assert!(began <= began_by, "{began:?} is after {began_by:?}");
    }

    #[tokio::test]
    async fn a_seek_while_held_says_where_it_landed() {
        let (engine, mut state, _events, _observer) = playing_one().await;

        engine
            .seek(Duration::from_millis(500))
            .await
            .expect("the fixture seeks");

        // FLAC lands on a block boundary at or before the target.
        position_reaches(&mut state, Duration::from_millis(390)).await;
    }

    #[tokio::test]
    async fn a_seek_while_paused_says_where_it_landed() {
        let (engine, mut state, _events, _observer) = playing_one().await;
        engine.pause().await.expect("the engine runs");

        engine
            .seek(Duration::from_millis(500))
            .await
            .expect("the fixture seeks");

        // FLAC lands on a block boundary at or before the target.
        position_reaches(&mut state, Duration::from_millis(390)).await;
    }

    #[tokio::test]
    async fn tracks_that_follow_each_other_are_each_heard_whole() {
        for file in ["sine.flac", "sine-48k.flac"] {
            let (engine, _state, mut events, observer) = playing_one().await;
            engine
                .set_next(Some(next(track(file, "two"))))
                .await
                .expect("set_next is answered");

            observer.release();
            let first = heard_part(&mut events).await;
            let (title, heard, _) = next_heard(&mut events).await;

            assert_eq!(first, part("one", FRAMES), "before {file}");
            assert_eq!((title.as_str(), heard), ("two", Duration::from_secs(1)));
        }
    }

    /// Two tracks can be decoded to their ends while the one before them is still going out.
    #[tokio::test]
    async fn tracks_shorter_than_the_output_holds_are_each_heard() {
        let lengths = |source: &Source| match source.file().and_then(Path::to_str) {
            Some("one") => 5_000,
            Some("two") => 2_000,
            _ => 100,
        };
        let open: Opener = Box::new(move |source| {
            Ok(Box::new(FakeDecoder::new(
                spec(44_100),
                lengths(source),
                ReplayGain::default(),
            )))
        });
        let (sink, observer) = held_sink();
        let (events, mut received) = mpsc::unbounded_channel::<EngineEvent>();
        let engine = Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::fake(),
            Duration::ZERO,
            events,
            open,
        )
        .expect("the playback thread starts");
        engine.play(track("one", "one")).await.expect("it plays");
        engine
            .set_next(Some(next(track("two", "two"))))
            .await
            .expect("set_next is answered");
        // Room for the rest of "one" and only some of "two".
        observer.allow(1_200);
        assert_eq!(label(&next_event(&mut received).await), "took two");
        engine
            .set_next(Some(next(track("three", "three"))))
            .await
            .expect("set_next is answered");
        // Room for the rest of "two" and all of "three", with "one" still going out.
        observer.allow(2_000);
        assert_eq!(label(&next_event(&mut received).await), "took three");

        observer.release();

        for (title, frames) in [("one", 5_000), ("two", 2_000), ("three", 100)] {
            assert_eq!(heard_part(&mut received).await, part(title, frames));
        }
    }

    #[tokio::test]
    async fn a_seek_before_a_change_is_heard_goes_on_with_the_same_hearing() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        engine
            .set_next(Some(next(track("sine.flac", "two"))))
            .await
            .expect("set_next is answered");
        observer.allow(FRAMES as u64 - 100);
        assert_eq!(label(&next_event(&mut events).await), "took two");
        position_reaches(&mut state, lasting(FRAMES - 100)).await;

        engine
            .seek(Duration::ZERO)
            .await
            .expect("the fixture seeks");

        observer.release();

        // What was heard before the seek and all of it again, said once.
        assert_eq!(heard_part(&mut events).await, part("one", 2 * FRAMES - 100));
        assert_eq!(heard_part(&mut events).await, part("two", FRAMES));
    }

    #[tokio::test]
    async fn dropping_the_engine_says_what_was_heard() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        observer.allow(10_000);
        position_reaches(&mut state, lasting(10_000)).await;

        drop(engine);

        assert_eq!(heard_part(&mut events).await, part("one", 10_000));
    }

    #[tokio::test]
    async fn an_output_failure_says_what_was_heard_even_if_the_output_forgets() {
        let (inner, observer) = held_sink();
        let (engine, mut state, mut events) = engine(Forgetful { inner, lost: false });
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(FRAMES as u64 / 2);
        position_reaches(&mut state, lasting(FRAMES / 2)).await;

        observer.lose();

        assert_eq!(heard_part(&mut events).await, part("one", FRAMES / 2));
    }

    #[tokio::test]
    async fn an_output_lost_while_draining_says_what_was_heard() {
        let (inner, observer) = held_sink();
        let (engine, mut state, mut events) = engine(Forgetful { inner, lost: false });
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        observer.allow(FRAMES as u64 - 100);
        position_reaches(&mut state, lasting(FRAMES - 100)).await;

        observer.lose();

        assert_eq!(heard_part(&mut events).await, part("one", FRAMES - 100));
    }

    #[tokio::test]
    async fn an_output_that_cannot_be_opened_says_what_was_heard_of_the_track_before() {
        let (engine, mut state, mut events, observer) = playing_one().await;
        observer.allow(10_000);
        position_reaches(&mut state, lasting(10_000)).await;
        observer.refuse();

        engine
            .play(track("sine-48k.flac", "two"))
            .await
            .expect_err("there is no output");

        assert_eq!(heard_part(&mut events).await, part("one", 10_000));
    }

    /// How many blocks a [`Faulty`] decoder gives before it panics.
    const GOOD_BLOCKS: u32 = 2;

    /// A second of audio from a decoder with a fault in it, which panics when the fault is met.
    struct Faulty {
        inner: FakeDecoder,
        blocks_left: Option<u32>,
    }

    impl Decoder for Faulty {
        fn spec(&self) -> StreamSpec {
            self.inner.spec()
        }

        fn duration(&self) -> Option<Duration> {
            self.inner.duration()
        }

        fn replay_gain(&self) -> ReplayGain {
            self.inner.replay_gain()
        }

        fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
            if let Some(left) = &mut self.blocks_left {
                *left = left
                    .checked_sub(1)
                    .expect("the decoder fault a test asked for");
            }
            self.inner.next_block()
        }

        fn seek(&mut self, _: Duration) -> Result<Duration, DecodeError> {
            panic!("the seek fault a test asked for");
        }
    }

    /// An engine for which `panics-*.flac` files hit a fault in the decoder, and the rest open
    /// as fixtures do.
    fn faulty_engine(sink: FakeSink) -> (Engine, watch::Receiver<PlaybackState>, Events) {
        let (events, received) = mpsc::unbounded_channel();
        let open = |source: &Source| -> Result<Box<dyn Decoder>, DecodeError> {
            let faulty = |blocks_left| -> Box<dyn Decoder> {
                Box::new(Faulty {
                    inner: FakeDecoder::new(spec(44_100), FRAMES as u64, ReplayGain::default()),
                    blocks_left,
                })
            };
            match source {
                Source::File(path) if path.ends_with("panics-opening.flac") => {
                    panic!("the opening fault a test asked for")
                }
                Source::File(path) if path.ends_with("panics-decoding.flac") => {
                    Ok(faulty(Some(GOOD_BLOCKS)))
                }
                Source::File(path) if path.ends_with("panics-seeking.flac") => Ok(faulty(None)),
                _ => aeri_engine::fake_open(source),
            }
        };
        let engine = Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::fake(),
            Duration::ZERO,
            events,
            Box::new(open),
        )
        .expect("the playback thread starts");
        let state = engine.subscribe();
        (engine, state, received)
    }

    #[tokio::test]
    async fn a_panic_while_opening_a_track_refuses_it_and_the_current_one_plays_on() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = faulty_engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");

        let refused = engine.play(track("panics-opening.flac", "bad")).await;

        assert!(
            matches!(refused, Err(EngineError::Decode(_))),
            "{refused:?}"
        );
        observer.release();
        assert_eq!(events_until_ended(&mut events).await, ["ended"]);
        assert_eq!(frames(&observer), FRAMES as u64);
    }

    #[tokio::test]
    async fn a_panic_while_opening_the_next_track_fails_it_and_the_current_one_plays_on() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = faulty_engine(sink);
        engine
            .play(track("sine.flac", "first"))
            .await
            .expect("the fixture plays");

        engine
            .set_next(Some(next(track("panics-opening.flac", "bad"))))
            .await
            .expect("set_next is answered");

        assert_eq!(label(&next_event(&mut events).await), "failed bad");
        observer.release();
        assert_eq!(events_until_ended(&mut events).await, ["ended"]);
        assert_eq!(frames(&observer), FRAMES as u64);
    }

    #[tokio::test]
    async fn a_panic_while_decoding_skips_the_rest_of_the_track_and_plays_the_next() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = faulty_engine(sink);
        engine
            .play(track("panics-decoding.flac", "bad"))
            .await
            .expect("it opens");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        observer.release();

        assert_eq!(
            events_until_ended(&mut events).await,
            ["failed bad", "took second", "now second", "ended"]
        );
        engine
            .play(track("sine.flac", "third"))
            .await
            .expect("the engine goes on");
    }

    #[tokio::test]
    async fn a_panic_while_seeking_skips_the_track() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = faulty_engine(sink);
        engine
            .play(track("panics-seeking.flac", "bad"))
            .await
            .expect("it opens");
        engine
            .set_next(Some(next(track("sine.flac", "second"))))
            .await
            .expect("set_next is answered");

        let sought = engine.seek(Duration::from_millis(500)).await;

        assert!(matches!(sought, Err(EngineError::Decode(_))), "{sought:?}");
        observer.release();
        assert_eq!(
            events_until_ended(&mut events).await,
            ["failed bad", "took second", "now second", "ended"]
        );
    }

    #[tokio::test]
    async fn a_panic_while_seeking_to_the_start_offset_opens_the_track_again() {
        let (sink, observer) = held_sink();
        let (engine, _state, mut events) = faulty_engine(sink);

        engine
            .play_from(
                track("panics-seeking.flac", "bad"),
                Duration::from_millis(500),
            )
            .await
            .expect("it plays from the beginning");

        observer.release();
        assert_eq!(events_until_ended(&mut events).await, ["ended"]);
        assert_eq!(frames(&observer), FRAMES as u64);
    }

    /// The default engine opens real files. The decoder itself is tested in `aeri-decode` and
    /// fuzzed; these two check only that the engine reaches it.
    fn real_fixture(file: &str) -> Arc<Track> {
        let path: PathBuf = [
            env!("CARGO_MANIFEST_DIR"),
            "..",
            "aeri-decode",
            "tests",
            "fixtures",
            file,
        ]
        .iter()
        .collect();
        Arc::new(Track {
            tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from(file.to_owned()))]),
            ..Track::new(Source::File(path))
        })
    }

    async fn plays_to_the_end(file: &str) {
        let sink = FakeSink::new(NonZeroUsize::new(CAPACITY).expect("non-zero"));
        let observer = sink.observer();
        // Held until the track is seen: played freely, it can end before the test looks.
        observer.hold();
        let (events, _received) = mpsc::unbounded_channel::<EngineEvent>();
        let engine = Engine::spawn(
            Box::new(sink),
            DeviceWatch::fake(),
            FadeLength::new(Duration::ZERO),
            events,
        )
        .expect("the playback thread starts");
        let mut state = engine.subscribe();
        engine
            .play(real_fixture(file))
            .await
            .expect("the fixture plays");
        until(&mut state, "playing", |s| transport(s).is_some()).await;
        observer.release();
        until(&mut state, "stopped", stopped).await;
        assert_eq!(observer.played().len() as u64 / 2, FRAMES as u64);
    }

    #[tokio::test]
    async fn the_default_engine_plays_a_real_flac_to_the_end() {
        plays_to_the_end("sine.flac").await;
    }

    #[tokio::test]
    async fn the_default_engine_plays_a_real_mp3_to_the_end() {
        plays_to_the_end("sine.mp3").await;
    }

    /// 441 frames at 44.1 kHz.
    const FADE: Duration = Duration::from_millis(10);

    /// An engine that fades over `fade`, over a sink that does not.
    fn engine_fading(
        sink: impl OutputSink + 'static,
        fade: Duration,
    ) -> (Engine, watch::Receiver<PlaybackState>, Events) {
        let (events, received) = mpsc::unbounded_channel();
        let engine = Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::fake(),
            fade,
            events,
            Box::new(aeri_engine::fake_open),
        )
        .expect("the playback thread starts");
        let state = engine.subscribe();
        (engine, state, received)
    }

    /// What `sine.flac` decodes to from where a seek to `at` lands.
    fn decoded_from(at: Duration) -> Vec<f32> {
        let mut decoder = aeri_engine::fake_open(&track("sine.flac", "").source).expect("decodes");
        decoder.seek(at).expect("seeks");
        let mut samples = Vec::new();
        while let Some(block) = decoder.next_block().expect("decodes cleanly") {
            samples.extend_from_slice(block);
        }
        samples
    }

    /// `samples` of stereo audio, rising linearly over [`FADE`].
    fn faded_in(samples: &[f32]) -> Vec<f32> {
        (1_u16..)
            .zip(samples.chunks(2))
            .flat_map(|(frame, pair)| scaled(pair, f32::from(frame.min(441)) / 441.0))
            .collect()
    }

    /// Each sample is as expected, to within the steps a gain is made of.
    #[track_caller]
    fn assert_close(played: &[f32], expected: &[f32]) {
        assert_eq!(played.len(), expected.len());
        for (index, (played, expected)) in played.iter().zip(expected).enumerate() {
            assert!(
                (played - expected).abs() <= 1.0e-4,
                "sample {index}: {played} is not {expected}"
            );
        }
    }

    #[tokio::test]
    async fn a_seek_fades_in() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine_fading(sink, FADE);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        let to = Duration::from_millis(500);
        engine.seek(to).await.expect("the fixture seeks");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_close(&observer.played_since_flush(), &faded_in(&decoded_from(to)));
    }

    #[tokio::test]
    async fn a_seek_fades_in_over_the_length_last_set() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine_fading(sink, Duration::ZERO);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        engine.set_fade(FADE).await.expect("the engine is running");

        let to = Duration::from_millis(500);
        engine.seek(to).await.expect("the fixture seeks");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_close(&observer.played_since_flush(), &faded_in(&decoded_from(to)));
    }

    #[tokio::test]
    async fn a_start_part_way_fades_in() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine_fading(sink, FADE);
        let at = Duration::from_millis(500);

        engine
            .play_from(track("sine.flac", "one"), at)
            .await
            .expect("the fixture plays");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_close(&observer.played(), &faded_in(&decoded_from(at)));
    }

    #[tokio::test]
    async fn a_track_played_from_its_start_does_not_fade_in() {
        let (sink, observer) = held_sink();
        let (engine, mut state, _events) = engine_fading(sink, FADE);

        engine
            .play_from(track("sine.flac", "one"), Duration::ZERO)
            .await
            .expect("the fixture plays");
        observer.release();
        until(&mut state, "stopped", stopped).await;

        assert_eq!(bits(&observer.played()), bits(&decoded("sine.flac")));
    }

    /// Like a device sink fading out a flush. Its fade is counted in the engine's looks at it,
    /// not in time, so that no outcome depends on how fast either thread runs.
    struct Lingering {
        inner: FakeSink,
        /// How many looks after a flush find it still fading.
        looks: usize,
        /// Those left of the fade under way.
        left: AtomicUsize,
        cut_off: Arc<AtomicBool>,
        written: Arc<Notify>,
    }

    impl Lingering {
        /// To be told before the output is reopened or closed.
        fn note_cut_off(&self) {
            if self.left.load(Ordering::SeqCst) > 0 {
                self.cut_off.store(true, Ordering::SeqCst);
            }
        }
    }

    impl OutputSink for Lingering {
        fn configure(
            &mut self,
            device: &DeviceId,
            requested: StreamSpec,
        ) -> Result<StreamSpec, SinkError> {
            self.note_cut_off();
            self.left.store(0, Ordering::SeqCst);
            self.inner.configure(device, requested)
        }

        fn write(&mut self, interleaved: &[f32]) -> Result<usize, SinkError> {
            let frames = self.inner.write(interleaved)?;
            if frames > 0 {
                self.written.notify_one();
            }
            Ok(frames)
        }

        fn set_paused(&mut self, paused: bool) {
            self.inner.set_paused(paused);
        }

        fn flush(&mut self) {
            self.left.store(self.looks, Ordering::SeqCst);
            self.inner.flush();
        }

        fn frames_played(&self) -> u64 {
            self.inner.frames_played()
        }

        fn is_drained(&self) -> bool {
            let fading = self
                .left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                });
            fading.is_err() && self.inner.is_drained()
        }
    }

    impl Drop for Lingering {
        fn drop(&mut self) {
            self.note_cut_off();
        }
    }

    /// A fade that is over by the engine's second look.
    const ENDS: usize = 1;
    /// A fade that outlasts any wait, as on a stalled output.
    const STALLS: usize = usize::MAX;

    /// A held engine playing "one", with audio in a sink whose fade lasts `looks`. The flag
    /// says whether the sink was reopened or closed before a fade was over.
    async fn lingering(looks: usize) -> (Engine, FakeSinkObserver, Arc<AtomicBool>) {
        let (inner, observer) = held_sink();
        let cut_off = Arc::new(AtomicBool::new(false));
        let written = Arc::new(Notify::new());
        let sink = Lingering {
            inner,
            looks,
            left: AtomicUsize::new(0),
            cut_off: Arc::clone(&cut_off),
            written: Arc::clone(&written),
        };
        let (engine, _state, _events) = engine_fading(sink, FADE);
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        // `play` is answered before the first write, and an empty output has nothing to fade.
        timeout(PATIENCE, written.notified())
            .await
            .expect("the engine writes");
        (engine, observer, cut_off)
    }

    /// The longest the engine waits for an output to fall silent.
    const DEADLINE: Duration = Duration::from_millis(250);

    /// Drops the engine on a thread of its own, and says how long that took.
    fn quit(engine: Engine) -> thread::JoinHandle<Duration> {
        thread::Builder::new()
            .name("test-quit".into())
            .spawn(move || {
                let started = Instant::now();
                drop(engine);
                started.elapsed()
            })
            .expect("the thread starts")
    }

    #[tokio::test]
    async fn quitting_flushes_and_waits_for_the_fade_before_closing() {
        let (engine, observer, cut_off) = lingering(ENDS).await;

        quit(engine).join().expect("the engine drops");

        assert_eq!(flushes(&observer), 1);
        assert!(!cut_off.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn quitting_gives_up_on_a_stalled_output_at_the_deadline() {
        let (engine, _observer, cut_off) = lingering(STALLS).await;

        let took = quit(engine).join().expect("the engine drops");

        assert!(took >= DEADLINE, "{took:?}");
        assert!(cut_off.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn quitting_does_not_wait_for_a_lost_output() {
        let (engine, observer, _cut_off) = lingering(STALLS).await;
        observer.lose();

        let took = quit(engine).join().expect("the engine drops");

        assert!(took < DEADLINE, "{took:?}");
    }

    #[tokio::test]
    async fn a_skip_to_another_format_waits_for_the_fade_before_reopening() {
        let (engine, observer, cut_off) = lingering(ENDS).await;

        engine
            .play(track("sine-48k.flac", "two"))
            .await
            .expect("the fixture plays");

        assert_eq!(flushes(&observer), 1);
        assert_eq!(configures(&observer), [spec(44_100), spec(48_000)]);
        assert!(!cut_off.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_skip_to_another_format_gives_up_on_a_stalled_output_at_the_deadline() {
        let (engine, observer, cut_off) = lingering(STALLS).await;
        let started = Instant::now();

        engine
            .play(track("sine-48k.flac", "two"))
            .await
            .expect("the fixture plays");

        assert!(started.elapsed() >= DEADLINE);
        assert_eq!(configures(&observer), [spec(44_100), spec(48_000)]);
        assert!(cut_off.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_skip_within_a_format_does_not_wait() {
        let (engine, observer, _cut_off) = lingering(STALLS).await;
        let started = Instant::now();

        engine
            .play(track("sine.flac", "two"))
            .await
            .expect("the fixture plays");

        assert!(started.elapsed() < DEADLINE);
        assert_eq!(configures(&observer), [spec(44_100)]);
    }

    /// A list of the devices named, with the system default among them.
    fn devices(ids: &[&str], default: &str) -> Devices {
        let connected = ids
            .iter()
            .map(|&id| Device {
                id: DeviceId::new(id),
                name: id.into(),
            })
            .collect();
        Devices::new(connected, Some(&DeviceId::new(default)))
    }

    /// An engine over a device that plays without limit, told of the devices sent to it.
    fn engine_on(
        list: Devices,
    ) -> (
        Engine,
        watch::Receiver<PlaybackState>,
        watch::Sender<Devices>,
        FakeSinkObserver,
    ) {
        let sink = FakeSink::new(NonZeroUsize::new(CAPACITY).expect("non-zero"));
        let observer = sink.observer();
        let (list, watched) = watch::channel(list);
        let (events, _) = mpsc::unbounded_channel::<EngineEvent>();
        let engine = Engine::spawn_with(
            Box::new(sink),
            DeviceWatch::from(watched),
            Duration::ZERO,
            events,
            Box::new(aeri_engine::fake_open),
        )
        .expect("the playback thread starts");
        let state = engine.subscribe();
        (engine, state, list, observer)
    }

    fn ids(opened: &[&str]) -> Vec<DeviceId> {
        opened.iter().map(|&id| DeviceId::new(id)).collect()
    }

    #[tokio::test]
    async fn a_play_opens_the_default_in_the_list() {
        let (engine, _state, _list, observer) =
            engine_on(devices(&["speakers", "headphones"], "headphones"));

        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        assert_eq!(observer.opened(), ids(&["headphones"]));
    }

    #[tokio::test]
    async fn after_the_default_changes_the_next_play_opens_the_new_one() {
        let (engine, _state, list, observer) =
            engine_on(devices(&["speakers", "headphones"], "speakers"));
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        list.send_replace(devices(&["speakers", "headphones"], "headphones"));
        // The same spec, which on the same device would keep the output open.
        engine
            .play(track("sine.flac", "two"))
            .await
            .expect("the fixture plays");

        assert_eq!(observer.opened(), ids(&["speakers", "headphones"]));
    }

    #[tokio::test]
    async fn the_output_stays_open_while_the_default_does() {
        let (engine, _state, list, observer) = engine_on(devices(&["speakers"], "speakers"));
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");

        list.send_replace(devices(&["speakers", "headphones"], "speakers"));
        engine
            .play(track("sine.flac", "two"))
            .await
            .expect("the fixture plays");

        assert_eq!(observer.opened(), ids(&["speakers"]));
    }

    #[tokio::test]
    async fn with_no_device_a_play_fails_and_what_was_playing_stops() {
        let (engine, mut state, list, observer) = engine_on(devices(&["speakers"], "speakers"));
        observer.hold();
        engine
            .play(track("sine.flac", "one"))
            .await
            .expect("the fixture plays");
        until(&mut state, "buffering", |s| {
            transport(s) == Some(Transport::Buffering)
        })
        .await;

        list.send_replace(Devices::default());
        let refused = engine.play(track("sine.flac", "two")).await;

        assert!(
            matches!(refused, Err(EngineError::Output(SinkError::NoDevice))),
            "{refused:?}"
        );
        until(&mut state, "stopped", stopped).await;
        observer.release();
        assert_eq!(frames(&observer), 0, "the old output still held audio");
        assert_eq!(observer.opened(), ids(&["speakers"]));
    }
}
