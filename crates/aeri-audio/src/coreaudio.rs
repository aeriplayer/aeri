//! [`OutputSink`] on macOS, through CoreAudio's output unit for one device.
//!
//! `configure` asks the device it is told to open for the source rate. If the device does not
//! switch, it keeps its rate and the output unit converts; the sink still reports the requested spec
//! as negotiated, because it can always consume it. aeri never takes the device in hog mode, so
//! other applications keep their audio. Why the device stayed at its rate is logged: a rate it does
//! not offer at `info` (Bluetooth headphones offer 24 and 48 kHz only), a rate it offers but refused
//! at `warn`.
//!
//! A listener watches the device. Once it has gone, every `write` returns `SinkError::DeviceLost`
//! until the next `configure`. Its render callback may stop, so a full ring alone would look like
//! back-pressure for ever.
//!
//! The unit is the one for a specific device even when that device is the system default: the
//! default output unit would follow the default elsewhere.

mod devices;

use std::fmt;

use aeri_core::StreamSpec;
use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::macos_helpers::{
    AliveListener, get_available_sample_rates, get_device_name, set_device_sample_rate,
};
use coreaudio::audio_unit::render_callback::{Args, data};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};

use crate::bridge::{FadeLength, Writer, device_bridge};
use crate::{DeviceId, OutputSink, SinkError};

pub(crate) use devices::watch_devices;

/// `kAudioOutputUnitProperty_CurrentDevice` of `AudioToolbox/AudioOutputUnit.h`.
const CURRENT_DEVICE: u32 = 2000;

/// Plays through one of the system's output devices.
///
/// [`configure`](OutputSink::configure) switches the device to the requested sample rate
/// when it offers it; otherwise CoreAudio converts. It never takes the device
/// exclusively, so other apps keep playing.
#[derive(Debug)]
pub struct CoreAudioSink {
    stream: Option<Stream>,
    /// How long a pause or a flush takes to fade out, and a resume to fade in.
    fade: FadeLength,
}

impl CoreAudioSink {
    /// A sink with no output open; [`configure`](OutputSink::configure) opens it. Pausing,
    /// resuming and flushing fade over `fade`; zero cuts.
    #[must_use]
    pub fn new(fade: FadeLength) -> Self {
        Self { stream: None, fade }
    }

    fn stream(&mut self) -> Result<&mut Stream, SinkError> {
        self.stream.as_mut().ok_or(SinkError::NotConfigured)
    }
}

struct Stream {
    writer: Writer<rtrb::Producer<f32>>,
    device: Box<dyn Liveness>,
    /// Open for as long as the stream is; `None` only in tests, which have no device.
    _unit: Option<AudioUnit>,
}

/// Whether a stream's device is still there.
trait Liveness: Send {
    fn is_alive(&self) -> bool;
}

impl Liveness for AliveListener {
    fn is_alive(&self) -> bool {
        Self::is_alive(self)
    }
}

/// Listens for `device` going away.
///
/// CoreAudio calls the listener on a thread of its own, never the render thread.
fn watch(device: u32) -> Result<Box<AliveListener>, SinkError> {
    // Boxed before it registers: CoreAudio keeps the listener's address, so it must not move.
    let mut listener = Box::new(AliveListener::new(device));
    listener.register().map_err(|error| SinkError::DeviceLost {
        source: Box::new(error),
    })?;
    Ok(listener)
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream")
            .field("writer", &self.writer)
            .finish_non_exhaustive()
    }
}

impl OutputSink for CoreAudioSink {
    fn configure(
        &mut self,
        device: &DeviceId,
        requested: StreamSpec,
    ) -> Result<StreamSpec, SinkError> {
        self.stream = None;
        let device = devices::object_id(device).ok_or_else(|| SinkError::DeviceLost {
            source: format!("the device {} is not connected", device.as_str()).into(),
        })?;
        let listener = watch(device)?;
        let rate = requested.sample_rate.get();
        if let Err(error) = set_device_sample_rate(device, f64::from(rate)) {
            report_kept_rate(device, rate, error);
        }

        let refused = |error: coreaudio::Error| SinkError::FormatRefused {
            requested,
            source: Box::new(error),
        };
        let mut unit = unit_for(device).map_err(refused)?;
        unit.set_stream_format(
            StreamFormat {
                sample_rate: f64::from(rate),
                sample_format: SampleFormat::F32,
                flags: LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED,
                channels: u32::from(requested.channels.get()),
            },
            Scope::Input,
            Element::Output,
        )
        .map_err(refused)?;

        let (writer, mut renderer) = device_bridge(requested, self.fade.clone());
        unit.set_render_callback(move |args: Args<data::Interleaved<f32>>| {
            renderer.render(args.data.buffer);
            Ok(())
        })
        .map_err(refused)?;
        unit.start().map_err(refused)?;

        self.stream = Some(Stream {
            writer,
            device: listener,
            _unit: Some(unit),
        });
        Ok(requested)
    }

    fn write(&mut self, interleaved: &[f32]) -> Result<usize, SinkError> {
        let Stream { writer, device, .. } = self.stream()?;
        if !device.is_alive() {
            // The unit may render on, here or on another device: it gets nothing more to play.
            writer.silence();
            return Err(SinkError::DeviceLost {
                source: "CoreAudio reports that the device is no longer alive".into(),
            });
        }
        if let Some(underruns) = writer.take_underruns() {
            tracing::warn!(underruns = underruns.get(), "audio output ran dry");
        }
        Ok(writer.write(interleaved))
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(stream) = &self.stream {
            stream.writer.set_paused(paused);
        }
    }

