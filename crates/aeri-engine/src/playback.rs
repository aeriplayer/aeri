//! The playback thread: the one owner of playback state.

use std::collections::VecDeque;
use std::mem;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use aeri_audio::OutputSink;
use aeri_core::{PlaybackState, ReplayGainMode, SampleRate, StreamSpec, Track, Transport, Volume};
use aeri_decode::Decoder;
use aeri_dsp::{Chain, Control, MIX_CHAIN, Registry, TRACK_CHAIN, TrackStart};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};

use crate::fade::FadeIn;
use crate::{EngineError, EngineEvent, Opener};

/// Position is published at most this often; transitions are published at once.
const PUBLISH_EVERY: Duration = Duration::from_millis(100);
/// How long to wait before offering audio again to a full or draining output.
const BACKOFF: Duration = Duration::from_millis(5);
/// How long after the end of a fade the output is still watched: it takes a callback to see the
/// pause, and its count is that of whole buffers.
const AFTER_FADE: Duration = Duration::from_millis(100);
/// The longest to wait for the output to fall silent before closing it, which cuts it off.
const CLOSE_WITHIN: Duration = Duration::from_millis(250);

/// An error and its causes, innermost last: what a log line should say, since the file name
/// and the reason are in the sources, not in the top-level message.
fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

type Reply = oneshot::Sender<Result<(), EngineError>>;
/// Hands an event to the owner. Boxed so the engine need not know the owner's message type.
pub(crate) type Emit = Box<dyn FnMut(EngineEvent) + Send>;

/// A request to the playback thread, with the channel its answer goes back on.
#[derive(Debug)]
pub(crate) enum Command {
    Play {
        track: Arc<Track>,
        reply: Reply,
    },
    PlayFrom {
        track: Arc<Track>,
        at: Duration,
        reply: Reply,
    },
    SetNext {
        track: Option<Arc<Track>>,
        reply: Reply,
    },
    Pause(Reply),
    Resume(Reply),
    Stop(Reply),
    Seek {
        to: Duration,
        reply: Reply,
    },
    SetVolume {
        volume: Volume,
        reply: Reply,
    },
    SetReplayGain {
        mode: ReplayGainMode,
        reply: Reply,
    },
}

/// The sink, and how long it goes on playing after a pause or a flush, fading out.
pub(crate) struct Output {
    pub(crate) sink: Box<dyn OutputSink>,
    pub(crate) fade: Duration,
}

pub(crate) struct Playback {
    sink: Box<dyn OutputSink>,
    /// As in [`Output`].
    fade: Duration,
    commands: mpsc::Receiver<Command>,
    state: watch::Sender<PlaybackState>,
    events: Emit,
    open: Opener,
    /// What runs once over everything heard, after each track's own chain.
    mix: Chain,
    /// Kept here because every new track's chain is told it.
    replay_gain_mode: ReplayGainMode,
    /// The stream spec the sink is open for, and the spec it negotiated.
    opened: Option<(StreamSpec, StreamSpec)>,
    /// The track taken when the current one ends, already opened.
    next: Option<(Arc<Track>, Box<dyn Decoder>)>,
    active: Option<Active>,
    last_published: Instant,
}

/// The track being decoded, and those before it while they are still audible.
struct Active {
    track: Arc<Track>,
    decoder: Box<dyn Decoder>,
    /// What `decoder`'s audio runs through on its own, before the mix.
    chain: Chain,
    /// Where `track` starts in the sink's frame count.
    start: Segment,
    /// The tracks before `track`, oldest first, after gapless changes, each until the sink
    /// reaches the one after it. More than one only when a track is shorter than the output holds.
    previous: VecDeque<(Arc<Track>, Segment)>,
    /// Tracks taken from the slot, with the sink frame they start at, whose `NowPlaying` is due.
    announce: VecDeque<(u64, Arc<Track>)>,
    /// A track already announced by `TookNext` that a seek pulled back from a pending reopen.
    deferred: Option<(Arc<Track>, Box<dyn Decoder>)>,
    /// The decoded block being written, and how much of it the sink has taken.
    block: Vec<f32>,
    offset: usize,
    /// Frames the sink has accepted since it was opened or flushed.
    written: u64,
    pause: Pause,
    end: End,
    /// Under way after a seek or a start part-way, on into the next track if it gets that far.
    fade_in: Option<FadeIn>,
}

