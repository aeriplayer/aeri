//! Measuring how loud tracks and albums are, for their `ReplayGain` values. It reads files and writes
//! nothing.
//!
//! Loudness is EBU R128, by `ebur128`, and the gain brings a track to -18 LUFS, the
//! `ReplayGain` 2.0 level. The peak is the largest sample, as `aeri_core::ReplayGain` defines
//! it. A mono track is measured as heard from both speakers.
//!
//! A scan runs on threads of its own, at most half the processor's cores, so that playing and
//! drawing go on undisturbed. One scan runs at a time and another waits. A [`Stopper`], or
//! dropping the future of [`Analyzer::measure`], ends a scan after the blocks then being decoded.

use std::fmt;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use aeri_core::{Source, Stopper, caught};
use aeri_decode::{DecodeError, Decoder};
use ebur128::{Channel, EbuR128, Mode};
use rayon::ThreadPoolBuilder;
use rayon::iter::{IntoParallelRefIterator as _, ParallelIterator as _};
use tokio::sync::{Semaphore, oneshot};

/// The loudness `ReplayGain` 2.0 brings a track to, in LUFS.
const REFERENCE_LUFS: f64 = -18.0;

/// How a track is opened: [`aeri_decode::open`], except in tests.
pub type Opener = Arc<dyn Fn(&Source) -> Result<Box<dyn Decoder>, DecodeError> + Send + Sync>;

/// Files to measure in one [`Analyzer::measure`], such as the tracks of an album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The files.
    pub files: Vec<PathBuf>,
    /// Whether to measure them together too, as one programme.
    pub together: bool,
}

/// What a [`Group`] measured.
#[derive(Debug)]
pub struct Measured {
    /// Each file's own values or error, in the group's order. `None` for a file the scan was
    /// stopped before it had measured.
    pub tracks: Vec<Option<Result<Loudness, MeasureError>>>,
    /// The values of all the files as one programme: the loudness over all their audio, and the
    /// largest of their peaks. `None` when the group did not ask for them, or a file was not
    /// measured.
    pub together: Option<Loudness>,
}

/// What one track, or several together, measured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// The gain that brings the track to the reference level, in decibels. `0.0` for a track
    /// too quiet or short to have a loudness.
    pub gain_db: f64,
    /// The largest sample magnitude, where full scale is `1.0`.
    pub peak: f64,
}

/// Why one file could not be measured.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MeasureError {
    /// The file could not be opened or decoded.
    #[error(transparent)]
    Decode(#[from] DecodeError),

    /// The audio has a shape loudness is not defined for here.
    #[error("cannot measure the loudness of {channels} channels at {rate} Hz")]
    Shape {
        /// How many channels.
        channels: u16,
        /// Frames per second.
        rate: u32,
    },
}

/// Why a scan gave no results at all.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ScanError {
    /// The operating system refused the scan its threads.
    #[error("cannot start the threads that measure loudness: {reason}")]
    Threads {
        /// What it said.
        reason: String,
    },

    /// The scan ended without an answer.
    #[error("the loudness scan stopped without an answer; please report it")]
    Lost,
}

/// Measures tracks. Clones take turns with each other.
#[derive(Clone)]
pub struct Analyzer {
    open: Opener,
    turn: Arc<Semaphore>,
}

