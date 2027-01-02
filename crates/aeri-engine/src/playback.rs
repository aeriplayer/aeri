//! The playback thread: the one owner of playback state.

use std::collections::VecDeque;
use std::future::{self, Future as _};
use std::mem;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use aeri_audio::{Device, DeviceWatch, Devices, FadeLength, OutputSink, SinkError};
use aeri_core::{PlaybackState, ReplayGainMode, SampleRate, StreamSpec, Track, Transport, Volume};
use aeri_decode::{DecodeError, Decoder};
use aeri_dsp::{Chain, Control, MIX_CHAIN, Registry, TRACK_CHAIN, TrackStart};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};

use crate::crossfade::Crossfade;
use crate::fade::FadeIn;
use crate::wait::block_on_until;
use crate::{EngineError, EngineEvent, Next, Opener, Transition};

/// Position is published at most this often; transitions are published at once.
const PUBLISH_EVERY: Duration = Duration::from_millis(100);
/// How long to wait before offering audio again to a full or draining output.
const BACKOFF: Duration = Duration::from_millis(5);
/// How long after the end of a fade the output is still watched: it takes a callback to see the
/// pause, and its count is that of whole buffers.
const AFTER_FADE: Duration = Duration::from_millis(100);
/// The longest to wait for the output to fall silent before closing it, which cuts it off.
const CLOSE_WITHIN: Duration = Duration::from_millis(250);
/// The most frames mixed at once: what has been mixed is out of reach of a change of the
/// slot, of volume or of `ReplayGain`.
const CHUNK: usize = 1_024;
/// The frames read for each chunk written while a store fills: more than a chunk, or it never
/// would, and few, or commands would wait.
const READ_PER_CHUNK: usize = 2 * CHUNK;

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
        next: Option<Next>,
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
    SetCrossfade {
        length: Duration,
        reply: Reply,
    },
    SetFade {
        length: Duration,
        reply: Reply,
    },
    SetDevice {
        chosen: Option<Device>,
        reply: Reply,
    },
    Devices(oneshot::Sender<Result<watch::Receiver<Devices>, EngineError>>),
}

/// The slot's track, opened.
struct Slot {
    track: Arc<Track>,
    transition: Transition,
    decoder: Box<dyn Decoder>,
}

/// The sink, the devices it can be told to open, and how long it goes on playing after a pause
/// or a flush, fading out.
pub(crate) struct Output {
    pub(crate) sink: Box<dyn OutputSink>,
    pub(crate) devices: DeviceWatch,
    pub(crate) fade: FadeLength,
}

/// The latest values the thread publishes.
pub(crate) struct Published {
    pub(crate) state: watch::Sender<PlaybackState>,
    /// The device the output is open on.
    pub(crate) device_in_use: watch::Sender<Option<Device>>,
}

/// What the thread was waiting for.
enum Woken {
    Command(Option<Command>),
    /// A new list of the devices, or `false` for no more lists.
    Devices(bool),
    /// The time to move the output.
    Due,
}

/// Where the device the output is open on stands among the connected ones.
#[derive(Debug, PartialEq, Eq)]
enum Standing<'a> {
    /// It is the one to play through, or there is no other.
    Right,
    /// This one is to be played through instead.
    Elsewhere(&'a Device),
    /// It is not connected.
    Gone,
}

fn standing<'a>(open: &Device, chosen: Option<&Device>, devices: &'a Devices) -> Standing<'a> {
    if !devices
        .connected()
        .iter()
        .any(|device| device.id == open.id)
    {
        return Standing::Gone;
    }
    match devices.pick(chosen) {
        Some(right) if right.id != open.id => Standing::Elsewhere(right),
        _ => Standing::Right,
    }
}

/// Says that `chosen` is not among `devices`, if it is not.
fn warn_if_missing(chosen: Option<&Device>, devices: &Devices) {
    if let Some(chosen) = chosen.filter(|chosen| devices.find(chosen).is_none()) {
        tracing::warn!(
            id = chosen.id.as_str(),
            name = %chosen.name,
            "the chosen output device is not connected; playing through the system default"
        );
    }
}

/// What the sink is open for.
struct OpenOutput {
    device: Device,
    /// The stream spec asked for, and the spec negotiated.
    spec: StreamSpec,
    negotiated: StreamSpec,
}

pub(crate) struct Playback {
    sink: Box<dyn OutputSink>,
    devices: DeviceWatch,
    /// The device the user has chosen, which is played through while it is connected.
    chosen: Option<Device>,
    /// The lists of the devices, from the first output opened on.
    watched: Option<watch::Receiver<Devices>>,
    /// When the output is to be moved, if it is still on the wrong device by then.
    move_due: Option<Instant>,
    /// The device of `opened`, published.
    device_in_use: watch::Sender<Option<Device>>,
    /// As in [`Output`]. The sink's callback reads it too.
    fade: FadeLength,
    commands: mpsc::Receiver<Command>,
    state: watch::Sender<PlaybackState>,
    events: Emit,
    open: Opener,
    /// What runs once over everything heard, after each track's own chain.
    mix: Chain,
    /// Kept here because every new track's chain is told it.
    replay_gain_mode: ReplayGainMode,
    /// How long a track that ends by itself overlaps the next; zero is gapless.
    crossfade: Duration,
    opened: Option<OpenOutput>,
    /// The track taken when the current one ends, already opened.
    next: Option<Slot>,
    active: Option<Active>,
    last_published: Instant,
}

