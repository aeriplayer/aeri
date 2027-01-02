//! The playback engine: an actor that decodes a current track and a next slot into an output.
//!
//! One named thread owns all playback state. [`Engine`] is a cheap handle to it:
//! commands go in on a channel and are answered one by one; state comes out on a watch
//! channel. The engine knows two tracks, the one playing and an optional next, and nothing
//! about playlists. What happens to the owner's tracks is reported as
//! [`EngineEvent`]s on a channel the owner provides.
//!
//! A track that ends by itself runs into the next gaplessly, or overlaps it when a
//! [crossfade](Engine::set_crossfade) is set and the next is not offered as
//! [gapless](Transition::Gapless). Each track has its own `ReplayGain` chain; the mix of the
//! two, and everything after it, runs once.
//!
//! The `test-util` feature re-exports the fake output sink, for tests of code that drives
//! the real engine. It is for dev-dependencies only.

mod crossfade;
mod error;
mod event;
mod fade;
mod guard;
mod playback;
mod wait;

use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use aeri_audio::OutputSink;
use aeri_core::{PlaybackState, ReplayGainMode, Source, Track, Volume};
use aeri_decode::{DecodeError, Decoder};
use tokio::sync::{mpsc, oneshot, watch};

#[cfg(feature = "test-util")]
pub use aeri_audio::{FakeSink, FakeSinkObserver, SinkCall};
#[cfg(feature = "test-util")]
pub use aeri_decode::{FakeDecoder, fake_open, open as open_file};

pub use aeri_audio::{Device, DeviceId, DeviceWatch, Devices, FadeLength};

pub use crate::error::EngineError;
pub use crate::event::EngineEvent;
use crate::playback::{Command, Output, Playback, Published};

/// How a track is opened: [`aeri_decode::open`] in the engine you get from
/// [`spawn`](Engine::spawn), anything else through `spawn_with`.
pub type Opener = Box<dyn Fn(&Source) -> Opened + Send>;

/// What an [`Opener`] answers.
pub type Opened = Result<Box<dyn Decoder>, DecodeError>;

/// How the track in the slot comes in when the one before it ends by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Right after its last frame, whatever the crossfade is set to.
    Gapless,
    /// Over its end, for as long as [`Engine::set_crossfade`] says; gapless when that is zero.
    Crossfade,
}

/// The track for the engine's slot.
#[derive(Debug, Clone)]
pub struct Next {
    /// What to open and play.
    pub track: Arc<Track>,
    /// How it comes in after the current track.
    pub transition: Transition,
}

/// Commands may queue this deep before senders wait.
const COMMAND_QUEUE: usize = 32;

/// A cheap, cloneable handle to the playback thread.
///
/// When the last handle is dropped, the thread stops its output and exits, and the drop
/// waits for it. There is no shutdown method to forget.
#[derive(Debug, Clone)]
pub struct Engine {
    inner: Arc<Inner>,
    state: watch::Receiver<PlaybackState>,
    in_use: watch::Receiver<Option<Device>>,
}

#[derive(Debug)]
struct Inner {
    commands: Option<mpsc::Sender<Command>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Closing the channel is what tells the thread to exit, so it must happen first.
        drop(self.commands.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the playback thread panicked");
        }
    }
}

impl Engine {
    /// Starts the playback thread, which takes ownership of `sink`. Each output it opens is on
    /// the device of `devices` that [`set_device`](Self::set_device) chose, while that is
    /// connected, and otherwise on the system default of that moment; with neither there,
    /// opening fails with
    /// [`SinkError::NoDevice`](aeri_audio::SinkError::NoDevice). `fade` is how long `sink`
    /// takes to fade out a pause or a flush, so give a device sink a clone of it, which
    /// [`set_fade`](Self::set_fade) then changes for both. It is also how long the engine fades
    /// in after a seek and on a start part-way. After a pause the thread works on for that long,
    /// so that the published position is where the sound stopped, and before it closes the
    /// output it waits up to a quarter of a second for it to fall silent. Zero cuts.
    ///
    /// Events go to `events`, converted with `E::from`, so an owner can pass the sender of
    /// its own inbox. The channel is unbounded, so the playback thread never waits on a
    /// slow receiver. A dropped receiver is ignored.
    ///
    /// # Errors
    ///
    /// [`EngineError::Spawn`] if the operating system refuses a new thread.
    pub fn spawn<E>(
        sink: Box<dyn OutputSink>,
        devices: DeviceWatch,
        fade: FadeLength,
        events: mpsc::UnboundedSender<E>,
    ) -> Result<Self, EngineError>
    where
        E: From<EngineEvent> + Send + 'static,
    {
        Self::start(sink, devices, fade, events, Box::new(aeri_decode::open))
    }

