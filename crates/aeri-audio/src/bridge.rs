//! The hand-off between a device sink and its real-time callback.
//!
//! The sink owns a [`Writer`]; the platform callback owns a [`Renderer`]. Between them are a
//! single-producer, single-consumer `rtrb` ring of interleaved samples, holding 200 ms of the
//! configured spec, and six atomics, each written by one side only, all `Relaxed` but `paused`.
//! Five are the bridge's own; the sixth is the [`FadeLength`], which the sink is given.
//! Positions count samples since the bridge was built, with discarded samples counted as consumed.
//!
//! - `paused`: the callback fades out and then writes silence and consumes nothing.
//! - `silenced`: the callback writes silence from then on, whatever else it is told. For a device
//!   that is lost.
//! - `flush_at`: written by the writer. All before this position is faded out or dropped.
//! - `read_pos`: written by the callback. The position of the next sample it will consume.
//! - `underruns`: buffers the callback could not fill, counted only once audio has played since
//!   the last flush, so the first buffer after a flush or a start is never one.
//! - The fade's length: written by whoever owns the [`FadeLength`].
//!
//! # Fades
//!
//! The callback keeps the gain itself, so no more state is shared. It ramps down while paused or
//! while audio from before a flush is left, and up otherwise, linearly, over the [`FadeLength`];
//! a fade out is never longer than what it has left to play, so it reaches silence. A new length
//! is taken up only while the gain rests, silent or at full level, so a fade under way ends at
//! the length it began with. At silence it consumes nothing more while paused, and drops what is left from before a
//! flush. Until audio from after the last flush has played, nothing is sounding: it is neither
//! faded out nor in. At full level, and with a length of zero, samples are copied untouched.
//!
//! # Flush without a handshake
//!
//! [`Writer::flush`] stores the writer's position into `flush_at` and returns, so new audio may be
//! written at once. All that is played from before a flush comes first and, when the callback
//! still holds some of it on seeing the flush, ends in silence. Each render reads the ring's fill
//! level first and `flush_at` second. `rtrb` publishes samples with release and acquire, so a
//! render that sees post-flush audio also sees the flush before it, and finishes with the old
//! audio before it starts on the new. Swapping the two reads breaks that, and the `loom` model in
//! this module fails. Frames played are `read_pos - flush_at`, floored at zero, so a flush resets
//! them with no extra state.
//!
//! A resume is stored with release and read with acquire, before the fill level: a render that sees
//! the resume also sees a flush made before it, and does not play on at full level. The `loom`
//! model checks this too.

use std::num::NonZeroU64;
use std::time::Duration;

use aeri_core::{SampleRate, StreamSpec};

use crate::sync::{Arc, AtomicBool, AtomicU64, Ordering};

/// How much audio a device sink's ring holds: a fifth of a second.
const BUFFERED_SECONDS_RECIPROCAL: usize = 5;

/// Full level, where zero is silence: what the callback's gain is counted in. A fraction of
/// it, not a number of frames, so that it means the same whatever the length of a fade.
const FULL: u32 = 1 << 30;

/// How long a fade takes, shared between whoever changes it and the callbacks that fade over it.
/// A clone is the same length, so a sink made later is given one and follows it too.
#[derive(Debug, Clone)]
pub struct FadeLength(Arc<AtomicU64>);

impl FadeLength {
    /// A length of `length`; zero cuts.
    #[must_use]
    pub fn new(length: Duration) -> Self {
        Self(Arc::new(AtomicU64::new(micros(length))))
    }

    /// Changes the length, for every clone: the next fade a callback begins takes it.
    pub fn set(&self, length: Duration) {
        self.0.store(micros(length), Ordering::Relaxed);
    }

    /// The length now.
    #[must_use]
    pub fn get(&self) -> Duration {
        Duration::from_micros(self.0.load(Ordering::Relaxed))
    }
}

fn micros(length: Duration) -> u64 {
    u64::try_from(length.as_micros()).unwrap_or(u64::MAX)
}

/// The producer end of a sample ring.
pub(crate) trait RingWriter: Send {
    /// Samples that can be pushed now.
    fn free(&self) -> usize;

    /// Pushes as many of `samples` as fit; returns how many.
    fn push(&mut self, samples: &[f32]) -> usize;
}

/// The consumer end of a sample ring. Every method is real-time safe.
pub(crate) trait RingReader: Send {
    /// Samples that can be popped now.
    fn available(&self) -> usize;

    /// Pops into the front of `out`, as many as are available and fit; returns how many.
    fn pop_into(&mut self, out: &mut [f32]) -> usize;

    /// Discards up to `count` samples; returns how many.
    fn skip(&mut self, count: usize) -> usize;
}

impl RingWriter for rtrb::Producer<f32> {
    fn free(&self) -> usize {
        self.slots()
    }

    fn push(&mut self, samples: &[f32]) -> usize {
        let count = samples.len().min(self.slots());
        self.write_chunk_uninit(count)
            .map_or(0, |chunk| chunk.fill_from_iter(samples.iter().copied()))
    }
}

impl RingReader for rtrb::Consumer<f32> {
    fn available(&self) -> usize {
        self.slots()
    }

    fn pop_into(&mut self, out: &mut [f32]) -> usize {
        let count = out.len().min(self.slots());
        let Ok(chunk) = self.read_chunk(count) else {
            return 0;
        };
        let (first, second) = chunk.as_slices();
        for (slot, sample) in out.iter_mut().zip(first.iter().chain(second)) {
            *slot = *sample;
        }
        chunk.commit_all();
        count
    }

