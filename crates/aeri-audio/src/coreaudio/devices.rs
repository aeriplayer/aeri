//! CoreAudio's output devices and their notices.
//!
//! The listener is given a channel that is never freed: `AudioObjectRemovePropertyListener`
//! does not promise that no call is still under way when it returns. One watch lasts as long as
//! the process, so this leaks a few bytes once.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Arc;

use coreaudio::audio_unit::Scope;
use coreaudio::audio_unit::macos_helpers::{
    get_audio_device_ids_for_scope, get_default_device_id, get_device_name,
};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertyScope,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyStreams, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
};
use objc2_core_foundation::{CFRetained, CFString};
use tokio::sync::watch;

use crate::devices::{Device, DeviceId, Devices, WatchError};

/// The system object, whose properties are the list of devices and the default one.
const SYSTEM: AudioObjectID = kAudioObjectSystemObject.cast_unsigned();

/// The properties of [`SYSTEM`] that change the list.
const WATCHED: [AudioObjectPropertySelector; 2] = [
    kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyDefaultOutputDevice,
];

const fn address(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Each device that can play, with CoreAudio's number for it, which lasts only while it is
/// connected. A device that answers nothing, as while it is going away, is left out.
fn outputs() -> Vec<(AudioObjectID, Device)> {
    let ids = get_audio_device_ids_for_scope(Scope::Global).unwrap_or_else(|error| {
        tracing::warn!(%error, "could not list the audio devices");
        Vec::new()
    });
    ids.into_iter()
        .filter(|&id| plays(id))
        .filter_map(|id| {
            let uid = uid(id)?;
            let name = get_device_name(id).ok()?;
            let device = Device {
                id: DeviceId::new(uid),
                name: Arc::from(name),
            };
            Some((id, device))
        })
        .collect()
}

/// CoreAudio's number for the device with the UID `id`, while it is connected.
pub(super) fn object_id(id: &DeviceId) -> Option<AudioObjectID> {
    outputs()
        .into_iter()
        .find_map(|(object, device)| (device.id == *id).then_some(object))
}

/// Whether `device` has any output stream.
#[expect(unsafe_code, reason = "CoreAudio's properties are read through C")]
fn plays(device: AudioObjectID) -> bool {
    let address = address(kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput);
    let mut size = 0_u32;
    // SAFETY: `address` and `size` are live locals of the types the call reads and writes,
    // and there is no qualifier.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
        )
    };
    status == 0 && size > 0
}

#[expect(unsafe_code, reason = "CoreAudio's properties are read through C")]
fn uid(device: AudioObjectID) -> Option<String> {
    let address = address(
        kAudioDevicePropertyDeviceUID,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut uid: *const CFString = ptr::null();
    let mut size = u32::try_from(size_of_val(&uid)).ok()?;
    // SAFETY: `address` and `size` are live locals, and `size` is the size of `uid`, into which
    // the call writes one `CFStringRef`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut uid).cast(),
        )
    };
    let uid = NonNull::new(uid.cast_mut()).filter(|_| status == 0)?;
    // SAFETY: the caller of `kAudioDevicePropertyDeviceUID` owns the string it is given.
    let uid = unsafe { CFRetained::from_raw(uid) };
    Some(uid.to_string())
}

fn snapshot() -> Devices {
    let outputs = outputs();
    // With no device, the default is `kAudioObjectUnknown`, which none of them is.
    let default = get_default_device_id(false).and_then(|default| {
        outputs
            .iter()
            .find_map(|(id, device)| (*id == default).then(|| device.id.clone()))
    });
    let connected = outputs.into_iter().map(|(_, device)| device).collect();
    Devices::new(connected, default.as_ref())
}

/// Reads the devices under the channel's lock, so that of two calls at once the later list wins.
fn publish(devices: &watch::Sender<Devices>) {
    devices.send_if_modified(|published| {
        let now = snapshot();
        let changed = *published != now;
        *published = now;
        changed
    });
}

/// CoreAudio calls this on a thread of its own, never the render thread.
#[expect(unsafe_code, reason = "CoreAudio calls its listeners through C")]
unsafe extern "C-unwind" fn changed(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    devices: *mut c_void,
) -> i32 {
    // SAFETY: `devices` is the pointer `watch_devices` registered, to a sender it never frees.
    let devices = unsafe { &*devices.cast::<watch::Sender<Devices>>() };
    publish(devices);
    0
}

/// The registered listeners, removed on drop.
#[derive(Debug)]
pub(crate) struct Watcher {
    devices: &'static watch::Sender<Devices>,
    registered: Vec<AudioObjectPropertySelector>,
}

impl Watcher {
    #[expect(unsafe_code, reason = "CoreAudio's listeners are registered through C")]
    fn register(&mut self, selector: AudioObjectPropertySelector) -> Result<(), WatchError> {
        let address = address(selector, kAudioObjectPropertyScopeGlobal);
        // SAFETY: `address` is a live local that the call copies, `changed` is what the proc
        // type says, and the pointer it is given is to a `'static` sender.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                SYSTEM,
                NonNull::from(&address),
                Some(changed),
                ptr::from_ref(self.devices).cast_mut().cast(),
            )
        };
        if status != 0 {
            return Err(WatchError(
                format!("CoreAudio refused a listener with status {status}").into(),
            ));
        }
        self.registered.push(selector);
        Ok(())
    }
}

impl Drop for Watcher {
    #[expect(unsafe_code, reason = "CoreAudio's listeners are removed through C")]
    fn drop(&mut self) {
        for &selector in &self.registered {
            let address = address(selector, kAudioObjectPropertyScopeGlobal);
            // SAFETY: the same object, address, proc and pointer as `register` gave.
            let status = unsafe {
                AudioObjectRemovePropertyListener(
                    SYSTEM,
                    NonNull::from(&address),
                    Some(changed),
                    ptr::from_ref(self.devices).cast_mut().cast(),
                )
            };
            if status != 0 {
                tracing::debug!(status, "CoreAudio kept a device listener");
            }
        }
    }
}

pub(crate) fn watch_devices() -> Result<(watch::Receiver<Devices>, Watcher), WatchError> {
    let (sender, receiver) = watch::channel(Devices::default());
    let mut watcher = Watcher {
        devices: Box::leak(Box::new(sender)),
        registered: Vec::new(),
    };
    for selector in WATCHED {
        watcher.register(selector)?;
    }
    publish(watcher.devices);
    Ok((receiver, watcher))
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(miri, ignore = "asks CoreAudio, which is C")]
    fn the_watch_lists_the_devices_that_can_play_with_the_default_among_them() {
        let (devices, _watcher) = watch_devices().expect("CoreAudio takes a listener");
        let devices = devices.borrow().clone();

        for device in devices.connected() {
            assert!(!device.id.as_str().is_empty(), "{device:?}");
            assert!(object_id(&device.id).is_some(), "{device:?}");
        }
        // A machine without a device has no default, and one with any has one.
        assert_eq!(
            devices.default_device().is_some(),
            !devices.connected().is_empty()
        );
        assert_eq!(object_id(&DeviceId::new("no such device")), None);
    }
}