/// Whether the track is held, and whether the output may still be fading out.
#[derive(Clone, Copy)]
enum Pause {
    No,
    /// Paused, with audio still sounding until then.
    Fading(Instant),
    Silent,
}

/// What happens once the decoder is exhausted.
enum End {
    /// Still decoding.
    NotYet,
    /// Wait for the sink to drain, then stop.
    Stop,
    /// Wait for the sink to drain, then reopen it for the next track's spec.
    Reopen(Arc<Track>, Box<dyn Decoder>),
}

#[derive(Clone, Copy)]
struct Segment {
    frame: u64,
    position: Duration,
    rate: SampleRate,
    /// How much of the track was heard before `frame`, which a seek starts again from zero.
    heard: Duration,
    /// When the track's first audio reached the output.
    began: Option<SystemTime>,
}

impl Segment {
    fn new(frame: u64, position: Duration, rate: SampleRate) -> Self {
        Self {
            frame,
            position,
            rate,
            heard: Duration::ZERO,
            began: None,
        }
    }

    /// How much of the track had been heard once the output had played `played` frames.
    fn heard_by(&self, played: u64) -> Duration {
        self.heard + self.rate.duration_of(played.saturating_sub(self.frame))
    }

    /// Notes when the track began to be heard, the output having played `played` frames.
    fn hear(&mut self, played: u64) {
        if played > self.frame && self.began.is_none() {
            self.began = Some(SystemTime::now());
        }
    }
}

/// Says that `track` is no longer heard, the output having played `played` frames when it stopped
/// being. Nothing is said of a track none of which was heard.
fn let_go(events: &mut Emit, track: Arc<Track>, mut segment: Segment, played: u64) {
    segment.hear(played);
    if let Some(began) = segment.began {
        events(EngineEvent::Heard {
            track,
            heard: segment.heard_by(played),
            began,
        });
    }
}

impl Active {
    fn new(
        track: Arc<Track>,
        decoder: Box<dyn Decoder>,
        chain: Chain,
        position: Duration,
        announce: bool,
    ) -> Self {
        let rate = decoder.spec().sample_rate;
        let announce = if announce {
            VecDeque::from([(0, Arc::clone(&track))])
        } else {
            VecDeque::new()
        };
        Self {
            track,
            decoder,
            chain,
            start: Segment::new(0, position, rate),
            previous: VecDeque::new(),
            announce,
            deferred: None,
            block: Vec::new(),
            offset: 0,
            written: 0,
            pause: Pause::No,
            end: End::NotYet,
            fade_in: None,
        }
    }

    /// The frame at which the track after `previous[index]` starts.
    fn end_of_previous(&self, index: usize) -> u64 {
        self.previous
            .get(index + 1)
            .map_or(self.start.frame, |(_, next)| next.frame)
    }

    /// Lets go of each previous track the output has played to its end.
    fn let_previous_go(&mut self, events: &mut Emit, played: u64) {
        while !self.previous.is_empty() {
            let end = self.end_of_previous(0);
            if played < end {
                return;
            }
            if let Some((track, segment)) = self.previous.pop_front() {
                let_go(events, track, segment, end);
            }
        }
    }

    /// Lets go of every track that was being heard: nothing more of them will be.
    fn let_all_go(mut self, events: &mut Emit, played: u64) {
        self.let_previous_go(events, played);
        while let Some((track, segment)) = self.previous.pop_front() {
            let end = self
                .previous
                .front()
                .map_or(self.start.frame, |(_, next)| next.frame);
            let_go(events, track, segment, played.min(end));
        }
        let_go(events, self.track, self.start, played);
    }
}

impl Playback {
    pub(crate) fn new(
        Output { sink, fade }: Output,
        commands: mpsc::Receiver<Command>,
        state: watch::Sender<PlaybackState>,
        events: Emit,
        open: Opener,
    ) -> Self {
        Self {
            sink,
            fade,
            commands,
            state,
            events,
            open,
            mix: built_in(MIX_CHAIN),
            replay_gain_mode: ReplayGainMode::default(),
            opened: None,
            next: None,
            active: None,
            last_published: Instant::now(),
        }
    }