    /// As [`spawn`](Self::spawn), opening tracks with `open`: for tests that need no audio files.
    ///
    /// # Errors
    ///
    /// As for [`spawn`](Self::spawn).
    #[cfg(feature = "test-util")]
    pub fn spawn_with<E>(
        sink: Box<dyn OutputSink>,
        devices: DeviceWatch,
        fade: Duration,
        events: mpsc::UnboundedSender<E>,
        open: Opener,
    ) -> Result<Self, EngineError>
    where
        E: From<EngineEvent> + Send + 'static,
    {
        Self::start(sink, devices, FadeLength::new(fade), events, open)
    }

    fn start<E>(
        sink: Box<dyn OutputSink>,
        devices: DeviceWatch,
        fade: FadeLength,
        events: mpsc::UnboundedSender<E>,
        open: Opener,
    ) -> Result<Self, EngineError>
    where
        E: From<EngineEvent> + Send + 'static,
    {
        let (commands, receiver) = mpsc::channel(COMMAND_QUEUE);
        let (publisher, state) = watch::channel(PlaybackState::Stopped);
        let (device_in_use, in_use) = watch::channel(None);
        let emit = Box::new(move |event: EngineEvent| {
            if events.send(E::from(event)).is_err() {
                tracing::debug!("nothing is listening for engine events");
            }
        });
        let thread = thread::Builder::new()
            .name("aeri-playback".into())
            .spawn(move || {
                let output = Output {
                    sink,
                    devices,
                    fade,
                };
                let latest = Published {
                    state: publisher,
                    device_in_use,
                };
                Playback::new(output, receiver, latest, emit, guard::opener(open)).run();
            })
            .map_err(EngineError::Spawn)?;
        Ok(Self {
            inner: Arc::new(Inner {
                commands: Some(commands),
                thread: Some(thread),
            }),
            state,
            in_use,
        })
    }