/// The track being decoded, and those before it while they are still audible.
struct Active {
    track: Arc<Track>,
    deck: Deck,
    /// The track crossfading out of the mix, until its audio has all been written.
    outgoing: Option<Outgoing>,
    /// Where `track` starts in the sink's frame count.
    start: Segment,
    /// The tracks before `track`, oldest first, after changes without a flush, each until the
    /// sink has played the last of it. More than one only when a track is shorter than the
    /// output holds.
    previous: VecDeque<Previous>,
    /// Tracks taken from the slot, with the sink frame they start at, whose `NowPlaying` is due.
    announce: VecDeque<(u64, Arc<Track>)>,
    /// The mixed block being written, and how much of it the sink has taken.
    block: Vec<f32>,
    offset: usize,
    /// Frames the sink has accepted since it was opened or flushed.
    written: u64,
    pause: Pause,
    end: End,
    /// Under way after a seek or a start part-way, on into the next track if it gets that far.
    fade_in: Option<FadeIn>,
}

/// A track's decoder, what it has decoded that has not been mixed yet, and the chain that
/// audio runs through on the way there.
struct Deck {
    decoder: Box<dyn Decoder>,
    chain: Chain,
    /// As decoded, so that a change to the chain is heard no later for being held back.
    store: VecDeque<f32>,
    /// Whether the decoder has given its last block, having reached the end or failed.
    done: bool,
}

/// The end of a track crossfading out: all of it that is left, and its chain.
struct Outgoing {
    chain: Chain,
    store: VecDeque<f32>,
    fade: Crossfade,
    /// Room for the other track's side of each block mixed.
    incoming: Vec<f32>,
}

/// A track decoding has moved on from while the output has not played the last of it.
struct Previous {
    track: Arc<Track>,
    segment: Segment,
    /// The sink frame after its last, which is past the next track's first after a crossfade.
    end: u64,
    /// Kept, with how the next track came in, for a seek made before that one is heard.
    decoder: Box<dyn Decoder>,
    next_transition: Transition,
}

impl Deck {
    fn new(decoder: Box<dyn Decoder>, chain: Chain) -> Self {
        Self {
            decoder,
            chain,
            store: VecDeque::new(),
            done: false,
        }
    }

    fn channels(&self) -> usize {
        usize::from(self.decoder.spec().channels.get())
    }

    /// The frames held.
    fn stored(&self) -> usize {
        self.store.len() / self.channels()
    }

    /// Decodes until `frames` are held or there is no more, reading `most` frames or a block
    /// past that. Whether anything was read or found out. An error ends the track with what
    /// was read, and is returned once.
    fn fill(&mut self, frames: usize, most: usize) -> Result<bool, DecodeError> {
        let frames = frames.min(self.stored().saturating_add(most));
        let mut read = false;
        while !self.done && self.stored() < frames {
            match self.decoder.next_block() {
                Ok(Some(block)) => self.store.extend(block),
                Ok(None) => self.done = true,
                Err(error) => {
                    self.done = true;
                    return Err(error);
                }
            }
            read = true;
        }
        Ok(read)
    }

    /// Forgets what was held and decoded, after a seek.
    fn rewound(&mut self) {
        self.store.clear();
        self.done = false;
        self.chain.reset();
    }
}

/// Moves up to `frames` frames of `channels` samples from the front of `store` into `block`,
/// replacing what it held.
fn take(store: &mut VecDeque<f32>, frames: usize, channels: usize, block: &mut Vec<f32>) {
    let samples = frames.saturating_mul(channels).min(store.len());
    block.clear();
    block.extend(store.drain(..samples));
}

/// The frames that last `length` at `rate`.
fn frames_in(length: Duration, rate: SampleRate) -> usize {
    let frames = length.as_micros() * u128::from(rate.get()) / 1_000_000;
    usize::try_from(frames).unwrap_or(usize::MAX)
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
    Reopen(Slot),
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
    /// The sink frame from which the track is silent, when it ran out while the one before it
    /// was still fading out.
    silent_from: Option<u64>,
}

impl Segment {
    fn new(frame: u64, position: Duration, rate: SampleRate) -> Self {
        Self {
            frame,
            position,
            rate,
            heard: Duration::ZERO,
            began: None,
            silent_from: None,
        }
    }

