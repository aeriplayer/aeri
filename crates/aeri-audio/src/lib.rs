//! Audio output: the [`OutputSink`] trait the engine writes to, its implementations, and the
//! [`DeviceWatch`] of the output devices the engine picks from.
//!
//! The only crate permitted to contain `unsafe` (`docs/ARCHITECTURE.md`). Each use opts in
//! on its item.
//!
//! The `test-util` feature adds [`FakeSink`], an in-memory sink for tests of code that
//! drives one. It is for dev-dependencies only.

mod bridge;
#[cfg(target_os = "macos")]
mod coreaudio;
mod devices;
#[cfg(any(test, feature = "test-util"))]
mod fake;
#[cfg(test)]
mod no_alloc;
#[cfg(target_os = "linux")]
mod pipewire;
mod sink;
mod sync;

pub use bridge::FadeLength;
#[cfg(target_os = "macos")]
pub use coreaudio::CoreAudioSink;
#[cfg(target_os = "linux")]
pub use pipewire::PipeWireSink;

pub use devices::{Device, DeviceId, DeviceWatch, Devices, WatchError};

#[cfg(any(test, feature = "test-util"))]
pub use fake::{FakeSink, FakeSinkObserver, SinkCall};
pub use sink::{OutputSink, SinkError};