impl fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Analyzer").finish_non_exhaustive()
    }
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    /// An analyzer of the files aeri decodes.
    #[must_use]
    pub fn new() -> Self {
        Self::with_opener(Arc::new(aeri_decode::open))
    }

    /// An analyzer that opens tracks with `open`: for tests.
    #[must_use]
    pub fn with_opener(open: Opener) -> Self {
        Self {
            open,
            turn: Arc::new(Semaphore::new(1)),
        }
    }

    /// Measures each file of each of `groups` and answers in their order. A file that cannot be
    /// read, or that panics its decoder, is that file's error, and the scan goes on.
    ///
    /// Waits first for a scan that is running, and calls `begin` once it is this scan's turn.
    /// What `begin` gives is called after each file, measured or not, and dropped when the scan
    /// ends, however it ends. Both run on the scan's threads and must wait for nothing. Asking
    /// `stopper` to stop ends the scan with what it had measured.
    ///
    /// # Errors
    ///
    /// [`ScanError`] when there are no results at all.
    ///
    /// # Panics
    ///
    /// Never: the semaphore is not closed.
    pub async fn measure<F: Fn() + Send + Sync>(
        &self,
        groups: Vec<Group>,
        stopper: Stopper,
        begin: impl FnOnce() -> F + Send + 'static,
    ) -> Result<Vec<Measured>, ScanError> {
        let turn = Arc::clone(&self.turn)
            .acquire_owned()
            .await
            .expect("the semaphore is never closed");
        let cores = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let pool = ThreadPoolBuilder::new()
            .num_threads(threads_for(cores))
            .thread_name(|index| format!("aeri-analysis-{index}"))
            .build()
            .map_err(|error| ScanError::Threads {
                reason: error.to_string(),
            })?;
        let (answer, answered) = oneshot::channel();
        let open = Arc::clone(&self.open);
        // The pool's threads end once this has run.
        pool.spawn(move || {
            let _turn = turn;
            // A panic that left this closure would abort: the pool has no handler. Nothing of
            // the scan is used after one.
            let measured = caught(|| {
                let file_done = begin();
                let halted = || answer.is_closed() || stopper.stop_requested();
                groups
                    .par_iter()
                    .map(|group| measure_group(&open, group, &halted, &file_done))
                    .collect()
            });
            if let Ok(measured) = measured {
                // Nobody to tell when the future was dropped just now.
                answer.send(measured).ok();
            }
        });
        answered.await.map_err(|_| ScanError::Lost)
    }
}

/// Half of `cores`, and at least one, so that playing and drawing go on undisturbed.
fn threads_for(cores: usize) -> usize {
    (cores / 2).max(1)
}

/// What one file of a group measured, with its meter if the group is to be combined.
type Kept = Result<(Loudness, Option<EbuR128>), MeasureError>;

/// What `group` measures, as far as `halted` let it.
fn measure_group(
    open: &Opener,
    group: &Group,
    halted: &(dyn Fn() -> bool + Sync),
    file_done: &(dyn Fn() + Sync),
) -> Measured {
    let files: Vec<_> = group
        .files
        .par_iter()
        .map(|path| {
            let measured = measure_file(open, path, halted)?;
            file_done();
            // A meter holds some hundreds of kilobytes, so it is kept only to be combined.
            Some(measured.map(|(own, meter)| (own, group.together.then_some(meter))))
        })
        .collect();
    let together = together(&files);
    Measured {
        tracks: files
            .into_iter()
            .map(|file| file.map(|measured| measured.map(|(own, _)| own)))
            .collect(),
        together,
    }
}

/// The values of `files` as one programme, when each was measured and kept its meter.
fn together(files: &[Option<Kept>]) -> Option<Loudness> {
    let mut meters = Vec::with_capacity(files.len());
    let mut peak = 0.0_f64;
    for file in files {
        let (own, meter) = file.as_ref()?.as_ref().ok()?;
        meters.push(meter.as_ref()?);
        peak = peak.max(own.peak);
    }
    let lufs = EbuR128::loudness_global_multiple(meters.into_iter()).ok()?;
    Some(Loudness {
        gain_db: gain_db(lufs),
        peak,
    })
}

/// The gain that brings `lufs` to the reference level. Silence, and less than one 400 ms block,
/// measure as minus infinity and get none.
fn gain_db(lufs: f64) -> f64 {
    if lufs.is_finite() {
        REFERENCE_LUFS - lufs
    } else {
        0.0
    }
}

/// What the file at `path` measures and the meter that measured it, or `None` when `halted` said
/// to go no further.
fn measure_file(
    open: &Opener,
    path: &Path,
    halted: &dyn Fn() -> bool,
) -> Option<Result<(Loudness, EbuR128), MeasureError>> {
    // A panic leaves only this file's own decoder and meter half-changed, and both are dropped.
    caught(|| loudness(open, path, halted).transpose())
        .unwrap_or_else(|reason| Some(Err(DecodeError::Panicked { reason }.into())))
}