    fn skip(&mut self, count: usize) -> usize {
        let count = count.min(self.slots());
        self.read_chunk(count).map_or(0, |chunk| {
            chunk.commit_all();
            count
        })
    }
}

#[derive(Debug)]
struct Shared {
    paused: AtomicBool,
    /// Written by the [`Writer`], once: the callback plays nothing more.
    silenced: AtomicBool,
    /// Written by the [`Writer`]: nothing before this position may be played.
    flush_at: AtomicU64,
    /// Written by the [`Renderer`]: the position of the next sample it will consume.
    read_pos: AtomicU64,
    /// Written by the [`Renderer`]: buffers it could not fill.
    underruns: AtomicU64,
}

/// Builds a bridge over an empty ring for `channels`-channel audio at `rate`, fading over `fade`.
pub(crate) fn bridge<W: RingWriter, R: RingReader>(
    (writer, reader): (W, R),
    channels: usize,
    rate: SampleRate,
    fade: FadeLength,
) -> (Writer<W>, Renderer<R>) {
    let shared = Arc::new(Shared {
        paused: AtomicBool::new(false),
        silenced: AtomicBool::new(false),
        flush_at: AtomicU64::new(0),
        read_pos: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
    });
    let channels = channels.max(1);
    // No fade is longer than the ring, which also keeps the ramp's arithmetic in range.
    let longest = u32::try_from(writer.free() / channels).unwrap_or(u32::MAX);
    (
        Writer {
            ring: writer,
            shared: Arc::clone(&shared),
            channels,
            written: 0,
            flush_at: 0,
            underruns_seen: 0,
        },
        Renderer {
            ring: reader,
            shared,
            channels,
            read_pos: 0,
            fade,
            rate,
            longest,
            fade_frames: 0,
            level: None,
        },
    )
}

/// Builds a device sink's bridge: an `rtrb` ring holding 200 ms of `spec`, fading over `fade`.
pub(crate) fn device_bridge(
    spec: StreamSpec,
    fade: FadeLength,
) -> (Writer<rtrb::Producer<f32>>, Renderer<rtrb::Consumer<f32>>) {
    let channels = usize::from(spec.channels.get());
    let capacity = spec.sample_rate.get() as usize / BUFFERED_SECONDS_RECIPROCAL * channels;
    bridge(
        rtrb::RingBuffer::new(capacity),
        channels,
        spec.sample_rate,
        fade,
    )
}

/// The sink's half of the bridge.
#[derive(Debug)]
pub(crate) struct Writer<W> {
    ring: W,
    shared: Arc<Shared>,
    channels: usize,
    written: u64,
    flush_at: u64,
    underruns_seen: u64,
}

impl<W: RingWriter> Writer<W> {
    /// Pushes as many whole frames of `interleaved` as fit; returns how many frames.
    pub(crate) fn write(&mut self, interleaved: &[f32]) -> usize {
        let frames = (interleaved.len() / self.channels).min(self.ring.free() / self.channels);
        let pushed = self.ring.push(
            interleaved
                .get(..frames * self.channels)
                .unwrap_or_default(),
        );
        self.written += pushed as u64;
        pushed / self.channels
    }

    /// Makes the callback play nothing more, without a fade: for a device that is lost, which may
    /// go on rendering, here or on another device. It cannot be undone.
    pub(crate) fn silence(&self) {
        self.shared.silenced.store(true, Ordering::Relaxed);
    }

    /// Makes everything written so far unplayable, but for the fade out of what is sounding. New
    /// audio may be written at once.
    pub(crate) fn flush(&mut self) {
        self.flush_at = self.written;
        self.shared.flush_at.store(self.written, Ordering::Relaxed);
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        // Release: a callback that sees a resume also sees the flush made before it.
        self.shared.paused.store(paused, Ordering::Release);
    }

    /// Frames the callback has played since the bridge was built or last flushed.
    pub(crate) fn frames_played(&self) -> u64 {
        let read_pos = self.shared.read_pos.load(Ordering::Relaxed);
        read_pos.saturating_sub(self.flush_at) / self.channels as u64
    }

    /// True once the callback has consumed everything written.
    pub(crate) fn is_drained(&self) -> bool {
        self.shared.read_pos.load(Ordering::Relaxed) >= self.written
    }

    /// Underruns the callback has counted since this was last called, if there were any.
    pub(crate) fn take_underruns(&mut self) -> Option<NonZeroU64> {
        let total = self.shared.underruns.load(Ordering::Relaxed);
        let new = total.saturating_sub(self.underruns_seen);
        self.underruns_seen = total;
        NonZeroU64::new(new)
    }
}

/// The callback's half of the bridge. [`render`](Self::render) is the callback body.
#[derive(Debug)]
pub(crate) struct Renderer<R> {
    ring: R,
    shared: Arc<Shared>,
    channels: usize,
    read_pos: u64,
    fade: FadeLength,
    rate: SampleRate,
    /// The frames the ring holds.
    longest: u32,
    /// The length of a whole fade, in frames, as `fade` had it when the gain last rested. Zero
    /// switches fading off.
    fade_frames: u32,
    /// Where the gain is, from zero for silence to [`FULL`]. `None` until audio from after the
    /// last flush has played: nothing is sounding, so there is nothing to fade out, and what
    /// comes next starts at full level.
    level: Option<u32>,
}