    /// Starts the playback thread on this platform's output devices, fading over `fade`
    /// as for [`spawn`](Self::spawn).
    ///
    /// # Errors
    ///
    /// [`EngineError::Spawn`] as for [`spawn`](Self::spawn). On platforms without a device sink, [`EngineError::Output`].
    pub fn with_default_output<E>(
        fade: Duration,
        events: mpsc::UnboundedSender<E>,
    ) -> Result<Self, EngineError>
    where
        E: From<EngineEvent> + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let fade = FadeLength::new(fade);
            let sink = aeri_audio::CoreAudioSink::new(fade.clone());
            Self::spawn(Box::new(sink), DeviceWatch::system(), fade, events)
        }
        #[cfg(target_os = "linux")]
        {
            let fade = FadeLength::new(fade);
            let sink = aeri_audio::PipeWireSink::new(fade.clone());
            Self::spawn(Box::new(sink), DeviceWatch::system(), fade, events)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            drop((fade, events));
            Err(EngineError::Output(aeri_audio::SinkError::NoDevice))
        }
    }

    /// Plays `track` now, replacing the current track and clearing the next slot.
    ///
    /// # Errors
    ///
    /// [`EngineError::Decode`] if the track cannot be opened, leaving playback as it was;
    /// [`EngineError::Output`] if the output cannot be opened for it, and
    /// [`EngineError::Devices`] if the output devices cannot be watched, both of which stop
    /// playback.
    pub async fn play(&self, track: Arc<Track>) -> Result<(), EngineError> {
        self.request(|reply| Command::Play { track, reply }).await
    }

    /// Plays `track` now from `at`, or from the nearest decodable point before it: the output
    /// starts at that position, so nothing from the start of the track is heard. A track that
    /// cannot seek there starts at the beginning. Otherwise as [`play`](Self::play).
    ///
    /// # Errors
    ///
    /// As for [`play`](Self::play).
    pub async fn play_from(&self, track: Arc<Track>, at: Duration) -> Result<(), EngineError> {
        self.request(|reply| Command::PlayFrom { track, at, reply })
            .await
    }

    /// Fills or clears the slot the engine takes when the current track ends, or when the
    /// crossfade out of it starts. Offering the same track again with another [`Transition`]
    /// changes how it comes in, until the slot is taken.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn set_next(&self, next: Option<Next>) -> Result<(), EngineError> {
        self.request(|reply| Command::SetNext { next, reply }).await
    }

    /// Holds playback where it is. Does nothing when stopped or already paused.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn pause(&self) -> Result<(), EngineError> {
        self.request(Command::Pause).await
    }

    /// Continues after [`pause`](Self::pause). Does nothing unless paused.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn resume(&self) -> Result<(), EngineError> {
        self.request(Command::Resume).await
    }

    /// Stops playback and discards buffered audio. The next slot is kept.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn stop(&self) -> Result<(), EngineError> {
        self.request(Command::Stop).await
    }

    /// Moves the track heard to the nearest decodable point at or before `to`.
    ///
    /// Until the first audible frame of a track taken from the slot, that is the track before
    /// it, and the one taken goes back in the slot: see
    /// [`PutBack`](EngineEvent::PutBack).
    ///
    /// # Errors
    ///
    /// [`EngineError::NotPlaying`] when stopped; [`EngineError::Decode`] when the track
    /// cannot seek there, in which case it continues from wherever the decoder is.
    pub async fn seek(&self, to: Duration) -> Result<(), EngineError> {
        self.request(|reply| Command::Seek { to, reply }).await
    }

    /// Sets the output volume. The change ramps in over the next block and is heard after
    /// the audio already buffered, about a quarter of a second.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn set_volume(&self, volume: Volume) -> Result<(), EngineError> {
        self.request(|reply| Command::SetVolume { volume, reply })
            .await
    }

    /// Chooses which `ReplayGain` value is applied, from the next track on and at once for
    /// the current one.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn set_replay_gain(&self, mode: ReplayGainMode) -> Result<(), EngineError> {
        self.request(|reply| Command::SetReplayGain { mode, reply })
            .await
    }

    /// Sets how long a track that ends by itself overlaps the next one, from then on; zero,
    /// the default, plays it gaplessly. While it is not zero the engine decodes that far ahead
    /// and holds it, and takes the next slot only when the overlap starts.
    ///
    /// The overlap is the shortest of `length`, what is left of the current track, and half of
    /// the next one when its length is known. Both tracks must have the same sample rate and
    /// channel count. Skipping and seeking do not crossfade.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn set_crossfade(&self, length: Duration) -> Result<(), EngineError> {
        self.request(|reply| Command::SetCrossfade { length, reply })
            .await
    }

    /// Sets how long pause, resume, stop, seek and skip take to fade, from the next fade on;
    /// zero cuts. A fade under way keeps its length. The sink follows when it was given the
    /// same [`FadeLength`].
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn set_fade(&self, length: Duration) -> Result<(), EngineError> {
        self.request(|reply| Command::SetFade { length, reply })
            .await
    }

    /// Chooses the device to play through, or the system default with `None`. The choice is
    /// kept while the device is not connected (see [`Devices::pick`]).
    ///
    /// A track that is playing or paused moves to the device at once and continues from the
    /// position heard, once any change of track still on its way through the output has been
    /// heard; one that cannot seek loses what was buffered. A paused track stays paused. If the
    /// device cannot be opened, playback stops with
    /// [`OutputFailed`](EngineEvent::OutputFailed).
    ///
    /// The devices are followed in the same way while a track plays or is paused: to a new
    /// system default, or back to the chosen device, once the list has stood for
    /// [`DeviceWatch::follow_after`]. Losing the device in use stops playback, with
    /// `OutputFailed`, and moves nothing.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn set_device(&self, chosen: Option<Device>) -> Result<(), EngineError> {
        self.request(|reply| Command::SetDevice { chosen, reply })
            .await
    }

    /// The connected output devices, from now on. The first call starts watching them, when
    /// nothing has been played yet.
    ///
    /// # Errors
    ///
    /// [`EngineError::Devices`] if the output devices cannot be watched;
    /// [`EngineError::Stopped`] if the playback thread has exited.
    pub async fn devices(&self) -> Result<watch::Receiver<Devices>, EngineError> {
        self.request(Command::Devices).await
    }

    /// Latest-value subscription to the device the output is open on, `None` while no output
    /// is open.
    #[must_use]
    pub fn device_in_use(&self) -> watch::Receiver<Option<Device>> {
        self.in_use.clone()
    }

    /// Latest-value subscription. A new subscriber sees the current state at once.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<PlaybackState> {
        self.state.clone()
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, EngineError>>) -> Command,
    ) -> Result<T, EngineError> {
        let commands = self.inner.commands.as_ref().ok_or(EngineError::Stopped)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(command(reply))
            .await
            .map_err(|_| EngineError::Stopped)?;
        response.await.map_err(|_| EngineError::Stopped)?
    }
}