fn loudness(
    open: &Opener,
    path: &Path,
    halted: &dyn Fn() -> bool,
) -> Result<Option<(Loudness, EbuR128)>, MeasureError> {
    if halted() {
        return Ok(None);
    }
    let mut decoder = open(&Source::File(path.to_owned()))?;
    let spec = decoder.spec();
    let (channels, rate) = (spec.channels.get(), spec.sample_rate.get());
    let shape = |_| MeasureError::Shape { channels, rate };
    let mut meter =
        EbuR128::new(channels.into(), rate, Mode::I.union(Mode::SAMPLE_PEAK)).map_err(shape)?;
    for (index, channel) in (0..).zip(layout(channels)) {
        meter.set_channel(index, *channel).map_err(shape)?;
    }
    while let Some(block) = decoder.next_block()? {
        if halted() {
            return Ok(None);
        }
        meter.add_frames_f32(block).map_err(shape)?;
    }
    let lufs = meter.loudness_global().map_err(shape)?;
    let mut peak = 0.0_f64;
    for index in 0..u32::from(channels) {
        peak = peak.max(meter.sample_peak(index).map_err(shape)?);
    }
    let own = Loudness {
        gain_db: gain_db(lufs),
        peak,
    };
    Ok(Some((own, meter)))
}

/// Where the channels are that `ebur128` would otherwise place wrongly: a lone channel is heard
/// from both speakers, and FLAC's order for seven and eight channels is not the order it assumes.
/// Up to six, its own order is FLAC's.
fn layout(channels: u16) -> &'static [Channel] {
    use Channel::{Center, DualMono, Left, Mm090, Mm135, Mp090, Mp135, Mp180, Right, Unused};
    match channels {
        1 => &[DualMono],
        // FL FR FC LFE BC SL SR.
        7 => &[Left, Right, Center, Unused, Mp180, Mp090, Mm090],
        // FL FR FC LFE BL BR SL SR.
        8 => &[Left, Right, Center, Unused, Mp135, Mm135, Mp090, Mm090],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use aeri_core::{Channels, ReplayGain, SampleRate, StreamSpec};

    use super::*;

    /// A second of a tone on one channel of several, silence on the rest.
    struct OneChannel {
        spec: StreamSpec,
        block: Vec<f32>,
        given: bool,
    }

    impl Decoder for OneChannel {
        fn spec(&self) -> StreamSpec {
            self.spec
        }

        fn duration(&self) -> Option<std::time::Duration> {
            None
        }

        fn replay_gain(&self) -> ReplayGain {
            ReplayGain::default()
        }

        fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
            Ok((!std::mem::replace(&mut self.given, true)).then_some(&self.block))
        }

        fn seek(&mut self, _: std::time::Duration) -> Result<std::time::Duration, DecodeError> {
            Err(DecodeError::Seek("a test tone does not seek"))
        }
    }

    fn gain_of(channels: u16, sounding: u16) -> f64 {
        let open: Opener = Arc::new(move |_| {
            let block = (0..48_000_u16)
                .flat_map(|frame| {
                    // A square wave: exact without a math function.
                    let sample = if frame / 24 % 2 == 0 { 0.25 } else { -0.25 };
                    (0..channels).map(move |at| if at == sounding { sample } else { 0.0 })
                })
                .collect();
            Ok(Box::new(OneChannel {
                spec: StreamSpec {
                    sample_rate: SampleRate::new(48_000).expect("non-zero"),
                    channels: Channels::new(channels).expect("non-zero"),
                },
                block,
                given: false,
            }))
        });
        measure_file(&open, Path::new("tone"), &|| false)
            .expect("nothing halted it")
            .expect("it is measured")
            .0
            .gain_db
    }

    #[test]
    fn a_scan_takes_half_the_cores_and_at_least_one() {
        let taken: Vec<_> = [1, 2, 3, 8, 11].map(threads_for).into();

        assert_eq!(taken, [1, 1, 1, 4, 5]);
    }

    #[test]
    fn an_analyzer_says_what_it_is() {
        assert_eq!(format!("{:?}", Analyzer::new()), "Analyzer { .. }");
    }

    #[test]
    fn every_channel_of_seven_and_eight_counts_but_the_low_frequency_one() {
        for channels in [7, 8] {
            let front = gain_of(channels, 0);
            for sounding in 0..channels {
                let gain = gain_of(channels, sounding);
                if sounding == 3 {
                    assert!(gain.abs() < 1e-9, "{channels}: the LFE is left out");
                } else {
                    // A side channel weighs 1.41, which is 1.5 dB.
                    assert!(
                        (front - gain).abs() < 1.6,
                        "{channels} channels, channel {sounding}: {gain} against {front}"
                    );
                }
            }
        }
    }
}