impl<R: RingReader> Renderer<R> {
    /// Fills `out` with interleaved samples, or silence where there are none.
    ///
    /// Real-time safe: no allocation, locking, blocking, or panicking.
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        if self.shared.silenced.load(Ordering::Relaxed) {
            out.fill(0.0);
            return;
        }
        let paused = self.shared.paused.load(Ordering::Acquire);
        // The ring's fill level must be read before `flush_at`.
        let mut available = self.ring.available();
        let flush_at = self.shared.flush_at.load(Ordering::Relaxed);
        let playing = self.read_pos > flush_at;
        // Nothing has played since the last flush.
        if self.read_pos == flush_at {
            self.level = None;
        }
        // Read after `paused`, so that a pause is faded over the length set before it.
        if matches!(self.level, None | Some(0 | FULL)) {
            self.fade_frames = self.frames_of(self.fade.get());
        }

        let mut filled = 0;
        if let Some(stale) = NonZeroU64::new(flush_at.saturating_sub(self.read_pos)) {
            let stale = usize::try_from(stale.get()).unwrap_or(usize::MAX);
            let mut stale = stale.min(available);
            if let Some(level) = self.level {
                let left = self.frames_down_from(level).min(self.frames_in(stale));
                let take = left as usize * self.channels;
                filled = self.pop_faded(out, take, Some(left));
                available = available.saturating_sub(filled);
                stale = stale.saturating_sub(filled);
            }
            // Nothing more of it can be heard: what is left is dropped.
            if matches!(self.level, None | Some(0)) {
                let skipped = self.ring.skip(stale);
                available = available.saturating_sub(skipped);
                self.read_pos = self.read_pos.saturating_add(skipped as u64);
            }
            if self.read_pos >= flush_at {
                self.level = None;
            }
        }

        // What follows the flush, once all before it is gone.
        if self.read_pos >= flush_at {
            let rest = out.get_mut(filled..).unwrap_or_default();
            let (most, fade_out) = if paused {
                // A fade out is never longer than what is buffered, so it always reaches silence.
                let left = self
                    .level
                    .map_or(0, |level| self.frames_down_from(level))
                    .min(self.frames_in(available));
                (left as usize * self.channels, Some(left))
            } else {
                (available, None)
            };
            filled += self.pop_faded(rest, most, fade_out);
        }
        out.get_mut(filled..).unwrap_or_default().fill(0.0);