    fn flush(&mut self) {
        if let Some(stream) = &mut self.stream {
            // A fade would still play what is buffered.
            if !stream.device.is_alive() {
                stream.writer.silence();
            }
            stream.writer.flush();
        }
    }

    fn frames_played(&self) -> u64 {
        self.stream
            .as_ref()
            .map_or(0, |stream| stream.writer.frames_played())
    }

    fn is_drained(&self) -> bool {
        self.stream
            .as_ref()
            .is_none_or(|stream| stream.writer.is_drained())
    }
}

/// An initialized output unit bound to `device`.
fn unit_for(device: u32) -> Result<AudioUnit, coreaudio::Error> {
    let mut unit = AudioUnit::new_uninitialized(IOType::HalOutput)?;
    unit.set_property(
        CURRENT_DEVICE,
        Scope::Global,
        Element::Output,
        Some(&device),
    )?;
    unit.initialize()?;
    Ok(unit)
}

/// Logs why the device stayed at its own rate. A rate the device does not offer
/// is routine, so it is `info`; a rate it offers but would not switch to is a `warn`.
fn report_kept_rate(device: u32, rate: u32, error: coreaudio::Error) {
    let name = get_device_name(device).unwrap_or_else(|_| "the output device".to_owned());
    let ranges = get_available_sample_rates(device).unwrap_or_default();
    let offered = ranges
        .iter()
        .map(|range| {
            let (low, high) = (
                format!("{:.0}", range.mMinimum),
                format!("{:.0}", range.mMaximum),
            );
            if low == high {
                low
            } else {
                format!("{low}-{high}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let wanted = f64::from(rate);
    if ranges
        .iter()
        .any(|range| (range.mMinimum..=range.mMaximum).contains(&wanted))
    {
        tracing::warn!(
            device = %name, offered, rate, %error,
            "the device offers the stream's rate but did not switch to it; CoreAudio converts"
        );
    } else {
        tracing::info!(
            device = %name, offered, rate,
            "the device does not offer the stream's rate; CoreAudio converts"
        );
    }
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use aeri_core::{Channels, SampleRate};

    use super::*;
    use crate::bridge::Renderer;

    impl Liveness for Arc<AtomicBool> {
        fn is_alive(&self) -> bool {
            self.load(Ordering::SeqCst)
        }
    }

    /// A sink as `configure` leaves it, with the device's presence and the callback's
    /// renderer handed to the test instead.
    fn open_sink() -> (
        CoreAudioSink,
        Arc<AtomicBool>,
        Renderer<rtrb::Consumer<f32>>,
    ) {
        fading_sink(Duration::ZERO)
    }

    /// [`open_sink`], fading over `fade`.
    fn fading_sink(
        fade: Duration,
    ) -> (
        CoreAudioSink,
        Arc<AtomicBool>,
        Renderer<rtrb::Consumer<f32>>,
    ) {
        let spec = StreamSpec {
            sample_rate: SampleRate::new(48_000).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        };
        let fade = FadeLength::new(fade);
        let (writer, renderer) = device_bridge(spec, fade.clone());
        let alive = Arc::new(AtomicBool::new(true));
        let stream = Stream {
            writer,
            device: Box::new(Arc::clone(&alive)),
            _unit: None,
        };
        (
            CoreAudioSink {
                stream: Some(stream),
                fade,
            },
            alive,
            renderer,
        )
    }

    #[test]
    fn a_device_that_goes_away_is_lost_for_good() {
        let (mut sink, alive, _renderer) = open_sink();
        assert_eq!(sink.write(&[0.0; 2]).expect("the device is there"), 1);

        alive.store(false, Ordering::SeqCst);

        assert!(matches!(
            sink.write(&[0.0; 2]),
            Err(SinkError::DeviceLost { .. })
        ));
        assert!(
            matches!(sink.write(&[]), Err(SinkError::DeviceLost { .. })),
            "an empty write still says so"
        );
    }

    #[test]
    fn nothing_buffered_is_played_once_the_loss_is_reported() {
        let (mut sink, alive, mut renderer) = open_sink();
        assert_eq!(sink.write(&[1.0; 4]).expect("the device is there"), 2);
        alive.store(false, Ordering::SeqCst);
        assert!(sink.write(&[]).is_err());

        let mut out = [9.0; 4];
        renderer.render(&mut out);

        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn a_lost_device_plays_nothing_more_even_with_fades_on() {
        for noticed_by_a_flush in [false, true] {
            let (mut sink, alive, mut renderer) = fading_sink(Duration::from_millis(100));
            assert_eq!(sink.write(&[1.0; 8]).expect("the device is there"), 4);
            renderer.render(&mut [0.0; 2]);
            alive.store(false, Ordering::SeqCst);

            if noticed_by_a_flush {
                sink.flush();
            } else {
                assert!(sink.write(&[]).is_err());
            }

            let mut out = [9.0; 4];
            renderer.render(&mut out);
            assert_eq!(out, [0.0; 4], "noticed by a flush: {noticed_by_a_flush}");
        }
    }
}