    /// How much of the track had been heard once the output had played `played` frames.
    fn heard_by(&self, played: u64) -> Duration {
        let played = self.silent_from.map_or(played, |end| played.min(end));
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
    fn new(track: Arc<Track>, deck: Deck, position: Duration, announce: bool) -> Self {
        let rate = deck.decoder.spec().sample_rate;
        let announce = if announce {
            VecDeque::from([(0, Arc::clone(&track))])
        } else {
            VecDeque::new()
        };
        Self {
            track,
            deck,
            outgoing: None,
            start: Segment::new(0, position, rate),
            previous: VecDeque::new(),
            announce,
            block: Vec::new(),
            offset: 0,
            written: 0,
            pause: Pause::No,
            end: End::NotYet,
            fade_in: None,
        }
    }

    /// The frame at which the track after `previous[index]` starts, from which that one is
    /// the track playing.
    fn end_of_previous(&self, index: usize) -> u64 {
        self.previous
            .get(index + 1)
            .map_or(self.start.frame, |next| next.segment.frame)
    }

    /// Lets go of each previous track the output has played to its end.
    fn let_previous_go(&mut self, events: &mut Emit, played: u64) {
        while self
            .previous
            .front()
            .is_some_and(|previous| played >= previous.end)
        {
            if let Some(Previous {
                track,
                segment,
                end,
                ..
            }) = self.previous.pop_front()
            {
                let_go(events, track, segment, end);
            }
        }
    }

    /// Lets go of every previous track: nothing more of them will be heard.
    fn drop_previous(&mut self, events: &mut Emit, played: u64) {
        for Previous {
            track,
            segment,
            end,
            ..
        } in self.previous.drain(..)
        {
            let_go(events, track, segment, played.min(end));
        }
    }

    /// Lets go of every track that was being heard: nothing more of them will be.
    fn let_all_go(mut self, events: &mut Emit, played: u64) {
        self.drop_previous(events, played);
        let_go(events, self.track, self.start, played);
    }

    /// Makes `next` the track playing from the next frame written. The last `overlap` frames
    /// of the one before, all that is left of it, are mixed into its first; none is a gapless
    /// change.
    fn follow(&mut self, next: Slot, chain: Chain) {
        let Slot {
            track: next,
            transition,
            decoder,
        } = next;
        let deck = Deck::new(decoder, chain);
        let overlap = self.deck.stored() as u64;
        let finished = mem::replace(&mut self.deck, deck);
        self.outgoing = Crossfade::new(overlap).map(|fade| Outgoing {
            chain: finished.chain,
            store: finished.store,
            fade,
            incoming: Vec::new(),
        });
        let start = Segment::new(
            self.written,
            Duration::ZERO,
            self.deck.decoder.spec().sample_rate,
        );
        self.announce.push_back((self.written, Arc::clone(&next)));
        self.previous.push_back(Previous {
            track: mem::replace(&mut self.track, next),
            segment: mem::replace(&mut self.start, start),
            end: self.written + overlap,
            decoder: finished.decoder,
            next_transition: transition,
        });
    }

    /// The index in `previous` of the track heard once the sink has played `played` frames;
    /// `None` when it is `track`.
    fn heard_previous(&self, played: u64) -> Option<usize> {
        (0..self.previous.len()).find(|&index| played < self.end_of_previous(index))
    }

    /// Makes `previous[index]`, the track heard, the one decoded again. The tracks after it,
    /// none of them heard yet, are dropped: returns the first of them, which follows it, and
    /// how it comes in.
    fn take_back(&mut self, index: usize, track_chain: Chain) -> Option<(Arc<Track>, Transition)> {
        let mut unheard = self.previous.split_off(index);
        let heard = unheard.pop_front()?;
        let current = mem::replace(&mut self.track, heard.track);
        let following = unheard
            .pop_front()
            .map_or(current, |previous| previous.track);
        self.end = End::NotYet;
        self.deck = Deck::new(heard.decoder, track_chain);
        self.start = heard.segment;
        // The output plays on while the seek is made, and nothing past the end is this track's.
        self.start.silent_from = Some(
            self.start
                .silent_from
                .map_or(heard.end, |frame| frame.min(heard.end)),
        );
        // Only the tracks up to the one heard are still to be announced.
        let heard_from = self.start.frame;
        self.announce.retain(|(frame, _)| *frame <= heard_from);
        Some((following, heard.next_transition))
    }
}

impl Playback {
    pub(crate) fn new(
        Output {
            sink,
            devices,
            fade,
        }: Output,
        commands: mpsc::Receiver<Command>,
        Published {
            state,
            device_in_use,
        }: Published,
        events: Emit,
        open: Opener,
    ) -> Self {
        Self {
            sink,
            devices,
            chosen: None,
            watched: None,
            move_due: None,
            device_in_use,
            fade,
            commands,
            state,
            events,
            open,
            mix: built_in(MIX_CHAIN),
            replay_gain_mode: ReplayGainMode::default(),
            crossfade: Duration::ZERO,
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
                match self.wait() {
                    Woken::Command(Some(command)) => Some(command),
                    Woken::Command(None) => break,
                    Woken::Devices(true) => {
                        self.weigh_after_the_wait();
                        None
                    }
                    Woken::Devices(false) => {
                        self.watched = None;
                        None
                    }
                    Woken::Due => None,
                }
            } else {
                match self.commands.try_recv() {
                    Ok(command) => Some(command),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => break,
                }
            };
            // Before the command, which was sent after any list that is there now.
            self.follow();
            if let Some(command) = command {
                self.handle(command);
            } else if !idle {
                self.step();
                self.refresh();
            }
        }
        self.stop_hearing();
        self.flush();
        self.wait_for_silence();
        self.refresh();
    }

