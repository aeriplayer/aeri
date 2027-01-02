//! The connected output devices, and the watch that keeps the list up to date.

use std::any::Any;
use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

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

/// An output device: one that is connected, or the one the user has chosen, as it was then.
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

    /// The connected device that `chosen` is: the one with its id, or failing that the one with
    /// its name, when only one device has it. A USB device without a serial number has another
    /// id on another port.
    #[must_use]
    pub fn find(&self, chosen: &Device) -> Option<&Device> {
        let mut same_name = self
            .connected
            .iter()
            .filter(|device| device.name == chosen.name);
        self.connected
            .iter()
            .find(|device| device.id == chosen.id)
            .or_else(|| same_name.next().filter(|_| same_name.next().is_none()))
    }

    /// The device to play through: `chosen` while it is connected, as [`find`](Self::find) says,
    /// and otherwise the system default.
    #[must_use]
    pub fn pick(&self, chosen: Option<&Device>) -> Option<&Device> {
        chosen
            .and_then(|chosen| self.find(chosen))
            .or_else(|| self.default_device())
    }
}

/// The list of output devices, kept up to date for as long as this lives.
///
/// [`system`](Self::system) watches the platform's devices. A test sends lists of its own
/// through a [`watch`] channel and makes this from its receiver.
pub struct DeviceWatch {
    state: State,
    /// As [`follow_after`](Self::follow_after) says.
    follow_after: Duration,
}

/// Unplugging the device in use also changes the system default, and the two notices can come in
/// either order.
const FOLLOW_AFTER: Duration = Duration::from_millis(500);

enum State {
    /// Not asked for the devices yet.
    Idle(Start),
    Watching(Watching),
}

type Start = Box<dyn FnMut() -> Result<Watching, WatchError> + Send>;

#[derive(Debug)]
struct Watching {
    devices: watch::Receiver<Devices>,
    /// Stops the platform's notices when dropped.
    _watcher: Option<Box<dyn Any + Send>>,
}

impl Watching {
    /// A list that something else keeps up to date.
    fn over(devices: watch::Receiver<Devices>) -> Self {
        Self {
            devices,
            _watcher: None,
        }
    }
}

impl fmt::Debug for DeviceWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.state {
            State::Idle(_) => f.write_str("DeviceWatch(idle)"),
            State::Watching(watching) => f.debug_tuple("DeviceWatch").field(watching).finish(),
        }
    }
}

impl DeviceWatch {
    /// Watches this system's output devices, from the first time they are asked for: until
    /// then nothing reaches for the platform's audio, so a command that plays nothing neither
    /// waits for the audio server nor reports that there is none.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[must_use]
    pub fn system() -> Self {
        Self::new(State::Idle(Box::new(watch_system)))
    }

    fn new(state: State) -> Self {
        Self {
            state,
            follow_after: FOLLOW_AFTER,
        }
    }

    /// How long a change of the lists has to stand before playback follows it to another
    /// device. Losing the device in use is acted on at once.
    #[must_use]
    pub fn follow_after(&self) -> Duration {
        self.follow_after
    }

    /// This watch, followed after `wait` instead: for tests, which cannot depend on the clock.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn following_after(mut self, wait: Duration) -> Self {
        self.follow_after = wait;
        self
    }

    /// A watch that calls `start` for its lists when they are first asked for: for tests of
    /// when that is.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn starting_with(
        mut start: impl FnMut() -> watch::Receiver<Devices> + Send + 'static,
    ) -> Self {
        Self::new(State::Idle(Box::new(move || Ok(Watching::over(start())))))
    }

    /// The devices connected, from now on: the receiver's value is the list of the moment. The
    /// list is complete, except that it is empty while the platform's audio server cannot be
    /// reached.
    ///
    /// # Errors
    ///
    /// [`WatchError`] if the platform's devices cannot be watched; the next call tries again.
    pub fn subscribe(&mut self) -> Result<watch::Receiver<Devices>, WatchError> {
        let devices = match &mut self.state {
            State::Watching(watching) => watching.devices.clone(),
            State::Idle(start) => {
                let watching = start()?;
                let devices = watching.devices.clone();
                self.state = State::Watching(watching);
                devices
            }
        };
        Ok(devices)
    }

    /// The devices connected now, as [`subscribe`](Self::subscribe) says.
    ///
    /// # Errors
    ///
    /// As for [`subscribe`](Self::subscribe).
    pub fn current(&mut self) -> Result<Devices, WatchError> {
        Ok(self.subscribe()?.borrow().clone())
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
        Self::new(State::Watching(Watching::over(devices)))
    }
}