        self.shared.read_pos.store(self.read_pos, Ordering::Relaxed);
        if !paused && filled < out.len() && playing {
            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The frames a whole fade of `length` takes.
    fn frames_of(&self, length: Duration) -> u32 {
        let frames = micros(length).saturating_mul(u64::from(self.rate.get())) / 1_000_000;
        u32::try_from(frames).map_or(self.longest, |frames| frames.min(self.longest))
    }

    /// The frames it takes to fade from `level` to silence.
    fn frames_down_from(&self, level: u32) -> u32 {
        let frames = (u64::from(level) * u64::from(self.fade_frames)).div_ceil(u64::from(FULL));
        u32::try_from(frames).unwrap_or(self.fade_frames)
    }

    /// The whole frames in `samples`.
    fn frames_in(&self, samples: usize) -> u32 {
        u32::try_from(samples / self.channels).unwrap_or(u32::MAX)
    }

    /// Pops the whole frames of up to `take` samples into the front of `out`, going down if
    /// `fade_out` says how many frames are left of a fade out, and up otherwise. Returns how many
    /// samples it popped.
    fn pop_faded(&mut self, out: &mut [f32], take: usize, fade_out: Option<u32>) -> usize {
        let take = take.min(out.len()) / self.channels * self.channels;
        let head = out.get_mut(..take).unwrap_or_default();
        let popped = self.ring.pop_into(head);
        let head = head.get_mut(..popped).unwrap_or_default();
        let frames = self.frames_in(popped);
        match fade_out {
            Some(left) => self.ramp_down(head, left, frames),
            None => self.ramp_up(head, frames),
        }
        self.read_pos = self.read_pos.saturating_add(popped as u64);
        popped
    }

    /// Scales the first `frames` frames of a fade out that has `left` frames to go, from the
    /// present level to silence.
    fn ramp_down(&mut self, head: &mut [f32], left: u32, frames: u32) {
        let Some(level) = self.level else {
            return;
        };
        let whole = u64::from(FULL) * u64::from(left);
        for (to_go, frame) in (0..left).rev().zip(head.chunks_exact_mut(self.channels)) {
            scale(frame, gain(u64::from(level) * u64::from(to_go), whole));
        }
        let to_go = u64::from(left.saturating_sub(frames));
        self.level = Some(
            (u64::from(level) * to_go)
                .checked_div(u64::from(left))
                .and_then(|level| u32::try_from(level).ok())
                .unwrap_or(0),
        );
    }

    /// Scales `frames` frames rising from the present level. At full level they are untouched.
    fn ramp_up(&mut self, head: &mut [f32], frames: u32) {
        if frames == 0 {
            return;
        }
        let level = self.level.unwrap_or(FULL);
        let fade = u64::from(self.fade_frames);
        let below = self.frames_down_from(FULL.saturating_sub(level));
        let start = u64::from(level) * fade;
        let whole = u64::from(FULL) * fade;
        for (step, frame) in (1..=below).zip(head.chunks_exact_mut(self.channels)) {
            let part = start.saturating_add(u64::from(step) * u64::from(FULL));
            scale(frame, gain(part.min(whole), whole));
        }
        self.level = Some(if frames >= below {
            FULL
        } else {
            // Below `FULL`, as `frames` is less than the frames that reach it.
            let rise = (u64::from(frames) * u64::from(FULL)).div_ceil(fade.max(1));
            u32::try_from(u64::from(level).saturating_add(rise))
                .map_or(FULL, |level| level.min(FULL))
        });
    }
}

/// `part` of `whole` as a gain, in steps of 1/32768, each of which an `f32` holds exactly.
fn gain(part: u64, whole: u64) -> f32 {
    const UNITY: u16 = 1 << 15;
    let steps = part
        .saturating_mul(u64::from(UNITY))
        .checked_div(whole)
        .and_then(|steps| u16::try_from(steps).ok())
        .unwrap_or(UNITY);
    f32::from(steps) / f32::from(UNITY)
}

fn scale(frame: &mut [f32], gain: f32) {
    for sample in frame {
        *sample *= gain;
    }
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use super::*;
    use crate::no_alloc::assert_no_alloc;

    fn khz() -> SampleRate {
        SampleRate::new(1_000).expect("non-zero")
    }

    fn millis(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// A bridge for `channels` channels over `capacity` samples that fades over `frames`.
    fn faded(
        capacity: usize,
        channels: usize,
        frames: u64,
    ) -> (Writer<rtrb::Producer<f32>>, Renderer<rtrb::Consumer<f32>>) {
        let length = FadeLength::new(millis(frames));
        bridge(rtrb::RingBuffer::new(capacity), channels, khz(), length)
    }

    fn stereo(
        capacity_frames: usize,
    ) -> (Writer<rtrb::Producer<f32>>, Renderer<rtrb::Consumer<f32>>) {
        faded(capacity_frames * 2, 2, 0)
    }

    /// A mono bridge that fades over `fade_frames`, so a sample shows its gain.
    fn fading(fade_frames: u64) -> (Writer<rtrb::Producer<f32>>, Renderer<rtrb::Consumer<f32>>) {
        faded(64, 1, fade_frames)
    }

    fn rendered<const N: usize>(renderer: &mut Renderer<rtrb::Consumer<f32>>) -> [f32; N] {
        let mut out = [9.0; N];
        assert_no_alloc(|| renderer.render(&mut out));
        out
    }

    fn ramp(from: u16, samples: u16) -> Vec<f32> {
        (from..from + samples).map(f32::from).collect()
    }

    /// A mono bridge whose length the test can change, over `frames` to begin with.
    fn changeable(
        frames: u64,
    ) -> (
        FadeLength,
        Writer<rtrb::Producer<f32>>,
        Renderer<rtrb::Consumer<f32>>,
    ) {
        let length = FadeLength::new(millis(frames));
        let (writer, renderer) = bridge(rtrb::RingBuffer::new(64), 1, khz(), length.clone());
        (length, writer, renderer)
    }

    #[test]
    fn a_new_length_is_used_by_the_next_fade() {
        let (length, mut writer, mut renderer) = changeable(4);
        writer.write(&[1.0; 32]);
        assert_eq!(rendered(&mut renderer), [1.0]);

        length.set(millis(2));
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.5, 0.0, 0.0]);

        length.set(millis(8));
        writer.set_paused(false);
        assert_eq!(
            rendered(&mut renderer),
            [0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 1.0]
        );
    }

    #[test]
    fn a_new_length_is_used_by_the_fade_out_of_a_flush() {
        let (length, mut writer, mut renderer) = changeable(4);
        writer.write(&[1.0; 32]);
        assert_eq!(rendered(&mut renderer), [1.0]);

        length.set(millis(2));
        writer.flush();

        assert_eq!(rendered(&mut renderer), [0.5, 0.0, 0.0]);
    }

    #[test]
    fn a_fade_out_under_way_reaches_silence_at_the_length_it_began_with() {
        for changed_to in [0, 2, 8] {
            let (length, mut writer, mut renderer) = changeable(4);
            writer.write(&[1.0; 32]);
            assert_eq!(rendered(&mut renderer), [1.0]);
            writer.set_paused(true);
            assert_eq!(rendered(&mut renderer), [0.75, 0.5]);

            length.set(millis(changed_to));

            assert_eq!(rendered(&mut renderer), [0.25, 0.0, 0.0], "{changed_to}");
        }
    }

    #[test]
    fn a_fade_in_under_way_reaches_full_level_at_the_length_it_began_with() {
        for changed_to in [0, 2, 8] {
            let (length, mut writer, mut renderer) = changeable(4);
            writer.write(&[1.0; 32]);
            assert_eq!(rendered(&mut renderer), [1.0]);
            writer.set_paused(true);
            assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25, 0.0]);
            writer.set_paused(false);
            assert_eq!(rendered(&mut renderer), [0.25, 0.5]);

            length.set(millis(changed_to));

