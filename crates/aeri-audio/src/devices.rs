//! The connected output devices, and the watch that keeps the list up to date.

use std::any::Any;
use std::error::Error;
use std::sync::Arc;

use tokio::sync::watch;

/// An output device's id, as the platform spells it: CoreAudio's device UID, PipeWire's
/// `node.name`.
///
/// It lasts across restarts of the computer, but a USB device without a serial number gets
/// another on another port.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId(Arc<str>);

impl DeviceId {
    /// The id spelled `id`.
    #[must_use]
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    /// The platform's spelling.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An output device that is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// What a sink opens it by.
    pub id: DeviceId,
    /// What the platform calls it. Two devices may share one.
    pub name: Arc<str>,
}

/// The output devices connected at one moment, and which of them is the system default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    connected: Vec<Device>,
    /// An index into `connected`.
    default: Option<usize>,
}

impl Devices {
    /// `connected`, of which the one with the id `default` is the system default. A `default`
    /// that is not among them, as while the platform is still catching up with an unplugged
    /// device, leaves the list with none.
    #[must_use]
    pub fn new(connected: Vec<Device>, default: Option<&DeviceId>) -> Self {
        let default = default.and_then(|id| connected.iter().position(|device| device.id == *id));
        Self { connected, default }
    }

    /// Every connected device.
    #[must_use]
    pub fn connected(&self) -> &[Device] {
        &self.connected
    }

    /// The system default, when there is one.
    #[must_use]
    pub fn default_device(&self) -> Option<&Device> {
        self.connected.get(self.default?)
    }
}

/// The list of output devices, kept up to date for as long as this lives.
///
/// [`system`](Self::system) watches the platform's devices. A test sends lists of its own
/// through a [`watch`] channel and makes this from its receiver.
#[derive(Debug)]
pub struct DeviceWatch {
    /// `None` until [`system`](Self::system)'s watch is first asked for the devices.
    watching: Option<Watching>,
}

#[derive(Debug)]
struct Watching {
    devices: watch::Receiver<Devices>,
    /// Stops the platform's notices when dropped.
    _watcher: Option<Box<dyn Any + Send>>,
}

impl DeviceWatch {
    /// Watches this system's output devices, from the first time they are asked for: until
    /// then nothing reaches for the platform's audio, so a command that plays nothing neither
    /// waits for the audio server nor reports that there is none.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[must_use]
    pub const fn system() -> Self {
        Self { watching: None }
    }

    /// The devices connected now. The list is complete, except that it is empty while the
    /// platform's audio server cannot be reached.
    ///
    /// # Errors
    ///
    /// [`WatchError`] if the platform's devices cannot be watched; the next call tries again.
    pub fn current(&mut self) -> Result<Devices, WatchError> {
        let watching = match &mut self.watching {
            Some(watching) => watching,
            None => self.watching.insert(watch_system()?),
        };
        Ok(watching.devices.borrow().clone())
    }
}

// One function for every platform, so that mutation testing on one has no body it cannot compile.
fn watch_system() -> Result<Watching, WatchError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        use crate::coreaudio::watch_devices;
        #[cfg(target_os = "linux")]
        use crate::pipewire::watch_devices;

        let (devices, watcher) = watch_devices()?;
        Ok(Watching {
            devices,
            _watcher: Some(Box::new(watcher)),
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err(WatchError("this platform has no audio backend".into()))
    }
}

impl From<watch::Receiver<Devices>> for DeviceWatch {
    fn from(devices: watch::Receiver<Devices>) -> Self {
        Self {
            watching: Some(Watching {
                devices,
                _watcher: None,
            }),
        }
    }
}

/// Why the output devices cannot be watched.
#[derive(Debug, thiserror::Error)]
#[error("cannot watch the audio output devices")]
pub struct WatchError(#[source] pub(crate) Box<dyn Error + Send + Sync>);

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use super::*;

    fn device(id: &str) -> Device {
        Device {
            id: DeviceId::new(id),
            name: Arc::from(format!("{id} speakers")),
        }
    }

    #[test]
    fn the_default_is_the_connected_device_with_its_id() {
        let devices = Devices::new(vec![device("a"), device("b")], Some(&DeviceId::new("b")));

        assert_eq!(devices.default_device(), Some(&device("b")));
        assert_eq!(devices.connected(), [device("a"), device("b")]);
    }

    #[test]
    fn a_default_that_is_not_connected_is_none() {
        let devices = Devices::new(vec![device("a")], Some(&DeviceId::new("gone")));

        assert_eq!(devices.default_device(), None);
        assert_eq!(Devices::new(vec![device("a")], None).default_device(), None);
        assert_eq!(Devices::default().default_device(), None);
    }

    #[test]
    fn a_watch_follows_the_lists_sent_to_it() {
        let (sender, receiver) = watch::channel(Devices::default());
        let mut watching = DeviceWatch::from(receiver);
        let one = Devices::new(vec![device("a")], Some(&DeviceId::new("a")));

        sender.send_replace(one.clone());

        assert_eq!(watching.current().expect("a list is sent"), one);
    }
}