/// Why the output devices cannot be watched.
#[derive(Debug, thiserror::Error)]
#[error("cannot watch the audio output devices")]
pub struct WatchError(#[source] pub(crate) Box<dyn Error + Send + Sync>);

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use proptest::collection::hash_map;
    use proptest::prelude::*;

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

    fn named(id: &str, name: &str) -> Device {
        Device {
            id: DeviceId::new(id),
            name: Arc::from(name),
        }
    }

    #[test]
    fn the_chosen_device_is_found_by_its_id_whatever_it_is_called_now() {
        let devices = Devices::new(
            vec![named("a", "Speakers"), named("b", "DAC")],
            Some(&DeviceId::new("a")),
        );

        assert_eq!(
            devices.pick(Some(&named("b", "Speakers"))),
            Some(&named("b", "DAC"))
        );
    }

    #[test]
    fn a_device_with_another_id_is_found_by_a_name_only_one_has() {
        let devices = Devices::new(
            vec![named("a", "Speakers"), named("port2", "DAC")],
            Some(&DeviceId::new("a")),
        );
        let chosen = named("port1", "DAC");

        assert_eq!(devices.find(&chosen), Some(&named("port2", "DAC")));
        assert_eq!(devices.pick(Some(&chosen)), Some(&named("port2", "DAC")));
    }

    #[test]
    fn a_name_two_devices_share_picks_the_default() {
        let devices = Devices::new(
            vec![named("a", "DAC"), named("b", "DAC"), named("c", "Speakers")],
            Some(&DeviceId::new("c")),
        );
        let chosen = named("gone", "DAC");

        assert_eq!(devices.find(&chosen), None);
        assert_eq!(devices.pick(Some(&chosen)), Some(&named("c", "Speakers")));
    }

    #[test]
    fn with_no_choice_or_none_connected_the_default_is_picked() {
        let devices = Devices::new(vec![named("a", "Speakers")], Some(&DeviceId::new("a")));

        assert_eq!(devices.pick(None), Some(&named("a", "Speakers")));
        assert_eq!(
            devices.pick(Some(&named("gone", "DAC"))),
            Some(&named("a", "Speakers"))
        );
        assert_eq!(Devices::default().pick(Some(&named("gone", "DAC"))), None);
    }

    /// Few ids and names, so that they meet often.
    fn any_device() -> impl Strategy<Value = Device> {
        ("[a-e]", "[x-z]").prop_map(|(id, name)| named(&id, &name))
    }

    proptest! {
        #[test]
        fn a_connected_id_wins_then_a_name_only_one_has_and_else_the_default(
            connected in hash_map("[a-e]", "[x-z]", 0..5),
            default in "[a-e]",
            chosen in any_device(),
        ) {
            let connected: Vec<Device> =
                connected.iter().map(|(id, name)| named(id, name)).collect();
            let devices = Devices::new(connected, Some(&DeviceId::new(default)));
            let by_id = devices.connected().iter().find(|device| device.id == chosen.id);
            let mut by_name = devices.connected().iter().filter(|device| device.name == chosen.name);
            let only_by_name = by_name.next().filter(|_| by_name.next().is_none());

            prop_assert_eq!(devices.find(&chosen), by_id.or(only_by_name));
            prop_assert_eq!(
                devices.pick(Some(&chosen)),
                by_id.or(only_by_name).or_else(|| devices.default_device())
            );
        }
    }

    #[test]
    fn a_watch_starts_once_and_only_when_first_asked() {
        let (sender, receiver) = watch::channel(Devices::default());
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&starts);
        let mut watching = DeviceWatch::starting_with(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            receiver.clone()
        });
        assert_eq!(starts.load(Ordering::Relaxed), 0);
        assert_eq!(format!("{watching:?}"), "DeviceWatch(idle)");

        let mut devices = watching.subscribe().expect("it starts");
        sender.send_replace(Devices::new(vec![device("a")], None));

        assert_eq!(devices.borrow_and_update().connected(), [device("a")]);
        assert_eq!(
            watching.current().expect("started").connected(),
            [device("a")]
        );
        assert_eq!(starts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_change_is_followed_after_half_a_second_unless_a_test_says_otherwise() {
        let watching = DeviceWatch::from(watch::channel(Devices::default()).1);
        assert_eq!(watching.follow_after(), Duration::from_millis(500));

        let at_once = watching.following_after(Duration::ZERO);
        assert_eq!(at_once.follow_after(), Duration::ZERO);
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