            assert_eq!(rendered(&mut renderer), [0.75, 1.0, 1.0], "{changed_to}");
        }
    }

    #[test]
    fn a_length_changed_to_nothing_cuts_and_back_again_fades() {
        let (length, mut writer, mut renderer) = changeable(4);
        writer.write(&[1.0; 32]);
        assert_eq!(rendered(&mut renderer), [1.0]);

        length.set(Duration::ZERO);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.0; 2]);
        writer.set_paused(false);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);

        length.set(millis(2));
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.5, 0.0]);
    }

    #[test]
    fn a_length_given_while_playing_without_one_leaves_the_level_alone() {
        let (length, mut writer, mut renderer) = changeable(0);
        writer.write(&[1.0; 32]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);

        length.set(millis(4));

        assert_eq!(rendered(&mut renderer), [1.0; 2]);
    }

    #[test]
    fn a_length_given_while_paused_without_one_fades_the_resume_in() {
        let (length, mut writer, mut renderer) = changeable(0);
        writer.write(&[1.0; 32]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.0; 2]);

        length.set(millis(4));
        assert_eq!(rendered(&mut renderer), [0.0; 2]);
        writer.set_paused(false);

        assert_eq!(rendered(&mut renderer), [0.25, 0.5, 0.75, 1.0]);
    }

    #[test]
    fn a_full_ring_fills_the_buffer_in_order() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 8));
        let mut out = [9.0; 8];

        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(out.to_vec(), ramp(1, 8));
        assert_eq!(writer.frames_played(), 4);
        assert!(writer.is_drained());
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_short_ring_plays_what_there_is_then_silence() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        let mut out = [9.0; 8];

        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(out, [1.0, 2.0, 3.0, 4.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(writer.frames_played(), 2);
    }

    #[test]
    fn running_dry_once_audio_has_played_is_counted() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        let mut out = [9.0; 4];
        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(writer.take_underruns(), None);

        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(out, [0.0; 4]);
        assert_eq!(writer.take_underruns(), NonZeroU64::new(1));
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_buffer_filled_exactly_while_playing_is_not_an_underrun() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 8));
        let mut out = [9.0; 4];

        assert_no_alloc(|| renderer.render(&mut out));
        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(out.to_vec(), ramp(5, 4));
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn the_device_ring_holds_two_hundred_milliseconds() {
        use aeri_core::{Channels, StreamSpec};

        let spec = StreamSpec {
            sample_rate: SampleRate::new(48_000).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        };
        let (mut writer, _renderer) = device_bridge(spec, FadeLength::new(Duration::ZERO));

        let accepted = writer.write(&vec![0.0; 2 * 20_000]);

        assert_eq!(accepted, 9_600);
    }

    #[test]
    fn a_device_bridge_fades_over_the_length_given_at_its_sample_rate() {
        use aeri_core::{Channels, StreamSpec};

        let spec = StreamSpec {
            sample_rate: SampleRate::new(1_000).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        };
        // The last is longer than the ring of 200 frames, which bounds it.
        for (millis, frames) in [(0, 0), (4, 4), (1_000, 200)] {
            let (mut writer, mut renderer) =
                device_bridge(spec, FadeLength::new(Duration::from_millis(millis)));
            writer.write(&[1.0; 400]);
            renderer.render(&mut [0.0; 2]);
            writer.set_paused(true);
            renderer.render(&mut [0.0; 512]);
            // The first frame was played before the pause.
            assert_eq!(writer.frames_played(), 1 + frames.min(199), "{millis} ms");

            writer.set_paused(false);
            writer.write(&[1.0; 400]);
            let mut out = [0.0; 400];
            renderer.render(&mut out);

            let full_from = out.iter().position(|&sample| sample >= 1.0);
            let expected = usize::try_from(frames.saturating_sub(1) * 2).ok();
            assert_eq!(full_from, expected, "{millis} ms");
        }
    }

    #[test]
    fn an_empty_ring_before_anything_has_played_is_not_an_underrun() {
        let (mut writer, mut renderer) = stereo(8);
        let mut out = [9.0; 4];

        assert_no_alloc(|| renderer.render(&mut out));
        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn an_empty_ring_right_after_a_flush_is_not_an_underrun_but_a_later_stall_is() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        let mut out = [9.0; 4];
        assert_no_alloc(|| renderer.render(&mut out));
        writer.write(&ramp(10, 4));
        writer.flush();

        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(out, [0.0; 4]);
        assert_eq!(writer.take_underruns(), None);

        writer.write(&ramp(100, 4));
        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(out.to_vec(), ramp(100, 4));
        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(writer.take_underruns(), NonZeroU64::new(1));
    }

    #[test]
    fn a_partly_filled_first_buffer_after_a_flush_is_not_an_underrun_but_the_next_empty_one_is() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        let mut out = [9.0; 4];
        assert_no_alloc(|| renderer.render(&mut out));
        writer.flush();
        writer.write(&ramp(100, 2));

        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(out, [100.0, 101.0, 0.0, 0.0]);
        assert_eq!(writer.take_underruns(), None);

        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(writer.take_underruns(), NonZeroU64::new(1));
    }

    #[test]
    fn pausing_plays_silence_and_consumes_nothing() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        writer.set_paused(true);
        let mut out = [9.0; 4];

        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(out, [0.0; 4]);
        assert_eq!(writer.frames_played(), 0);
        assert!(!writer.is_drained());
        assert_eq!(writer.take_underruns(), None);

        writer.set_paused(false);
        assert_no_alloc(|| renderer.render(&mut out));
        assert_eq!(out.to_vec(), ramp(1, 4));
    }

    #[test]
    fn a_pause_ramps_down_to_silence_and_then_consumes_nothing() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 12]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);

        writer.set_paused(true);

        assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25]);
        assert_eq!(rendered(&mut renderer), [0.0, 0.0, 0.0]);
        assert_eq!(rendered(&mut renderer), [0.0, 0.0, 0.0]);
        assert_eq!(writer.frames_played(), 6);
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_resume_ramps_up_to_full_level() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 16]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25, 0.0]);

        writer.set_paused(false);

        assert_eq!(rendered(&mut renderer), [0.25, 0.5, 0.75]);
        assert_eq!(rendered(&mut renderer), [1.0, 1.0, 1.0]);
        assert_eq!(writer.frames_played(), 12);
    }

    #[test]
    fn a_fade_turns_around_from_where_the_gain_is() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 32]);
        assert_eq!(rendered(&mut renderer), [1.0]);

        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.75, 0.5]);
        writer.set_paused(false);
        assert_eq!(rendered(&mut renderer), [0.75]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.5, 0.25, 0.0, 0.0]);
    }

    #[test]
    fn a_fade_counts_frames_not_samples() {
        let (mut writer, mut renderer) = faded(32, 2, 8);
        writer.write(&[1.0, -1.0].repeat(5));
        assert_eq!(rendered(&mut renderer), [1.0, -1.0]);

        writer.set_paused(true);

        // Four frames are left of a fade of eight, so it is twice as steep.
        assert_eq!(rendered(&mut renderer), [0.75, -0.75, 0.5, -0.5]);
        assert_eq!(rendered(&mut renderer), [0.25, -0.25, 0.0, -0.0]);
        assert_eq!(writer.frames_played(), 5);
    }

    #[test]
    fn a_nearly_empty_ring_still_reaches_silence() {
        let (mut writer, mut renderer) = fading(8);
        writer.write(&[1.0; 6]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);

        writer.set_paused(true);

        assert_eq!(rendered(&mut renderer), [0.75, 0.5]);
        assert_eq!(rendered(&mut renderer), [0.25, 0.0, 0.0]);
        assert!(writer.is_drained());
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_pause_over_an_empty_ring_is_silent_at_once() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 2]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.0; 2]);
        assert_eq!(writer.take_underruns(), None);

        writer.write(&[1.0; 8]);

        assert_eq!(rendered(&mut renderer), [0.0; 2]);
        writer.set_paused(false);
        assert_eq!(rendered(&mut renderer), [0.25, 0.5]);
    }

    #[test]
    fn audio_that_has_not_sounded_is_neither_faded_out_nor_in() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 2]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.0; 2]);
        assert_eq!(writer.frames_played(), 0);

        writer.set_paused(false);

        assert_eq!(rendered(&mut renderer), [1.0; 2]);
    }

    #[test]
    fn audio_after_a_flush_starts_at_full_level() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 8]);
        assert_eq!(rendered(&mut renderer), [1.0]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25, 0.0]);

        writer.flush();
        writer.write(&[0.5; 4]);
        assert_eq!(rendered(&mut renderer), [0.0]);
        writer.set_paused(false);

        assert_eq!(rendered(&mut renderer), [0.5; 4]);
    }

    #[test]
    fn a_flush_ramps_old_audio_to_silence_then_new_audio_starts_at_full_level() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 12]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);

        writer.flush();
        writer.write(&[0.5, 0.6]);

        assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25]);
        assert_eq!(writer.frames_played(), 0);
        assert_eq!(rendered(&mut renderer), [0.0, 0.5, 0.6, 0.0]);
        assert_eq!(writer.frames_played(), 2);
        assert!(writer.is_drained());
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_flush_fade_counts_frames_not_samples() {
        let (mut writer, mut renderer) = faded(32, 2, 4);
        writer.write(&[1.0, -1.0].repeat(8));
        assert_eq!(rendered(&mut renderer), [1.0, -1.0]);

        writer.flush();

        assert_eq!(
            rendered(&mut renderer),
            [0.75, -0.75, 0.5, -0.5, 0.25, -0.25, 0.0, -0.0, 0.0]
        );
        assert!(writer.is_drained());
    }

    #[test]
    fn a_second_flush_during_a_fade_continues_down() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 12]);
        assert_eq!(rendered(&mut renderer), [1.0]);
        writer.flush();
        assert_eq!(rendered(&mut renderer), [0.75, 0.5]);

        writer.write(&[1.0; 4]);
        writer.flush();
        writer.write(&[0.5]);

        assert_eq!(rendered(&mut renderer), [0.25, 0.0, 0.5]);
        assert!(writer.is_drained());
    }

    #[test]
    fn a_flush_over_little_old_audio_still_reaches_silence() {
        let (mut writer, mut renderer) = fading(8);
        writer.write(&[1.0; 4]);
        assert_eq!(rendered(&mut renderer), [1.0; 2]);

        writer.flush();

        assert_eq!(rendered(&mut renderer), [0.5, 0.0, 0.0]);
        assert!(writer.is_drained());
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_flush_while_paused_is_silent() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 12]);
        assert_eq!(rendered(&mut renderer), [1.0]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25, 0.0]);

        writer.flush();

        assert_eq!(rendered(&mut renderer), [0.0; 4]);
        assert!(writer.is_drained());
    }

    #[test]
    fn a_flush_part_way_through_a_pause_continues_down() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 12]);
        assert_eq!(rendered(&mut renderer), [1.0]);
        writer.set_paused(true);
        assert_eq!(rendered(&mut renderer), [0.75, 0.5]);

        writer.flush();

        assert_eq!(rendered(&mut renderer), [0.25, 0.0, 0.0]);
        assert!(writer.is_drained());
    }

    #[test]
    fn audio_flushed_before_it_sounded_is_dropped_without_a_fade() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 8]);
        assert_eq!(rendered(&mut renderer), [1.0]);
        writer.flush();
        assert_eq!(rendered(&mut renderer), [0.75, 0.5, 0.25, 0.0]);
        writer.write(&[1.0; 8]);

        writer.flush();
        writer.write(&[0.5; 2]);

        assert_eq!(rendered(&mut renderer), [0.5; 2]);
    }

    #[test]
    fn a_silenced_callback_plays_nothing_more() {
        let (mut writer, mut renderer) = fading(4);
        writer.write(&[1.0; 8]);
        assert_eq!(rendered(&mut renderer), [1.0]);

        writer.silence();

        assert_eq!(rendered(&mut renderer), [0.0; 4]);
        assert_eq!(rendered(&mut renderer), [0.0; 4]);
        assert_eq!(writer.take_underruns(), None);
    }

    #[test]
    fn a_flush_discards_buffered_audio_but_not_what_follows_it() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        writer.flush();
        writer.write(&ramp(100, 4));
        let mut out = [9.0; 4];

        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(out.to_vec(), ramp(100, 4));
        assert_eq!(writer.frames_played(), 2);
        assert!(writer.is_drained());
    }

    #[test]
    fn frames_played_restarts_at_a_flush() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 4));
        let mut out = [0.0; 4];
        renderer.render(&mut out);
        assert_eq!(writer.frames_played(), 2);

        writer.flush();
        assert_eq!(writer.frames_played(), 0);
        writer.write(&ramp(1, 2));
        renderer.render(&mut out);
        assert_eq!(writer.frames_played(), 1);
    }

    #[test]
    fn write_accepts_whole_frames_up_to_the_free_space() {
        let (mut writer, _renderer) = stereo(2);

        assert_eq!(writer.write(&ramp(1, 3)), 1);
        assert_eq!(writer.write(&ramp(1, 6)), 1);
        assert_eq!(writer.write(&ramp(1, 2)), 0);
    }

    #[test]
    fn a_ring_with_a_partial_frame_of_space_is_never_given_part_of_a_frame() {
        let (mut writer, mut renderer) = faded(3, 2, 0);

        assert_eq!(writer.write(&ramp(1, 4)), 1);
        let mut out = [9.0; 4];
        renderer.render(&mut out);

        assert_eq!(out, [1.0, 2.0, 0.0, 0.0]);
        assert!(writer.is_drained());
    }

    #[test]
    fn an_odd_sized_device_buffer_gets_whole_frames_and_a_silent_tail() {
        let (mut writer, mut renderer) = stereo(8);
        writer.write(&ramp(1, 8));
        let mut out = [9.0; 5];

        assert_no_alloc(|| renderer.render(&mut out));

        assert_eq!(out, [1.0, 2.0, 3.0, 4.0, 0.0]);
    }
}