    /// Sleeps until there is a command, a new list of the devices, or a move to make.
    fn wait(&mut self) -> Woken {
        let due = self.move_due.filter(|_| !self.change_on_its_way());
        let mut command = pin!(self.commands.recv());
        let watched = &mut self.watched;
        let mut list = pin!(async move {
            match watched {
                Some(list) => list.changed().await.is_ok(),
                None => future::pending().await,
            }
        });
        block_on_until(due, |context| {
            if let Poll::Ready(command) = command.as_mut().poll(context) {
                return Poll::Ready(Woken::Command(command));
            }
            list.as_mut().poll(context).map(Woken::Devices)
        })
        .unwrap_or(Woken::Due)
    }

    /// Looks at a list of the devices not seen yet, and moves the output when that is due.
    fn follow(&mut self) {
        if self
            .watched
            .as_ref()
            .is_some_and(|list| list.has_changed().unwrap_or(false))
        {
            self.weigh_after_the_wait();
        }
        if self.move_due.is_some_and(|due| Instant::now() >= due) {
            self.move_output();
        }
    }

    /// Weighs a change the user did not make in aeri.
    fn weigh_after_the_wait(&mut self) {
        let wait = self.devices.follow_after();
        self.weigh(wait);
    }

    /// The latest list of the devices, left for [`follow`](Self::follow) to see if it has not:
    /// a loss in it must not go unnoticed.
    fn latest(&self) -> Option<Devices> {
        self.watched.as_ref().map(|list| list.borrow().clone())
    }

    /// Stops at once if the device the output is open on has gone, and sets the output to be
    /// moved after `wait` if another is now the one to play through.
    fn weigh(&mut self, wait: Duration) {
        self.move_due = None;
        let Some(list) = &mut self.watched else {
            return;
        };
        let devices = list.borrow_and_update().clone();
        let Some(open) = &self.opened else {
            return;
        };
        match standing(&open.device, self.chosen.as_ref(), &devices) {
            Standing::Right => {}
            Standing::Elsewhere(_) => self.move_due = Some(Instant::now() + wait),
            Standing::Gone => self.device_gone(),
        }
    }

    /// The list says that the device the output is open on has gone, which the sink may not
    /// have noticed.
    fn device_gone(&mut self) {
        let played = self.sink.frames_played();
        self.sink.flush();
        let error = SinkError::DeviceLost {
            source: "the device is no longer connected".into(),
        };
        self.lost(played, &error);
    }