    /// Runs until every [`Engine`](crate::Engine) handle is gone.
    pub(crate) fn run(mut self) {
        loop {
            self.settle();
            let idle = self
                .active
                .as_ref()
                .is_none_or(|active| matches!(active.pause, Pause::Silent));
            let command = if idle {
                match self.commands.blocking_recv() {
                    Some(command) => Some(command),
                    None => break,
                }
            } else {
                match self.commands.try_recv() {
                    Ok(command) => Some(command),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => break,
                }
            };
            if let Some(command) = command {
                self.handle(command);
            } else {
                self.step();
                self.refresh();
            }
        }
        self.stop_hearing();
        self.flush();
        self.wait_for_silence();
        self.refresh();
    }

    /// Waits for a flushed output to fade out, so that closing it does not cut it off. Gives up
    /// after [`CLOSE_WITHIN`], and at once if the output is lost.
    fn wait_for_silence(&mut self) {
        if self.fade.is_zero() {
            return;
        }
        let deadline = Instant::now() + CLOSE_WITHIN;
        while !self.sink.is_drained()
            && deadline.checked_duration_since(Instant::now()).is_some()
            && self.sink.write(&[]).is_ok()
        {
            thread::sleep(BACKOFF);
        }
    }

    /// Once a pause's fade is over, publishes where it left off, after which the thread waits.
    fn settle(&mut self) {
        if let Some(active) = &mut self.active
            && let Pause::Fading(until) = active.pause
            && Instant::now() >= until
        {
            active.pause = Pause::Silent;
            self.publish(true);
        }
    }

    /// Drops what is playing, saying what of it was heard. Call it before anything discards
    /// the output's count. Whether anything was playing.
    fn stop_hearing(&mut self) -> bool {
        let played = self.sink.frames_played();
        let Some(active) = self.active.take() else {
            return false;
        };
        active.let_all_go(&mut self.events, played);
        true
    }

    /// Discards what the output holds and what the mix chain remembers. A track's own chain
    /// goes with the track, or is reset by the seek that keeps it.
    fn flush(&mut self) {
        self.sink.flush();
        self.mix.reset();
    }

    fn handle(&mut self, command: Command) {
        let (reply, result) = match command {
            Command::Play { track, reply } => (reply, self.play(track)),
            Command::PlayFrom { track, at, reply } => (reply, self.play_from(track, at)),
            Command::SetNext { track, reply } => {
                self.set_next(track);
                (reply, Ok(()))
            }
            Command::Pause(reply) => {
                self.set_paused(true);
                (reply, Ok(()))
            }
            Command::Resume(reply) => {
                self.set_paused(false);
                (reply, Ok(()))
            }
            Command::Stop(reply) => {
                if self.stop_hearing() {
                    self.flush();
                    self.sink.set_paused(false);
                }
                (reply, Ok(()))
            }
            Command::Seek { to, reply } => (reply, self.seek(to)),
            Command::SetVolume { volume, reply } => {
                self.mix.control(&Control::Volume(volume));
                (reply, Ok(()))
            }
            Command::SetReplayGain { mode, reply } => {
                self.replay_gain_mode = mode;
                if let Some(active) = &mut self.active {
                    active.chain.control(&Control::ReplayGain(mode));
                }
                (reply, Ok(()))
            }
        };
        self.refresh();
        if reply.send(result).is_err() {
            tracing::debug!("a caller stopped waiting for its reply");
        }
    }

    /// Fills or clears the slot. A file that cannot be opened is reported at once and leaves the
    /// slot empty, so the current track plays on and the owner can offer another.
    fn set_next(&mut self, track: Option<Arc<Track>>) {
        self.next = track.and_then(|track| match (self.open)(&track.source) {
            Ok(decoder) => Some((track, decoder)),
            Err(error) => {
                tracing::warn!(
                    file = %track.source,
                    reason = %chain(&error),
                    "the next track cannot be opened"
                );
                (self.events)(EngineEvent::Failed(track));
                None
            }
        });
    }

    fn play(&mut self, track: Arc<Track>) -> Result<(), EngineError> {
        let decoder = (self.open)(&track.source)?;
        self.next = None;
        self.start(track, decoder, false, Duration::ZERO)
    }