/// `loom` models of the flush and pause protocol over a `loom`-visible ring.
#[cfg(test)]
#[cfg(loom)]
mod loom_model {
    use loom::sync::Arc as LoomArc;
    use loom::sync::atomic::{AtomicU32, AtomicUsize};

    use super::*;

    /// `rtrb` 0.4.1 as `loom` sees it, ordering the two sides no more strongly: each stores only its
    /// own index, with release after it is done with the samples, and loads the other's with acquire
    /// before it touches them. The samples themselves are relaxed, so those indices are all that
    /// publishes them.
    #[derive(Clone)]
    struct ModelRing(LoomArc<ModelSlots>);

    struct ModelSlots {
        samples: Vec<AtomicU32>,
        /// Samples ever popped. Written by the reader.
        head: AtomicUsize,
        /// Samples ever pushed. Written by the writer.
        tail: AtomicUsize,
    }

    impl ModelRing {
        fn new(capacity: usize) -> Self {
            Self(LoomArc::new(ModelSlots {
                samples: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
                head: AtomicUsize::new(0),
                tail: AtomicUsize::new(0),
            }))
        }

        fn slot(&self, position: usize) -> &AtomicU32 {
            &self.0.samples[position % self.0.samples.len()]
        }
    }

    impl RingWriter for ModelRing {
        fn free(&self) -> usize {
            let tail = self.0.tail.load(Ordering::Relaxed);
            self.0.samples.len() - (tail - self.0.head.load(Ordering::Acquire))
        }