    /// Whether a change of track has not been heard yet, which a move waits for.
    fn change_on_its_way(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| !active.previous.is_empty())
    }

    /// Moves what is playing to the right device, from the position heard. With nothing playing
    /// there is nothing to move: the next track opens the right device.
    fn move_output(&mut self) {
        // Lets go of what has been heard to its end since the last look.
        self.refresh();
        if self.change_on_its_way() {
            return;
        }
        self.move_due = None;
        let Some(devices) = self.latest() else {
            return;
        };
        let (Some(open), Some(active)) = (&self.opened, &self.active) else {
            return;
        };
        let device = match standing(&open.device, self.chosen.as_ref(), &devices) {
            Standing::Right => return,
            Standing::Elsewhere(device) => device.clone(),
            Standing::Gone => return self.device_gone(),
        };
        let spec = open.spec;
        let paused = !matches!(active.pause, Pause::No);
        // Only `write` says that the device is lost, which stops rather than moves.
        let before = self.sink.frames_played();
        if let Err(error) = self.sink.write(&[]) {
            return self.lost(before, &error);
        }
        let played = self.sink.frames_played();
        let Some((track, at)) = self.heard(played) else {
            return;
        };
        self.sink.flush();
        self.wait_for_silence();
        self.set_opened(None);
        warn_if_missing(self.chosen.as_ref(), &devices);
        if let Err(error) = self.open_output(device, spec) {
            if let Some(active) = self.active.take() {
                active.let_all_go(&mut self.events, played);
            }
            return self.output_failed(track, Some(at), &error);
        }
        self.sink.set_paused(paused);
        self.continue_from(at, played);
    }

    /// Carries the current track on into a new output, from `at` if it can seek there and
    /// otherwise from where the decoder is. The output before had played `played` frames.
    fn continue_from(&mut self, at: Duration, played: u64) {
        let Some(active) = &mut self.active else {
            return;
        };
        if !matches!(active.pause, Pause::No) {
            active.pause = Pause::Silent;
        }
        match active.deck.decoder.seek(at) {
            Ok(landed) => self.restart_at(landed, played, None),
            Err(error) => {
                tracing::debug!(reason = %chain(&error), "cannot seek; what was buffered is lost");
                let rate = active.start.rate;
                let decoded = active.start.position
                    + rate.duration_of(active.written.saturating_sub(active.start.frame));
                active.start.hear(played);
                active.start = Segment {
                    heard: active.start.heard_by(played),
                    began: active.start.began,
                    ..Segment::new(0, decoded, rate)
                };
                active.written = 0;
                for (frame, _) in &mut active.announce {
                    *frame = 0;
                }
                active.fade_in = FadeIn::new(self.fade.get(), rate);
                let channels = active.deck.channels();
                if let Some(fade_in) = &mut active.fade_in
                    && let Some(rest) = active.block.get_mut(active.offset..)
                {
                    fade_in.apply(rest, channels);
                }
                self.publish(true);
            }
        }
    }

    /// Waits for a flushed output to fade out, so that closing it does not cut it off. Gives up
    /// after [`CLOSE_WITHIN`], and at once if the output is lost.
    fn wait_for_silence(&mut self) {
        if self.fade.get().is_zero() {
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
            Command::SetNext { next, reply } => {
                self.set_next(next);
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
                    let control = Control::ReplayGain(mode);
                    active.deck.chain.control(&control);
                    if let Some(outgoing) = &mut active.outgoing {
                        outgoing.chain.control(&control);
                    }
                }
                (reply, Ok(()))
            }
            Command::SetCrossfade { length, reply } => {
                self.crossfade = length;
                (reply, Ok(()))
            }
            Command::SetDevice { chosen, reply } => {
                self.set_device(chosen);
                (reply, Ok(()))
            }
            Command::Devices(reply) => {
                let devices = self.devices.subscribe().map_err(EngineError::from);
                if reply.send(devices).is_err() {
                    tracing::debug!("the devices were asked for and not waited for");
                }
                return;
            }
            Command::SetFade { length, reply } => {
                self.fade.set(length);
                (reply, Ok(()))
            }
        };
        self.refresh();
        if reply.send(result).is_err() {
            tracing::debug!("a caller stopped waiting for its reply");
        }
    }

    /// Takes the user's choice. A change of the device to play through is made at once: it is
    /// one the user made in aeri.
    fn set_device(&mut self, chosen: Option<Device>) {
        // The settings send the choice again with each change of theirs.
        if chosen == self.chosen {
            return;
        }
        let before = mem::replace(&mut self.chosen, chosen);
        let Some(devices) = self.latest() else {
            return;
        };
        let Some(open) = &self.opened else {
            return;
        };
        let right = devices.pick(self.chosen.as_ref());
        // An output that stays where it is opens nothing, which is where else this is said.
        if right.is_some_and(|right| right.id == open.device.id) {
            warn_if_missing(self.chosen.as_ref(), &devices);
        }
        if right != devices.pick(before.as_ref()) {
            self.weigh(Duration::ZERO);
            self.follow();
        }
    }

    /// Fills or clears the slot. A file that cannot be opened is reported at once and leaves the
    /// slot empty, so the current track plays on and the owner can offer another.
    fn set_next(&mut self, next: Option<Next>) {
        self.next = next.and_then(|Next { track, transition }| {
            self.open_slot(track, transition)
                .map_err(|track| (self.events)(EngineEvent::Failed(track)))
                .ok()
        });
    }

    /// Opens `track` for the slot; gives it back, having logged why, if it cannot be.
    fn open_slot(&self, track: Arc<Track>, transition: Transition) -> Result<Slot, Arc<Track>> {
        match (self.open)(&track.source) {
            Ok(decoder) => Ok(Slot {
                track,
                transition,
                decoder,
            }),
            Err(error) => {
                tracing::warn!(
                    file = %track.source,
                    reason = %chain(&error),
                    "the next track cannot be opened"
                );
                Err(track)
            }
        }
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
        // The right device of this moment, which leaves nothing to move.
        self.move_due = None;
        let right = self.devices.subscribe().map(|mut list| {
            let devices = list.borrow_and_update().clone();
            self.watched = Some(list);
            devices
        });
        // An output whose device went away unused is opened again: only `write` says so.
        let reuse = self.opened.as_ref().is_some_and(|open| {
            open.spec == spec
                && right.as_ref().is_ok_and(|devices| {
                    devices
                        .pick(self.chosen.as_ref())
                        .is_some_and(|device| device.id == open.device.id)
                })
        });
        if reuse && self.sink.write(&[]).is_ok() {
            self.sink.flush();
        } else {
            if !self.sink.is_drained() {
                self.sink.flush();
                self.wait_for_silence();
            }
            self.set_opened(None);
            let devices = right?;
            warn_if_missing(self.chosen.as_ref(), &devices);
            let device = devices.pick(self.chosen.as_ref()).cloned();
            self.open_output(device.ok_or(SinkError::NoDevice)?, spec)?;
        }
        let start = TrackStart::new(spec, decoder.replay_gain());
        self.mix.reset();
        self.mix.start_track(&start);
        self.sink.set_paused(false);
        let chain = track_chain(self.replay_gain_mode, &start);
        let mut active = Active::new(track, Deck::new(decoder, chain), from, announce);
        if !from.is_zero() {
            active.fade_in = FadeIn::new(self.fade.get(), spec.sample_rate);
        }
        self.active = Some(active);
        Ok(())
    }

    /// Opens the sink on `device` for `spec`.
    fn open_output(&mut self, device: Device, spec: StreamSpec) -> Result<(), SinkError> {
        let negotiated = self.sink.configure(&device.id, spec)?;
        if negotiated != spec {
            tracing::warn!(
                ?spec,
                ?negotiated,
                "the output differs from the stream and nothing converts it yet"
            );
        }
        self.set_opened(Some(OpenOutput {
            device,
            spec,
            negotiated,
        }));
        Ok(())
    }

    /// Records what the sink is open for, and publishes its device.
    fn set_opened(&mut self, opened: Option<OpenOutput>) {
        let device = opened.as_ref().map(|open| open.device.clone());
        self.device_in_use.send_if_modified(|in_use| {
            let changed = *in_use != device;
            *in_use = device;
            changed
        });
        self.opened = opened;
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(active) = &mut self.active
            && matches!(active.pause, Pause::No) == paused
        {
            let fade = self.fade.get();
            active.pause = match (paused, fade.is_zero()) {
                (false, _) => Pause::No,
                (true, true) => Pause::Silent,
                (true, false) => Pause::Fading(Instant::now() + watched_for(fade)),
            };
            self.sink.set_paused(paused);
        }
    }

    /// Seeks in the track heard, which after a change still on its way through the output is
    /// not the one being decoded.
    fn seek(&mut self, to: Duration) -> Result<(), EngineError> {
        let active = self.active.as_mut().ok_or(EngineError::NotPlaying)?;
        let heard = active.heard_previous(self.sink.frames_played());
        // Before anything changes, so that a seek that fails leaves all as it was.
        let decoder = match heard.and_then(|index| active.previous.get_mut(index)) {
            Some(previous) => &mut previous.decoder,
            None => &mut active.deck.decoder,
        };
        let landed = decoder.seek(to)?;
        let taken_back = heard.and_then(|index| {
            let previous = active.previous.get(index)?;
            let start = TrackStart::new(previous.decoder.spec(), previous.decoder.replay_gain());
            let chain = track_chain(self.replay_gain_mode, &start);
            let following = active.take_back(index, chain)?;
            Some((start, following))
        });
        let played = self.sink.frames_played();
        self.restart_at(landed, played, taken_back);
        Ok(())
    }

    /// Starts the output's count again with the current track at `landed`, its decoder being
    /// there. The output had played `played` frames, and `taken_back` is what a seek to a track
    /// still being heard took back, as [`take_back`](Active::take_back) says.
    fn restart_at(
        &mut self,
        landed: Duration,
        played: u64,
        taken_back: Option<(TrackStart, (Arc<Track>, Transition))>,
    ) {
        let Some(active) = &mut self.active else {
            return;
        };
        // What the flush discards is not heard, and the tracks before this one end with it.
        active.let_previous_go(&mut self.events, played);
        active.drop_previous(&mut self.events, played);
        active.outgoing = None;
        self.sink.flush();
        active.deck.rewound();
        self.mix.reset();
        if let Some((start, _)) = &taken_back {
            self.mix.start_track(start);
        }
        active.start.hear(played);
        active.start = Segment {
            heard: active.start.heard_by(played),
            began: active.start.began,
            ..Segment::new(0, landed, active.start.rate)
        };
        active.block.clear();
        active.offset = 0;
        active.written = 0;
        active.fade_in = FadeIn::new(self.fade.get(), active.start.rate);
        for (frame, _) in &mut active.announce {
            *frame = 0;
        }
        // A track taken and not yet heard goes back in the slot, in place of what is there. One
        // waiting for the output to reopen has not been read from; one taken back has, and is
        // opened afresh.
        let put_back = match mem::replace(&mut active.end, End::NotYet) {
            End::Reopen(slot) => Some((Arc::clone(&slot.track), Some(slot))),
            End::NotYet | End::Stop => taken_back.map(|(_, (track, transition))| {
                let slot = self.open_slot(Arc::clone(&track), transition);
                (track, slot.ok())
            }),
        };
        // A paused track would otherwise not say where it now is until it is resumed.
        self.publish(true);
        if let Some((track, slot)) = put_back {
            self.next = slot;
            (self.events)(EngineEvent::PutBack(track));
        }
    }

    /// Does one unit of playback work: decode, mix a block, offer audio, or wait for a drain.
    fn step(&mut self) {
        let Some(active) = &self.active else {
            return;
        };
        if !matches!(active.end, End::NotYet) {
            return self.drain();
        }
        if active.offset >= active.block.len() && !self.produce() {
            return;
        }
        self.write();
    }

    /// Makes the next block to write. `false` when there is none yet: the step was spent
    /// reading ahead, or on moving on from a track that has run out.
    fn produce(&mut self) -> bool {
        let Some(active) = &self.active else {
            return false;
        };
        let spec = active.deck.decoder.spec();
        let hold = frames_in(self.crossfade, spec.sample_rate);
        // A mix needs the next block of the track fading in, whatever is being read ahead: the
        // setting can have changed since it started.
        let mixing = active.outgoing.as_ref().map_or(0, |outgoing| {
            usize::try_from(outgoing.fade.left()).map_or(CHUNK, |left| left.min(CHUNK))
        });
        self.read(read_ahead(hold).max(mixing), READ_PER_CHUNK);
        let Some(active) = &mut self.active else {
            return false;
        };
        let channels = active.deck.channels();

        if let Some(outgoing) = &mut active.outgoing {
            take(&mut outgoing.store, mixing, channels, &mut active.block);
            outgoing.chain.process(&mut active.block, spec.channels);
            let incoming = &mut outgoing.incoming;
            take(&mut active.deck.store, mixing, channels, incoming);
            active.deck.chain.process(incoming, spec.channels);
            if incoming.len() < active.block.len() && active.start.silent_from.is_none() {
                active.start.silent_from =
                    Some(active.written + (incoming.len() / channels) as u64);
            }
            outgoing.fade.mix(&mut active.block, incoming, channels);
            if outgoing.fade.left() == 0 {
                active.outgoing = None;
            }
        } else {
            let mut frames = active.deck.stored().min(CHUNK);
            if active.deck.done {
                // What is left goes out alone, up to where the next track comes in.
                let next = self
                    .next
                    .as_ref()
                    .filter(|slot| slot.transition == Transition::Crossfade)
                    .map(|slot| slot.decoder.as_ref());
                let overlap = overlap(active.deck.decoder.as_ref(), next, hold);
                let alone = active.deck.stored().saturating_sub(overlap);
                if alone == 0 {
                    self.end_of_track();
                    return false;
                }
                frames = frames.min(alone);
            }
            take(&mut active.deck.store, frames, channels, &mut active.block);
            active.deck.chain.process(&mut active.block, spec.channels);
        }

        self.mix.process(&mut active.block, spec.channels);
        if let Some(fade_in) = &mut active.fade_in {
            fade_in.apply(&mut active.block, channels);
        }
        active.offset = 0;
        !active.block.is_empty()
    }

    /// Decodes towards holding `frames` of the current track, `most` frames at a time.
    /// Whether anything was read or found out.
    fn read(&mut self, frames: usize, most: usize) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        match active.deck.fill(frames, most) {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(
                    file = %active.track.source,
                    reason = %chain(&error),
                    "decoding failed; skipping the rest of the track"
                );
                (self.events)(EngineEvent::Failed(Arc::clone(&active.track)));
                true
            }
        }
    }

    /// Offers the sink what is left of the block.
    fn write(&mut self) {
        let hold = self.active.as_ref().map_or(0, |active| {
            frames_in(self.crossfade, active.deck.decoder.spec().sample_rate)
        });
        let Some(active) = &mut self.active else {
            return;
        };
        let channels = active.deck.channels();
        let rest = active.block.get(active.offset..).unwrap_or_default();
        // Read first: a sink may discard its count along with its device.
        let played = self.sink.frames_played();
        match self.sink.write(rest) {
            // A full output is time to read ahead in.
            Ok(0) => {
                if hold > 0 && self.read(read_ahead(hold), CHUNK) {
                    return;
                }
                thread::sleep(BACKOFF);
            }
            Ok(frames) => {
                active.offset += frames * channels;
                active.written += frames as u64;
            }
            Err(error) => self.lost(played, &error),
        }
    }

    /// The output cannot be used any further, `played` frames of what was written to it heard.
    /// With nothing playing there is only the output to forget.
    fn lost(&mut self, played: u64, error: &(dyn std::error::Error + 'static)) {
        let Some(active) = &self.active else {
            return self.set_opened(None);
        };
        if !matches!(active.end, End::NotYet) {
            return self.lost_while_draining(played, error);
        }
        if let Some((track, at)) = self.heard(played) {
            if let Some(active) = self.active.take() {
                active.let_all_go(&mut self.events, played);
            }
            self.output_failed(track, Some(at), error);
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
        self.set_opened(None);
        self.refresh();
        (self.events)(EngineEvent::OutputFailed { track, at });
    }

    /// What is left of the current track is what overlaps the next: take the next slot.
    fn end_of_track(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        let Some(slot) = self.next.take() else {
            active.end = End::Stop;
            return;
        };
        (self.events)(EngineEvent::TookNext(Arc::clone(&slot.track)));
        if slot.decoder.spec() == active.deck.decoder.spec() {
            let next_start = TrackStart::new(slot.decoder.spec(), slot.decoder.replay_gain());
            let chain = track_chain(self.replay_gain_mode, &next_start);
            self.mix.start_track(&next_start);
            active.follow(slot, chain);
        } else {
            active.end = End::Reopen(slot);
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
        // While paused the track is held, even if the fade played the last of it. And no
        // output is reopened ahead of a move that is waiting: the device may be about to go.
        let held = self.active.as_ref().is_some_and(|active| {
            !matches!(active.pause, Pause::No)
                || (matches!(active.end, End::Reopen(_)) && self.move_due.is_some())
        });
        if held || !self.sink.is_drained() {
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
            End::Reopen(Slot { track, decoder, .. }) => {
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
        } else if let End::Reopen(next) = mem::replace(&mut active.end, End::NotYet) {
            Some((next.track, Some(Duration::ZERO)))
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
            for previous in &mut active.previous {
                previous.segment.hear(played);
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
            .heard_previous(played)
            .and_then(|index| active.previous.get(index))
            .map_or((&active.track, active.start), |previous| {
                (&previous.track, previous.segment)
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
            output: self.opened.as_ref().map(|open| open.negotiated),
        }
    }
}

/// The frames a track's store is filled to for a crossfade of `hold` frames: a chunk more, so
/// that taking one leaves the whole overlap held.
fn read_ahead(hold: usize) -> usize {
    if hold == 0 {
        1
    } else {
        hold.saturating_add(CHUNK)
    }
}

/// How many frames of the track `current` decodes are to be heard with `next`, `hold` being
/// the longest crossfade: no more than half of the next track when its length is known, and
/// none when there is no next or its format differs.
fn overlap(current: &dyn Decoder, next: Option<&dyn Decoder>, hold: usize) -> usize {
    let spec = current.spec();
    next.filter(|next| next.spec() == spec).map_or(0, |next| {
        next.duration().map_or(hold, |length| {
            hold.min(frames_in(length / 2, spec.sample_rate))
        })
    })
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aeri_audio::DeviceId;
    use aeri_core::{Channels, Source};
    use tracing::span;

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
                devices: DeviceWatch::fake(),
                fade: FadeLength::new(Duration::ZERO),
            },
            inbox,
            unread(),
            Box::new(|_| {}),
            open,
        );
        let fixture = || Arc::new(Track::new(Source::File("sine.flac".into())));
        let (first, second) = (fixture(), fixture());
        let decoder = (playback.open)(&second.source).expect("the fixture opens");
        let mut active = Active::new(
            Arc::clone(&second),
            Deck::new(decoder, Chain::new()),
            Duration::ZERO,
            false,
        );
        active.previous.push_back(Previous {
            track: Arc::clone(&first),
            segment: active.start,
            end: 44_100,
            decoder: second_of_audio(),
            next_transition: Transition::Crossfade,
        });
        active.start.frame = 44_100;
        playback.active = Some(active);
        let heard = |played| {
            let (track, at) = playback.heard(played).expect("something is heard");
            (Arc::ptr_eq(&track, &first), at)
        };

        assert_eq!(heard(22_050), (true, Duration::from_millis(500)));
        assert_eq!(heard(44_100), (false, Duration::ZERO));
    }

    /// What a thread publishes, for a test that reads none of it.
    fn unread() -> Published {
        Published {
            state: watch::channel(PlaybackState::Stopped).0,
            device_in_use: watch::channel(None).0,
        }
    }

    fn second_of_audio() -> Box<dyn Decoder> {
        aeri_decode::fake_open(&Source::File("sine.flac".into())).expect("the fixture opens")
    }

    /// Counts the warnings logged while it is the thread's subscriber.
    struct Warnings(Arc<AtomicUsize>);

    impl tracing::Subscriber for Warnings {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() == tracing::Level::WARN
        }

        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }

        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

        fn event(&self, _: &tracing::Event<'_>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }

        fn enter(&self, _: &span::Id) {}

        fn exit(&self, _: &span::Id) {}
    }

    /// The output stays where it is, so nothing else would say it.
    #[test]
    fn the_one_warning_is_for_a_missing_device_chosen_while_the_default_is_open() {
        let (_commands, inbox) = mpsc::channel(1);
        let mut playback = Playback::new(
            Output {
                sink: Box::new(aeri_audio::FakeSink::new(std::num::NonZeroUsize::MIN)),
                devices: DeviceWatch::fake(),
                fade: FadeLength::new(Duration::ZERO),
            },
            inbox,
            unread(),
            Box::new(|_| {}),
            Box::new(aeri_decode::fake_open),
        );
        let gone = Device {
            id: DeviceId::new("gone"),
            name: "Gone".into(),
        };
        let warnings = Arc::new(AtomicUsize::new(0));

        tracing::subscriber::with_default(Warnings(Arc::clone(&warnings)), || {
            playback
                .start(track(), second_of_audio(), false, Duration::ZERO)
                .expect("it plays");
            assert_eq!(warnings.load(Ordering::Relaxed), 0, "nothing is amiss yet");
            playback.set_device(Some(gone.clone()));
            playback.set_device(Some(gone));
        });

        assert_eq!(warnings.load(Ordering::Relaxed), 1);
    }

    /// The setting can change while two tracks sound, with little of the new one read ahead.
    #[test]
    fn a_crossfade_under_way_reads_what_it_needs_whatever_the_setting_has_become() {
        let (_commands, inbox) = mpsc::channel(1);
        let mut playback = Playback::new(
            Output {
                sink: Box::new(aeri_audio::FakeSink::new(std::num::NonZeroUsize::MIN)),
                devices: DeviceWatch::fake(),
                fade: FadeLength::new(Duration::ZERO),
            },
            inbox,
            unread(),
            Box::new(|_| {}),
            Box::new(aeri_decode::fake_open),
        );
        let mut active = Active::new(
            track(),
            Deck::new(second_of_audio(), Chain::new()),
            Duration::ZERO,
            false,
        );
        active.deck.store.extend([0.0, 0.0]);
        active.outgoing = Some(Outgoing {
            chain: Chain::new(),
            store: VecDeque::from(vec![0.5; 4_000]),
            fade: Crossfade::new(2_000).expect("some frames"),
            incoming: Vec::new(),
        });
        playback.active = Some(active);

        assert!(playback.produce(), "a block is mixed");
    }

    #[test]
    fn a_store_that_holds_enough_reads_nothing_more() {
        let mut deck = Deck::new(second_of_audio(), Chain::new());

        assert!(deck.fill(4_096, 44_100).expect("decodes"));
        assert!(!deck.fill(4_096, 44_100).expect("decodes"));
        assert_eq!(deck.stored(), 4_096);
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