    /// As [`play`](Self::play), starting where the decoder can land at or before `at`. A track
    /// that cannot seek there starts at the beginning.
    fn play_from(&mut self, track: Arc<Track>, at: Duration) -> Result<(), EngineError> {
        let mut decoder = (self.open)(&track.source)?;
        let from = match decoder.seek(at) {
            Ok(landed) => landed,
            Err(error) => {
                tracing::warn!(%error, ?at, file = %track.source, "cannot start there; starting at the beginning");
                decoder = (self.open)(&track.source)?;
                Duration::ZERO
            }
        };
        self.next = None;
        self.start(track, decoder, false, from)
    }

    /// Makes `track` current, reusing the open output when the spec allows.
    fn start(
        &mut self,
        track: Arc<Track>,
        decoder: Box<dyn Decoder>,
        announce: bool,
        from: Duration,
    ) -> Result<(), EngineError> {
        let spec = decoder.spec();
        self.stop_hearing();
        // An output whose device went away unused is opened again: only `write` says so.
        if self.opened.is_some_and(|(open, _)| open == spec) && self.sink.write(&[]).is_ok() {
            self.sink.flush();
        } else {
            if !self.sink.is_drained() {
                self.sink.flush();
                self.wait_for_silence();
            }
            self.opened = None;
            let negotiated = self.sink.configure(spec)?;
            if negotiated != spec {
                tracing::warn!(
                    ?spec,
                    ?negotiated,
                    "the output differs from the stream and nothing converts it yet"
                );
            }
            self.opened = Some((spec, negotiated));
        }
        let start = TrackStart::new(spec, decoder.replay_gain());
        self.mix.reset();
        self.mix.start_track(&start);
        self.sink.set_paused(false);
        let chain = track_chain(self.replay_gain_mode, &start);
        let mut active = Active::new(track, decoder, chain, from, announce);
        if !from.is_zero() {
            active.fade_in = FadeIn::new(self.fade, spec.sample_rate);
        }
        self.active = Some(active);
        Ok(())
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(active) = &mut self.active
            && matches!(active.pause, Pause::No) == paused
        {
            active.pause = match (paused, self.fade.is_zero()) {
                (false, _) => Pause::No,
                (true, true) => Pause::Silent,
                (true, false) => Pause::Fading(Instant::now() + watched_for(self.fade)),
            };
            self.sink.set_paused(paused);
        }
    }

    fn seek(&mut self, to: Duration) -> Result<(), EngineError> {
        let active = self.active.as_mut().ok_or(EngineError::NotPlaying)?;
        let landed = active.decoder.seek(to)?;
        // What the flush discards is not heard, and the tracks before this one end with it.
        let played = self.sink.frames_played();
        active.let_previous_go(&mut self.events, played);
        while let Some((track, segment)) = active.previous.pop_front() {
            let_go(&mut self.events, track, segment, played);
        }
        self.sink.flush();
        active.chain.reset();
        self.mix.reset();
        active.start.hear(played);
        active.start = Segment {
            heard: active.start.heard_by(played),
            frame: 0,
            position: landed,
            ..active.start
        };
        active.block.clear();
        active.offset = 0;
        active.written = 0;
        active.fade_in = FadeIn::new(self.fade, active.start.rate);
        for (frame, _) in &mut active.announce {
            *frame = 0;
        }
        if let End::Reopen(next, decoder) = mem::replace(&mut active.end, End::NotYet) {
            active.deferred = Some((next, decoder));
        }
        Ok(())
    }

