//! Crossfade, against `FakeSink`. Tracks are generated: 1,000 frames a second, so a frame is a
//! millisecond, and each track a different ramp, so what was played says which frames of which
//! tracks are in it.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use aeri_audio::{FakeSink, FakeSinkObserver};
    use aeri_core::{
        Channels, PlaybackState, ReplayGain, ReplayGainMode, SampleRate, Source, StreamSpec, Track,
        Transport, Volume,
    };
    use aeri_decode::{DecodeError, Decoder};
    use aeri_engine::{DeviceWatch, Engine, EngineEvent, Next, Transition};
    use proptest::prelude::*;
    use proptest::test_runner::TestCaseError;
    use tokio::sync::{mpsc, watch};
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(5);
    const RATE: u32 = 1_000;
    /// Frames the fake device buffers, and so how far the engine writes while it is held.
    const CAPACITY: u64 = 64;
    const BLOCK: u64 = 100;

    /// The most frames the engine mixes ahead of the output, and so the most of a track that
    /// is out of reach of a change to the slot or the volume.
    const CHUNK: u64 = 1_024;

    #[derive(Debug, Clone, Copy)]
    struct Plan {
        frames: u64,
        rate: u32,
        /// Whether the track says how long it is.
        stated: bool,
        fails_after: Option<u64>,
        replay_gain_db: Option<f32>,
        reopened: Reopened,
    }

    /// What opening the track a second time gives.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Reopened {
        Same,
        Fails,
        AtRate(u32),
    }

    const fn plan(frames: u64) -> Plan {
        Plan {
            frames,
            rate: RATE,
            stated: true,
            fails_after: None,
            replay_gain_db: None,
            reopened: Reopened::Same,
        }
    }

    /// The sample at `frame` of the track at `index`, the same on both channels.
    fn sample(index: usize, frame: u64) -> f32 {
        let base = [0.1, -0.3, 0.5][index];
        base + f32::from(u16::try_from(frame).expect("a short track")) / 100_000.0
    }

    fn samples(index: usize, frames: std::ops::Range<u64>) -> Vec<f32> {
        frames.flat_map(|frame| [sample(index, frame); 2]).collect()
    }

    struct Ramp {
        index: usize,
        plan: Plan,
        at: u64,
        block: Vec<f32>,
        decoded: Arc<AtomicU64>,
    }

    impl Decoder for Ramp {
        fn spec(&self) -> StreamSpec {
            StreamSpec {
                sample_rate: SampleRate::new(self.plan.rate).expect("non-zero"),
                channels: Channels::new(2).expect("non-zero"),
            }
        }

        fn duration(&self) -> Option<Duration> {
            self.plan
                .stated
                .then(|| self.spec().sample_rate.duration_of(self.plan.frames))
        }

        fn replay_gain(&self) -> ReplayGain {
            ReplayGain {
                track_gain_db: self.plan.replay_gain_db,
                ..ReplayGain::default()
            }
        }

        fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
            let last = self.plan.fails_after.unwrap_or(self.plan.frames);
            let end = last.min(self.at + BLOCK);
            if self.at == end {
                if self.plan.fails_after.is_some() {
                    return Err(DecodeError::Corrupt("a packet failed to decode"));
                }
                return Ok(None);
            }
            self.block = samples(self.index, self.at..end);
            self.at = end;
            self.decoded.fetch_max(end, Ordering::SeqCst);
            Ok(Some(&self.block))
        }

        fn seek(&mut self, to: Duration) -> Result<Duration, DecodeError> {
            let frame = u64::try_from(to.as_millis()).expect("a short track")
                * u64::from(self.plan.rate)
                / 1_000;
            self.at = frame.min(self.plan.frames);
            Ok(self.spec().sample_rate.duration_of(self.at))
        }
    }

    struct Rig {
        engine: Engine,
        state: watch::Receiver<PlaybackState>,
        observer: FakeSinkObserver,
        events: mpsc::UnboundedReceiver<EngineEvent>,
        decoded: Vec<Arc<AtomicU64>>,
    }

    fn track(index: usize) -> Arc<Track> {
        Arc::new(Track::new(Source::File(PathBuf::from(index.to_string()))))
    }

    fn next(index: usize) -> Next {
        Next {
            track: track(index),
            transition: Transition::Crossfade,
        }
    }

    /// An engine crossfading over `crossfade` frames, its tracks `plans` by index, into a held
    /// device.
    async fn rig(plans: &[Plan], crossfade: u64) -> Rig {
        let sink = FakeSink::new(
            NonZeroUsize::new(usize::try_from(CAPACITY).expect("small")).expect("non-zero"),
        );
        let observer = sink.observer();
        observer.hold();
        let decoded: Vec<Arc<AtomicU64>> = plans.iter().map(|_| Arc::default()).collect();
        let (events, received) = mpsc::unbounded_channel();
        let open = {
            let plans = plans.to_vec();
            let decoded = decoded.clone();
            let opened: Vec<AtomicU64> = plans.iter().map(|_| AtomicU64::new(0)).collect();
            move |source: &Source| -> Result<Box<dyn Decoder>, DecodeError> {
                let index: usize = source
                    .file()
                    .and_then(|path| path.to_str())
                    .and_then(|name| name.parse().ok())
                    .expect("a planned track");
                let mut plan = plans[index];
                if opened[index].fetch_add(1, Ordering::SeqCst) > 0 {
                    match plan.reopened {
                        Reopened::Same => {}
                        Reopened::Fails => return Err(DecodeError::Corrupt("it is gone")),
                        Reopened::AtRate(rate) => plan.rate = rate,
                    }
                }
                Ok(Box::new(Ramp {
                    index,
                    plan,
                    at: 0,
                    block: Vec::new(),
                    decoded: Arc::clone(&decoded[index]),
                }))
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
        engine
            .set_crossfade(Duration::from_millis(crossfade))
            .await
            .expect("the engine is running");
        let state = engine.subscribe();
        Rig {
            engine,
            state,
            observer,
            events: received,
            decoded,
        }
    }

    impl Rig {
        /// Plays track 0 with track 1 in the slot, and waits until the engine has read
        /// `frames` of track 0.
        async fn start(&self, frames: u64) {
            self.engine.play(track(0)).await.expect("it plays");
            self.engine
                .set_next(Some(next(1)))
                .await
                .expect("the slot is set");
            self.until_read(0, frames).await;
        }

        async fn until_read(&self, index: usize, frames: u64) {
            let deadline = Instant::now() + PATIENCE;
            while self.decoded[index].load(Ordering::SeqCst) < frames {
                assert!(
                    Instant::now() < deadline,
                    "read only {} frames of track {index}",
                    self.decoded[index].load(Ordering::SeqCst)
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        async fn next_event(&mut self) -> EngineEvent {
            timeout(PATIENCE, self.events.recv())
                .await
                .expect("an event in time")
                .expect("the engine is running")
        }

        /// Lets the device play until the engine stops by itself, and returns what it played.
        async fn finish(&mut self) -> Vec<f32> {
            self.observer.release();
            while !matches!(self.next_event().await, EngineEvent::Ended) {}
            self.observer.played()
        }
    }

    /// `first` and `second` as played with their last and first `overlap` frames crossfaded.
    fn crossfaded(first: &[f32], second: &[f32], overlap: usize) -> Vec<f32> {
        let alone = first.len() - overlap * 2;
        let mut out = first[..alone].to_vec();
        let steps = f32::from(u16::try_from(overlap + 1).expect("a short overlap"));
        let mixed = (1_u16..).zip(first[alone..].chunks(2).zip(second.chunks(2)));
        for (number, (old, new)) in mixed {
            let angle = f32::from(number) / steps * std::f32::consts::FRAC_PI_2;
            for (old, new) in old.iter().zip(new) {
                out.push(old.mul_add(angle.cos(), new * angle.sin()));
            }
        }
        out.extend_from_slice(&second[overlap * 2..]);
        out
    }

    #[track_caller]
    fn assert_close(played: &[f32], expected: &[f32]) {
        assert_eq!(played.len(), expected.len(), "samples played");
        for (index, (played, expected)) in played.iter().zip(expected).enumerate() {
            assert!(
                (played - expected).abs() <= 1.0e-4,
                "sample {index}: {played} is not {expected}"
            );
        }
    }

    #[tokio::test]
    async fn a_track_that_ends_by_itself_overlaps_the_next() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(2_000).await;

        let played = rig.finish().await;

        assert_close(
            &played,
            &crossfaded(&samples(0, 0..8_000), &samples(1, 0..6_000), 2_000),
        );
    }

    fn title(track: &Track) -> String {
        track.source.to_string()
    }

    fn label(event: &EngineEvent) -> String {
        match event {
            EngineEvent::TookNext(track) => format!("took {}", title(track)),
            EngineEvent::PutBack(track) => format!("put back {}", title(track)),
            EngineEvent::NowPlaying(track) => format!("now {}", title(track)),
            EngineEvent::Failed(track) => format!("failed {}", title(track)),
            EngineEvent::Heard { track, heard, .. } => {
                format!("heard {} {}", title(track), heard.as_millis())
            }
            EngineEvent::Ended => "ended".to_owned(),
            EngineEvent::OutputFailed { track, at } => {
                format!("lost {} {:?}", title(track), at.map(|at| at.as_millis()))
            }
            other => panic!("an event this test does not know: {other:?}"),
        }
    }

    impl Rig {
        /// The events up to and including the one labeled `last`, as labels.
        async fn events_until(&mut self, last: &str) -> Vec<String> {
            let mut seen = Vec::new();
            while seen.last().is_none_or(|seen| seen != last) {
                seen.push(label(&self.next_event().await));
            }
            seen
        }

        /// Lets the device play until `millis` of the track at `index` have been heard, the
        /// device having been allowed `frames` more.
        async fn hear(&mut self, index: usize, millis: u64, frames: u64) {
            self.observer.allow(frames);
            let file = index.to_string();
            let at = Duration::from_millis(millis);
            timeout(
                PATIENCE,
                self.state.wait_for(|state| {
                    matches!(state, PlaybackState::Active { track, position, .. }
                        if title(track) == file && *position >= at)
                }),
            )
            .await
            .expect("that much is heard")
            .expect("the engine is running");
        }

        /// Lets the device play `frames`, by which the slot has been taken for track 1, puts
        /// track 2 in it while the device holds, and lets the device play on.
        async fn queue_third(&mut self, frames: u64) {
            self.observer.allow(frames);
            assert_eq!(label(&self.next_event().await), "took 1");
            self.engine
                .set_next(Some(next(2)))
                .await
                .expect("the slot is set");
            self.observer.release();
        }

        fn now(&self) -> Option<(String, Transport, u64)> {
            match &*self.state.borrow() {
                PlaybackState::Active {
                    track,
                    transport,
                    position,
                    ..
                } => Some((
                    title(track),
                    *transport,
                    u64::try_from(position.as_millis()).expect("short"),
                )),
                _ => None,
            }
        }
    }

    /// Two tracks of 8,000 and 6,000 frames and a crossfade of 2,000, 500 frames into it.
    async fn mid_crossfade() -> Rig {
        let mut rig = rig(&[plan(8_000), plan(6_000), plan(3_000)], 2_000).await;
        rig.start(3_000).await;
        rig.hear(1, 500, 6_500).await;
        rig
    }

    fn whole(index: usize, frames: u64) -> Vec<f32> {
        samples(index, 0..frames)
    }

    #[tokio::test]
    async fn the_next_track_is_the_one_playing_from_its_first_audible_frame() {
        let mut rig = mid_crossfade().await;

        assert_eq!(rig.now(), Some(("1".into(), Transport::Playing, 500)));
        assert_eq!(
            rig.events_until("now 1").await,
            ["took 1", "now 1"],
            "the first is still heard"
        );
        rig.observer.release();
        assert_eq!(
            rig.events_until("ended").await,
            ["heard 0 8000", "heard 1 6000", "ended"],
            "both were heard whole, the overlap included"
        );
    }

    #[tokio::test]
    async fn the_slot_is_taken_when_the_crossfade_starts_and_not_when_the_file_is_read() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;
        rig.hear(0, 4_000, 4_000).await;

        assert!(rig.events.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_slot_changed_before_the_crossfade_starts_is_what_crossfades() {
        let mut rig = rig(&[plan(8_000), plan(6_000), plan(3_000)], 2_000).await;
        rig.start(3_000).await;
        rig.hear(0, 4_000, 4_000).await;

        rig.engine
            .set_next(Some(next(2)))
            .await
            .expect("the slot is set");

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(2, 3_000), 1_500),
        );
    }

    #[tokio::test]
    async fn a_gapless_next_track_does_not_crossfade() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;

        rig.engine
            .set_next(Some(Next {
                transition: Transition::Gapless,
                ..next(1)
            }))
            .await
            .expect("the slot is set");

        let expected = [whole(0, 8_000), whole(1, 6_000)].concat();
        assert_close(&rig.finish().await, &expected);
    }

    #[tokio::test]
    async fn a_slot_cleared_before_the_crossfade_starts_lets_the_track_end_alone() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;
        rig.hear(0, 4_000, 4_000).await;

        rig.engine
            .set_next(None)
            .await
            .expect("the slot is cleared");

        assert_close(&rig.finish().await, &whole(0, 8_000));
    }

    #[tokio::test]
    async fn a_next_track_with_no_stated_length_crossfades_over_the_whole_setting() {
        let unstated = Plan {
            stated: false,
            ..plan(3_000)
        };
        let mut rig = rig(&[plan(8_000), unstated], 2_000).await;
        rig.start(3_000).await;

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(1, 3_000), 2_000),
        );
    }

    #[tokio::test]
    async fn a_track_of_no_stated_length_that_ends_inside_the_overlap_is_followed_gaplessly() {
        let unstated = Plan {
            stated: false,
            ..plan(500)
        };
        let mut rig = rig(&[plan(8_000), unstated, plan(3_000)], 2_000).await;
        rig.start(3_000).await;
        rig.queue_third(6_100).await;

        let events = rig.events_until("ended").await;

        let mut expected = crossfaded(
            &whole(0, 8_000),
            &[whole(1, 500), vec![0.0; 3_000]].concat(),
            2_000,
        );
        expected.truncate(16_000);
        expected.extend(whole(2, 3_000));
        assert_close(&rig.observer.played(), &expected);
        assert!(events.contains(&"heard 1 500".to_owned()), "{events:?}");
    }

    #[tokio::test]
    async fn a_next_track_shorter_than_the_overlap_overlaps_by_half_of_itself() {
        let mut rig = rig(&[plan(8_000), plan(1_000)], 2_000).await;
        rig.start(3_000).await;

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(1, 1_000), 500),
        );
    }

    #[tokio::test]
    async fn a_track_shorter_than_the_overlap_gives_what_is_left_of_it() {
        let mut rig = rig(&[plan(8_000), plan(3_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;
        rig.queue_third(6_600).await;

        rig.events_until("ended").await;

        // 1,500 frames into its predecessor and the 1,500 left into its successor.
        let first = crossfaded(&whole(0, 8_000), &whole(1, 3_000), 1_500);
        assert_close(
            &rig.observer.played(),
            &crossfaded(&first, &whole(2, 6_000), 1_500),
        );
    }

    #[tokio::test]
    async fn three_tracks_in_a_row_each_crossfade_into_the_next() {
        let mut rig = rig(&[plan(8_000), plan(6_000), plan(5_000)], 2_000).await;
        rig.start(3_000).await;
        rig.queue_third(6_100).await;

        rig.events_until("ended").await;

        let first = crossfaded(&whole(0, 8_000), &whole(1, 6_000), 2_000);
        assert_close(
            &rig.observer.played(),
            &crossfaded(&first, &whole(2, 5_000), 2_000),
        );
    }

    #[tokio::test]
    async fn a_track_of_another_format_does_not_crossfade() {
        let other = Plan {
            rate: 2_000,
            ..plan(6_000)
        };
        let mut rig = rig(&[plan(8_000), other], 2_000).await;
        rig.start(3_000).await;

        assert_close(
            &rig.finish().await,
            &[whole(0, 8_000), whole(1, 6_000)].concat(),
        );
    }

    #[tokio::test]
    async fn a_track_that_fails_part_way_crossfades_from_what_was_read() {
        let failing = Plan {
            fails_after: Some(5_000),
            ..plan(8_000)
        };
        let mut rig = rig(&[failing, plan(6_000)], 2_000).await;
        rig.start(3_000).await;
        rig.observer.release();

        let events = rig.events_until("ended").await;

        assert_eq!(events[..2], ["failed 0", "took 1"]);
        assert_close(
            &rig.observer.played(),
            &crossfaded(&whole(0, 5_000), &whole(1, 6_000), 2_000),
        );
    }

    #[tokio::test]
    async fn a_seek_before_the_crossfade_moves_the_current_track_and_drops_what_was_held() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;

        rig.engine
            .seek(Duration::from_millis(7_000))
            .await
            .expect("it seeks");
        rig.observer.release();
        rig.events_until("ended").await;

        assert_close(
            &rig.observer.played_since_flush(),
            &crossfaded(&samples(0, 7_000..8_000), &whole(1, 6_000), 1_000),
        );
    }

    #[tokio::test]
    async fn a_seek_during_a_crossfade_ends_the_old_track_and_moves_the_new_one() {
        let mut rig = mid_crossfade().await;

        rig.engine
            .seek(Duration::from_millis(3_000))
            .await
            .expect("it seeks");
        rig.observer.release();
        let events = rig.events_until("ended").await;

        assert_close(
            &rig.observer.played_since_flush(),
            &samples(1, 3_000..6_000),
        );
        assert!(events.contains(&"heard 0 6500".to_owned()), "{events:?}");
        assert!(events.contains(&"heard 1 3500".to_owned()), "{events:?}");
    }

    /// Plays `frames` of track 0, by which track 1 has been taken and is not yet heard, seeks
    /// to 1,000 and lets the device play to the end. What happened, and what was played since.
    async fn seek_once_taken(
        crossfade: u64,
        transition: Transition,
        frames: u64,
    ) -> (Vec<String>, Vec<f32>) {
        let mut rig = rig(&[plan(8_000), plan(6_000)], crossfade).await;
        rig.start(BLOCK).await;
        rig.engine
            .set_next(Some(Next {
                transition,
                ..next(1)
            }))
            .await
            .expect("the slot is set");
        rig.hear(0, frames, frames).await;
        let mut events = rig.events_until("took 1").await;

        rig.engine
            .seek(Duration::from_millis(1_000))
            .await
            .expect("it seeks");
        assert_eq!(rig.now().map(|(title, ..)| title), Some("0".into()));
        rig.observer.release();
        events.extend(rig.events_until("ended").await);
        (events, rig.observer.played_since_flush())
    }

    #[tokio::test]
    async fn a_seek_before_a_gapless_change_moves_the_track_heard() {
        let (events, played) = seek_once_taken(0, Transition::Crossfade, 7_950).await;

        assert_close(
            &played,
            &[samples(0, 1_000..8_000), whole(1, 6_000)].concat(),
        );
        assert_eq!(
            events,
            [
                "took 1",
                "put back 1",
                "took 1",
                "heard 0 14950",
                "now 1",
                "heard 1 6000",
                "ended"
            ]
        );
    }

    #[tokio::test]
    async fn a_seek_before_a_crossfade_is_heard_moves_the_track_heard() {
        let (events, played) = seek_once_taken(2_000, Transition::Crossfade, 5_980).await;

        assert_close(
            &played,
            &crossfaded(&samples(0, 1_000..8_000), &whole(1, 6_000), 2_000),
        );
        assert_eq!(
            events,
            [
                "took 1",
                "put back 1",
                "took 1",
                "now 1",
                "heard 0 12980",
                "heard 1 6000",
                "ended"
            ]
        );
    }

    #[tokio::test]
    async fn a_gapless_track_put_back_by_a_seek_still_does_not_crossfade() {
        let (_, played) = seek_once_taken(2_000, Transition::Gapless, 7_950).await;

        assert_close(
            &played,
            &[samples(0, 1_000..8_000), whole(1, 6_000)].concat(),
        );
    }

    /// The output can hold more than one change. The slot takes one track: the first of them.
    #[tokio::test]
    async fn a_seek_puts_back_the_first_track_taken_and_drops_those_after_it() {
        let other = Plan {
            rate: 2_000,
            ..plan(3_000)
        };
        for third in [plan(3_000), other] {
            let mut rig = rig(&[plan(8_000), plan(20), third], 0).await;
            rig.start(BLOCK).await;
            rig.observer.allow(7_946);
            let mut events = rig.events_until("took 1").await;
            rig.engine
                .set_next(Some(next(2)))
                .await
                .expect("the slot is set");
            rig.observer.allow(20);
            events.extend(rig.events_until("took 2").await);

            rig.engine
                .seek(Duration::from_millis(1_000))
                .await
                .expect("it seeks");
            rig.observer.release();
            events.extend(rig.events_until("ended").await);

            assert_close(
                &rig.observer.played_since_flush(),
                &[samples(0, 1_000..8_000), whole(1, 20)].concat(),
            );
            let count = |label: &str| events.iter().filter(|event| *event == label).count();
            for (label, times) in [
                ("put back 1", 1),
                ("took 1", 2),
                ("took 2", 1),
                ("now 1", 1),
                ("now 2", 0),
                ("heard 1 20", 1),
            ] {
                assert_eq!(count(label), times, "{label} in {events:?}");
            }
        }
    }

    /// The file of a track put back can have gone, or changed, since it was first opened.
    #[tokio::test]
    async fn a_track_put_back_is_played_as_it_opens_the_second_time() {
        for reopened in [Reopened::Fails, Reopened::AtRate(2_000)] {
            let second = Plan {
                reopened,
                ..plan(20)
            };
            let mut rig = rig(&[plan(8_000), second], 0).await;
            rig.start(BLOCK).await;
            rig.observer.allow(7_946);
            rig.events_until("took 1").await;

            rig.engine
                .seek(Duration::from_millis(1_000))
                .await
                .expect("it seeks");
            rig.events_until("put back 1").await;
            if reopened == Reopened::Fails {
                // The slot is empty, and offering the track again says why.
                rig.engine
                    .set_next(Some(next(1)))
                    .await
                    .expect("the slot is set");
                rig.events_until("failed 1").await;
            }
            rig.observer.release();
            rig.events_until("ended").await;

            // In another format the output is reopened, which forgets the track before.
            assert_close(
                &rig.observer.played_since_flush(),
                &if reopened == Reopened::Fails {
                    samples(0, 1_000..8_000)
                } else {
                    whole(1, 20)
                },
            );
        }
    }

    #[tokio::test]
    async fn a_seek_from_the_first_audible_frame_of_a_gapless_change_moves_the_new_track() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 0).await;
        rig.start(BLOCK).await;
        rig.hear(1, 1, 8_001).await;

        rig.engine
            .seek(Duration::from_millis(3_000))
            .await
            .expect("it seeks");
        rig.observer.release();
        rig.events_until("ended").await;

        assert_close(
            &rig.observer.played_since_flush(),
            &samples(1, 3_000..6_000),
        );
    }

    #[tokio::test]
    async fn a_crossfade_turned_on_during_a_track_is_used_at_its_end() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 0).await;
        rig.start(BLOCK).await;

        rig.engine
            .set_crossfade(Duration::from_millis(2_000))
            .await
            .expect("set");

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(1, 6_000), 2_000),
        );
    }

    #[tokio::test]
    async fn a_crossfade_turned_off_before_it_starts_leaves_the_change_gapless() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;

        rig.engine.set_crossfade(Duration::ZERO).await.expect("set");

        assert_close(
            &rig.finish().await,
            &[whole(0, 8_000), whole(1, 6_000)].concat(),
        );
    }

    #[tokio::test]
    async fn a_longer_crossfade_set_during_one_lets_it_finish_as_it_was() {
        let mut rig = mid_crossfade().await;

        rig.engine
            .set_crossfade(Duration::from_millis(3_000))
            .await
            .expect("set");

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(1, 6_000), 2_000),
        );
    }

    #[tokio::test]
    async fn turning_crossfade_off_during_one_lets_it_finish() {
        let mut rig = mid_crossfade().await;

        rig.engine.set_crossfade(Duration::ZERO).await.expect("set");

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(1, 6_000), 2_000),
        );
    }

    #[tokio::test]
    async fn without_crossfade_nothing_is_read_beyond_the_block_being_written() {
        let rig = rig(&[plan(8_000), plan(6_000)], 0).await;
        rig.start(BLOCK).await;

        // Proving that nothing happens needs a span of time in which it could have.
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert_eq!(rig.decoded[0].load(Ordering::SeqCst), BLOCK);
    }

    #[tokio::test]
    async fn a_pause_during_a_crossfade_holds_both_tracks() {
        let mut rig = mid_crossfade().await;

        rig.engine.pause().await.expect("pauses");
        rig.observer.release();
        // Proving that nothing happens needs a span of time in which it could have.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rig.now(), Some(("1".into(), Transport::Paused, 500)));
        rig.engine.resume().await.expect("resumes");

        assert_close(
            &rig.finish().await,
            &crossfaded(&whole(0, 8_000), &whole(1, 6_000), 2_000),
        );
    }

    #[tokio::test]
    async fn a_stop_during_a_crossfade_ends_both_tracks() {
        let mut rig = mid_crossfade().await;

        rig.engine.stop().await.expect("stops");

        assert_eq!(rig.now(), None);
        assert_eq!(
            rig.events_until("heard 1 500").await,
            ["took 1", "now 1", "heard 0 6500", "heard 1 500"]
        );
    }

    #[tokio::test]
    async fn a_skip_during_a_crossfade_ends_both_tracks() {
        let mut rig = mid_crossfade().await;

        rig.engine.play(track(2)).await.expect("it plays");
        rig.observer.release();
        rig.events_until("ended").await;

        assert_close(&rig.observer.played_since_flush(), &whole(2, 3_000));
    }

    #[tokio::test]
    async fn an_output_lost_during_a_crossfade_stops_both_and_names_the_new_track() {
        let mut rig = mid_crossfade().await;

        rig.observer.lose();

        assert_eq!(
            rig.events_until("lost 1 Some(500)").await,
            [
                "took 1",
                "now 1",
                "heard 0 6500",
                "heard 1 500",
                "lost 1 Some(500)"
            ]
        );
        assert_eq!(rig.now(), None);
    }

    #[tokio::test]
    async fn each_track_of_a_crossfade_has_its_own_replay_gain() {
        // -6.0206 dB and -12.0412 dB are a half and a quarter.
        let gained = |frames, db| Plan {
            replay_gain_db: Some(db),
            ..plan(frames)
        };
        let plans = [gained(8_000, -6.020_6), gained(6_000, -12.041_2)];
        let mut rig = rig(&plans, 2_000).await;
        rig.engine
            .set_replay_gain(ReplayGainMode::Track)
            .await
            .expect("set");
        rig.start(3_000).await;

        let scaled = |samples: Vec<f32>, by: f32| -> Vec<f32> {
            samples.into_iter().map(|sample| sample * by).collect()
        };
        assert_close(
            &rig.finish().await,
            &crossfaded(
                &scaled(whole(0, 8_000), 0.5),
                &scaled(whole(1, 6_000), 0.25),
                2_000,
            ),
        );
    }

    #[tokio::test]
    async fn a_change_of_volume_does_not_wait_for_what_is_held() {
        let mut rig = rig(&[plan(8_000), plan(6_000)], 2_000).await;
        rig.start(3_000).await;

        rig.engine
            .set_volume(Volume::from_linear(0.5).expect("in range"))
            .await
            .expect("set");
        let played = rig.finish().await;

        // All but what the output and the block being written already had.
        let reached = usize::try_from((CAPACITY + CHUNK) * 2).expect("small");
        let expected = crossfaded(&whole(0, 8_000), &whole(1, 6_000), 2_000);
        let quieter: Vec<f32> = expected[reached * 2..].iter().map(|s| s * 0.5).collect();
        assert_close(&played[reached * 2..], &quieter);
    }

    /// Two tracks of any length: the output is as long as both less the overlap, and each
    /// sample of the overlap is the weighted sum of theirs.
    async fn two_tracks(first: u64, second: u64, crossfade: u64) -> Result<(), TestCaseError> {
        let mut rig = rig(&[plan(first), plan(second)], crossfade).await;
        // What the engine reads of a held track: with no crossfade, only the block it is writing.
        let ahead = if crossfade == 0 {
            BLOCK
        } else {
            crossfade + CHUNK
        };
        rig.start(first.min(ahead)).await;

        let played = rig.finish().await;

        let longest = crossfade.min(second / 2);
        let overlap = (first + second) - played.len() as u64 / 2;
        // The first chunk may be mixed before the slot is filled, and is then out of reach.
        prop_assert!(overlap <= longest.min(first), "overlapped {overlap}");
        prop_assert!(
            overlap >= longest.min(first.saturating_sub(CHUNK)),
            "overlapped only {overlap}"
        );
        let expected = crossfaded(
            &whole(0, first),
            &whole(1, second),
            usize::try_from(overlap).expect("short"),
        );
        prop_assert_eq!(played.len(), expected.len());
        for (played, expected) in played.iter().zip(&expected) {
            prop_assert!(
                (played - expected).abs() <= 1.0e-4,
                "{played} is not {expected}"
            );
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn two_tracks_of_any_length_overlap_as_the_weighted_sum(
            // A shorter first track fits in the device whole, and is over before the slot is filled.
            first in CAPACITY + 1..12_000,
            second in 1_u64..12_000,
            crossfade in 0_u64..4_000,
        ) {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("the runtime builds")
                .block_on(two_tracks(first, second, crossfade))?;
        }
    }
}