        fn push(&mut self, samples: &[f32]) -> usize {
            let count = samples.len().min(self.free());
            let tail = self.0.tail.load(Ordering::Relaxed);
            for (position, sample) in (tail..).zip(&samples[..count]) {
                self.slot(position)
                    .store(sample.to_bits(), Ordering::Relaxed);
            }
            self.0.tail.store(tail + count, Ordering::Release);
            count
        }
    }

    impl RingReader for ModelRing {
        fn available(&self) -> usize {
            let head = self.0.head.load(Ordering::Relaxed);
            self.0.tail.load(Ordering::Acquire) - head
        }

        fn pop_into(&mut self, out: &mut [f32]) -> usize {
            let count = out.len().min(self.available());
            let head = self.0.head.load(Ordering::Relaxed);
            for (position, sample) in (head..).zip(&mut out[..count]) {
                *sample = f32::from_bits(self.slot(position).load(Ordering::Relaxed));
            }
            self.0.head.store(head + count, Ordering::Release);
            count
        }

        fn skip(&mut self, count: usize) -> usize {
            let count = count.min(self.available());
            let head = self.0.head.load(Ordering::Relaxed);
            self.0.head.store(head + count, Ordering::Release);
            count
        }
    }

    /// A mono bridge at 1 kHz, so that it fades over `frames`.
    fn faded(
        ring: (ModelRing, ModelRing),
        frames: u64,
    ) -> (Writer<ModelRing>, Renderer<ModelRing>) {
        let rate = SampleRate::new(1_000).expect("non-zero");
        let length = FadeLength::new(Duration::from_millis(frames));
        bridge(ring, 1, rate, length)
    }