    /// Does one unit of playback work: decode a block, offer audio, or wait for a drain.
    fn step(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        if !matches!(active.end, End::NotYet) {
            return self.drain();
        }

        if active.offset >= active.block.len() {
            match active.decoder.next_block() {
                Ok(Some(block)) => {
                    active.block.clear();
                    active.block.extend_from_slice(block);
                    active.offset = 0;
                    let channels = active.decoder.spec().channels;
                    active.chain.process(&mut active.block, channels);
                    self.mix.process(&mut active.block, channels);
                    if let Some(fade_in) = &mut active.fade_in {
                        fade_in.apply(&mut active.block, usize::from(channels.get()));
                    }
                }
                Ok(None) => return self.end_of_track(),
                Err(error) => {
                    tracing::error!(
                        file = %active.track.source,
                        reason = %chain(&error),
                        "decoding failed; skipping the rest of the track"
                    );
                    (self.events)(EngineEvent::Failed(Arc::clone(&active.track)));
                    return self.end_of_track();
                }
            }
        }

        let channels = usize::from(active.decoder.spec().channels.get());
        let rest = active.block.get(active.offset..).unwrap_or_default();
        // Read first: a sink may discard its count along with its device.
        let played = self.sink.frames_played();
        match self.sink.write(rest) {
            Ok(0) => thread::sleep(BACKOFF),
            Ok(frames) => {
                active.offset += frames * channels;
                active.written += frames as u64;
            }
            Err(error) => {
                if let Some((track, at)) = self.heard(played) {
                    if let Some(active) = self.active.take() {
                        active.let_all_go(&mut self.events, played);
                    }
                    self.output_failed(track, Some(at), &error);
                }
            }
        }
    }

    /// The track being heard once the sink has played `played` frames, and how far into it.
    fn heard(&self, played: u64) -> Option<(Arc<Track>, Duration)> {
        match self.snapshot(played) {
            PlaybackState::Active {
                track, position, ..
            } => Some((track, position)),
            _ => None,
        }
    }

    /// Stops because the output cannot be used; `track` and `at` are what the event says to
    /// continue with. The state says stopped before the event does, as for
    /// [`ended`](Self::ended).
    fn output_failed(
        &mut self,
        track: Arc<Track>,
        at: Option<Duration>,
        error: &(dyn std::error::Error + 'static),
    ) {
        tracing::error!(reason = %chain(error), "the audio output failed; stopping");
        self.active = None;
        self.next = None;
        self.opened = None;
        self.refresh();
        (self.events)(EngineEvent::OutputFailed { track, at });
    }

    /// The current decoder is exhausted: take the next slot.
    fn end_of_track(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        let taken = match active.deferred.take() {
            Some(taken) => Some(taken),
            None => self.next.take().inspect(|(track, _)| {
                (self.events)(EngineEvent::TookNext(Arc::clone(track)));
            }),
        };
        let Some((next, decoder)) = taken else {
            active.end = End::Stop;
            return;
        };
        if decoder.spec() == active.decoder.spec() {
            let next_start = TrackStart::new(decoder.spec(), decoder.replay_gain());
            active.chain = track_chain(self.replay_gain_mode, &next_start);
            self.mix.start_track(&next_start);
            let start = Segment::new(active.written, Duration::ZERO, decoder.spec().sample_rate);
            active
                .announce
                .push_back((active.written, Arc::clone(&next)));
            let finished = mem::replace(&mut active.track, next);
            active
                .previous
                .push_back((finished, mem::replace(&mut active.start, start)));
            active.decoder = decoder;
            active.block.clear();
            active.offset = 0;
        } else {
            active.end = End::Reopen(next, decoder);
        }
    }

    /// Playback stopped on its own. The state says so before the event does, so an owner
    /// that checks the state on receiving it never sees `Active`.
    fn ended(&mut self) {
        self.refresh();
        (self.events)(EngineEvent::Ended);
    }

    /// Waits for the output to play out what it holds, then stops or reopens it.
    fn drain(&mut self) {
        // A lost device may never drain, or look drained: only `write` says that it is lost.
        let played = self.sink.frames_played();
        if let Err(error) = self.sink.write(&[]) {
            return self.lost_while_draining(played, &error);
        }
        // While paused the track is held, even if the fade played the last of it.
        let paused = self
            .active
            .as_ref()
            .is_some_and(|active| !matches!(active.pause, Pause::No));
        if paused || !self.sink.is_drained() {
            thread::sleep(BACKOFF);
            return;
        }
        self.announce(None);
        let Some(mut active) = self.active.take() else {
            return;
        };
        let written = active.written;
        let end = mem::replace(&mut active.end, End::NotYet);
        // Drained: everything written was heard.
        active.let_all_go(&mut self.events, written);
        match end {
            End::Reopen(track, decoder) => {
                if let Err(error) = self.start(Arc::clone(&track), decoder, true, Duration::ZERO) {
                    self.output_failed(track, Some(Duration::ZERO), &error);
                }
            }
            End::Stop | End::NotYet => self.ended(),
        }
    }

    /// The output was lost with all the audio written to it, `played` frames of it heard.
    fn lost_while_draining(&mut self, played: u64, error: &(dyn std::error::Error + 'static)) {
        let heard = self.heard(played);
        let Some(mut active) = self.active.take() else {
            return;
        };
        let resume = if played < active.written {
            heard.map(|(track, at)| (track, Some(at)))
        } else if let End::Reopen(next, _) = mem::replace(&mut active.end, End::NotYet) {
            Some((next, Some(Duration::ZERO)))
        } else {
            Some((Arc::clone(&active.track), None))
        };
        active.let_all_go(&mut self.events, played);
        if let Some((track, at)) = resume {
            self.output_failed(track, at, error);
        }
    }

    /// Emits `NowPlaying` for each taken track whose first frame the output has reached
    /// (`played`), or for all of them when `played` is `None`.
    fn announce(&mut self, played: Option<u64>) {
        let Some(active) = &mut self.active else {
            return;
        };
        while let Some((frame, _)) = active.announce.front()
            && played.is_none_or(|played| *frame <= played)
            && let Some((_, track)) = active.announce.pop_front()
        {
            (self.events)(EngineEvent::NowPlaying(track));
        }
    }

    /// Publishes the state: at once if anything but the position changed, otherwise at
    /// most every [`PUBLISH_EVERY`].
    fn refresh(&mut self) {
        let due = position_due(self.last_published.elapsed());
        self.publish(due);
    }

    /// As [`refresh`](Self::refresh), publishing a position that has changed if it is `due`.
    fn publish(&mut self, due: bool) {
        let played = self.sink.frames_played();
        if let Some(active) = &mut self.active {
            active.let_previous_go(&mut self.events, played);
            for (_, segment) in &mut active.previous {
                segment.hear(played);
            }
            active.start.hear(played);
        }
        self.announce(Some(played));
        let snapshot = self.snapshot(played);
        let published = self.state.send_if_modified(|current| {
            let publish = should_publish(current, &snapshot, due);
            if publish {
                *current = snapshot;
            }
            publish
        });
        if published {
            self.last_published = Instant::now();
        }
    }

    fn snapshot(&self, played: u64) -> PlaybackState {
        let Some(active) = &self.active else {
            return PlaybackState::Stopped;
        };
        let (track, segment) = active
            .previous
            .iter()
            .enumerate()
            .find(|&(index, _)| played < active.end_of_previous(index))
            .map_or((&active.track, active.start), |(_, (track, segment))| {
                (track, *segment)
            });
        let transport = if !matches!(active.pause, Pause::No) {
            Transport::Paused
        } else if played > segment.frame {
            Transport::Playing
        } else {
            Transport::Buffering
        };
        PlaybackState::Active {
            track: Arc::clone(track),
            transport,
            position: segment.position
                + segment
                    .rate
                    .duration_of(played.saturating_sub(segment.frame)),
            output: self.opened.map(|(_, negotiated)| negotiated),
        }
    }
}

/// A chain of this crate's nodes, named by `ids`.
fn built_in(ids: &[&str]) -> Chain {
    Registry::builtin()
        .build(ids)
        .expect("the default chains name only built-in nodes")
}

/// A new track's own chain, set to `mode` before it starts, so that nothing ramps.
fn track_chain(mode: ReplayGainMode, start: &TrackStart) -> Chain {
    let mut chain = built_in(TRACK_CHAIN);
    chain.control(&Control::ReplayGain(mode));
    chain.start_track(start);
    chain
}

/// How long after a pause the output is still watched, its fade lasting `fade`.
fn watched_for(fade: Duration) -> Duration {
    fade + AFTER_FADE
}

/// Whether a position-only change may be published, `since_last` after the last publish.
fn position_due(since_last: Duration) -> bool {
    since_last >= PUBLISH_EVERY
}

/// Whether `next` replaces `current`: at once when anything but the position differs,
/// and for the position only when an update is `due`.
fn should_publish(current: &PlaybackState, next: &PlaybackState, due: bool) -> bool {
    !same_but_for_position(current, next) || (due && current != next)
}

fn same_but_for_position(a: &PlaybackState, b: &PlaybackState) -> bool {
    match (a, b) {
        (PlaybackState::Stopped, PlaybackState::Stopped) => true,
        (
            PlaybackState::Active {
                track: track_a,
                transport: transport_a,
                output: output_a,
                ..
            },
            PlaybackState::Active {
                track: track_b,
                transport: transport_b,
                output: output_b,
                ..
            },
        ) => Arc::ptr_eq(track_a, track_b) && transport_a == transport_b && output_a == output_b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use aeri_core::{Channels, Source};

    use super::*;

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

    fn track() -> Arc<Track> {
        Arc::new(Track::new(Source::File("a.flac".into())))
    }

    /// A device plays on between two reads of its count, so a count can be past the next
    /// track's first frame before the previous one has been let go.
    #[test]
    fn a_count_at_the_next_tracks_first_frame_means_the_next_track_is_heard() {
        let open: Opener = Box::new(aeri_decode::fake_open);
        let (_commands, inbox) = mpsc::channel(1);
        let mut playback = Playback::new(
            Output {
                sink: Box::new(aeri_audio::FakeSink::new(std::num::NonZeroUsize::MIN)),
                fade: Duration::ZERO,
            },
            inbox,
            watch::channel(PlaybackState::Stopped).0,
            Box::new(|_| {}),
            open,
        );
        let fixture = || Arc::new(Track::new(Source::File("sine.flac".into())));
        let (first, second) = (fixture(), fixture());
        let decoder = (playback.open)(&second.source).expect("the fixture opens");
        let mut active = Active::new(
            Arc::clone(&second),
            decoder,
            Chain::new(),
            Duration::ZERO,
            false,
        );
        active
            .previous
            .push_back((Arc::clone(&first), active.start));
        active.start.frame = 44_100;
        playback.active = Some(active);
        let heard = |played| {
            let (track, at) = playback.heard(played).expect("something is heard");
            (Arc::ptr_eq(&track, &first), at)
        };

        assert_eq!(heard(22_050), (true, Duration::from_millis(500)));
        assert_eq!(heard(44_100), (false, Duration::ZERO));
    }

    fn active(track: &Arc<Track>, transport: Transport, millis: u64) -> PlaybackState {
        PlaybackState::Active {
            track: Arc::clone(track),
            transport,
            position: Duration::from_millis(millis),
            output: None,
        }
    }

    #[test]
    fn a_pause_is_watched_until_its_fade_is_over_and_a_little_after() {
        assert_eq!(
            watched_for(Duration::from_millis(40)),
            Duration::from_millis(140)
        );
    }

    #[test]
    fn position_updates_are_due_ten_times_a_second() {
        assert!(!position_due(Duration::from_millis(99)));
        assert!(position_due(Duration::from_millis(100)));
    }

    #[test]
    fn a_position_change_waits_until_an_update_is_due() {
        let track = track();
        let current = active(&track, Transport::Playing, 0);
        let later = active(&track, Transport::Playing, 50);

        assert!(!should_publish(&current, &later, false));
        assert!(should_publish(&current, &later, true));
        assert!(!should_publish(&current, &current, true));
    }

    #[test]
    fn anything_but_the_position_is_published_at_once() {
        let track = track();
        let current = active(&track, Transport::Playing, 0);

        assert!(should_publish(
            &current,
            &active(&track, Transport::Paused, 0),
            false
        ));
        assert!(should_publish(
            &current,
            &active(&self::track(), Transport::Playing, 0),
            false
        ));
        assert!(should_publish(&current, &PlaybackState::Stopped, false));
        assert!(should_publish(&PlaybackState::Stopped, &current, false));
        assert!(!should_publish(
            &PlaybackState::Stopped,
            &PlaybackState::Stopped,
            true
        ));

        let stereo = StreamSpec {
            sample_rate: SampleRate::new(44_100).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        };
        let with_output = PlaybackState::Active {
            track: Arc::clone(&track),
            transport: Transport::Playing,
            position: Duration::ZERO,
            output: Some(stereo),
        };
        assert!(should_publish(&current, &with_output, false));
    }
}