    /// Renders one device buffer; returns its audible samples.
    fn render(renderer: &mut Renderer<ModelRing>, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames];
        renderer.render(&mut out);
        out.into_iter().filter(|&sample| sample != 0.0).collect()
    }

    #[test]
    fn a_flush_never_mixes_old_and_new_audio_and_never_loses_new() {
        loom::model(|| {
            let ring = ModelRing::new(4);
            let (mut writer, mut renderer) = faded((ring.clone(), ring), 0);
            writer.write(&[1.0, 2.0]);

            let producer = loom::thread::spawn(move || {
                writer.flush();
                writer.write(&[10.0, 11.0]);
            });
            let mut buffers = vec![render(&mut renderer, 4)];
            producer.join().expect("the producer does not panic");
            buffers.push(render(&mut renderer, 4));

            for buffer in &buffers {
                let old = buffer.iter().any(|&sample| sample < 10.0);
                let new = buffer.iter().any(|&sample| sample >= 10.0);
                assert!(
                    !(old && new),
                    "one buffer mixed old and new audio: {buffers:?}"
                );
            }
            let played: Vec<f32> = buffers.concat();
            let new: Vec<f32> = played.iter().copied().filter(|&s| s >= 10.0).collect();
            assert_eq!(new, [10.0, 11.0], "played {played:?}");
        });
    }

    #[test]
    fn all_that_plays_from_before_a_flush_comes_first_and_ends_in_silence() {
        loom::model(|| {
            let ring = ModelRing::new(5);
            let (mut writer, mut renderer) = faded((ring.clone(), ring), 2);
            writer.write(&[1.0; 4]);
            let mut played = Vec::new();
            let mut render = |frames| {
                let mut out = vec![9.0; frames];
                renderer.render(&mut out);
                played.extend(out);
            };
            render(1);

            let producer = loom::thread::spawn(move || {
                writer.flush();
                writer.write(&[10.0]);
            });
            // One frame at a time until the flush is surely seen, so that some old audio is left.
            render(1);
            producer.join().expect("the producer does not panic");
            render(4);

            let new = played.iter().position(|&sample| sample >= 10.0);
            let (old, rest) = played.split_at(new.expect("new audio is never lost"));
            assert!(old.windows(2).all(|pair| pair[0] >= pair[1]), "{played:?}");
            assert_eq!(old.last(), Some(&0.0), "old audio was cut off: {played:?}");
            let audible: Vec<f32> = rest.iter().copied().filter(|&s| s != 0.0).collect();
            assert_eq!(audible, [10.0], "{played:?}");
        });
    }

    #[test]
    fn a_pause_loses_and_repeats_nothing() {
        loom::model(|| {
            let ring = ModelRing::new(4);
            let (mut writer, mut renderer) = faded((ring.clone(), ring), 0);
            writer.write(&[1.0, 2.0]);

            let producer = loom::thread::spawn(move || {
                writer.set_paused(true);
                writer.write(&[3.0]);
                writer.set_paused(false);
            });
            let mut played = render(&mut renderer, 1);
            played.extend(render(&mut renderer, 1));
            producer.join().expect("the producer does not panic");
            played.extend(render(&mut renderer, 4));

            assert_eq!(played, [1.0, 2.0, 3.0]);
        });
    }

    #[test]
    fn a_flush_followed_by_a_resume_plays_nothing_old() {
        loom::model(|| {
            let ring = ModelRing::new(4);
            let (mut writer, mut renderer) = faded((ring.clone(), ring), 0);
            writer.write(&[1.0, 2.0]);
            writer.set_paused(true);

            // Nothing is written between the two, as on a stop.
            let producer = loom::thread::spawn(move || {
                writer.flush();
                writer.set_paused(false);
            });
            let mut played = render(&mut renderer, 4);
            producer.join().expect("the producer does not panic");
            played.extend(render(&mut renderer, 4));

            assert_eq!(played, [0.0_f32; 0]);
        });
    }

    #[test]
    fn audio_written_between_a_flush_and_a_resume_is_all_that_plays() {
        loom::model(|| {
            let ring = ModelRing::new(4);
            let (mut writer, mut renderer) = faded((ring.clone(), ring), 0);
            writer.write(&[1.0, 2.0]);
            writer.set_paused(true);

            let producer = loom::thread::spawn(move || {
                writer.flush();
                writer.write(&[10.0]);
                writer.set_paused(false);
            });
            let mut played = render(&mut renderer, 4);
            producer.join().expect("the producer does not panic");
            played.extend(render(&mut renderer, 4));

            assert_eq!(played, [10.0]);
        });
    }
}
