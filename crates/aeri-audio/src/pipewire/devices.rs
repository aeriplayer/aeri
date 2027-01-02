//! What PipeWire's registry and default metadata say, turned into the list of devices.

use std::collections::BTreeMap;

use pipewire as pw;
use tokio::sync::watch;

use crate::devices::{Device, DeviceId, Devices};

/// The media classes a stream can play into.
const SINKS: [&str; 2] = ["Audio/Sink", "Audio/Duplex"];

/// The key of the `default` metadata that names the sink the user hears.
const DEFAULT_SINK: &str = "default.audio.sink";

/// What the registry and the default metadata have said so far.
#[derive(Debug, Default)]
pub(super) struct Graph {
    /// The sinks by the server's number for them, which it may give to another object later.
    pub(super) sinks: BTreeMap<u32, Device>,
    /// The `node.name` of the default sink.
    pub(super) default: Option<String>,
}

impl Graph {
    /// Takes in the node `global`, if it is one that plays.
    pub(super) fn node(&mut self, global: u32, property: impl Fn(&str) -> Option<String>) {
        let class = property(*pw::keys::MEDIA_CLASS);
        if !class.is_some_and(|class| SINKS.contains(&class.as_str())) {
            return;
        }
        let Some(id) = property(*pw::keys::NODE_NAME) else {
            return;
        };
        let name = property(*pw::keys::NODE_DESCRIPTION).unwrap_or_else(|| id.clone());
        let device = Device {
            id: DeviceId::new(id),
            name: name.into(),
        };
        self.sinks.insert(global, device);
    }

    /// Takes in a property of the `default` metadata. No key means every property has gone,
    /// and no value that this one has.
    pub(super) fn property(&mut self, subject: u32, key: Option<&str>, value: Option<&str>) {
        if subject != 0 || key.is_some_and(|key| key != DEFAULT_SINK) {
            return;
        }
        self.default = value.and_then(default_name);
    }

    pub(super) fn devices(&self) -> Devices {
        let default = self.default.as_deref().map(DeviceId::new);
        Devices::new(self.sinks.values().cloned().collect(), default.as_ref())
    }
}

/// The node name in the value of a default, which is JSON such as `{"name":"alsa_output.usb"}`.
fn default_name(value: &str) -> Option<String> {
    let parsed = serde_json::from_str::<serde_json::Value>(value);
    let name = parsed
        .as_ref()
        .ok()
        .and_then(|value| value.get("name")?.as_str());
    if name.is_none() {
        tracing::warn!(value, "PipeWire's default sink is not a name aeri can read");
    }
    name.map(str::to_owned)
}

/// Sends `devices` on, if they differ from what was last sent.
pub(super) fn publish(sender: &watch::Sender<Devices>, devices: Devices) {
    sender.send_if_modified(|published| {
        let changed = *published != devices;
        *published = devices;
        changed
    });
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use super::*;

    fn node(graph: &mut Graph, global: u32, properties: &[(&str, &str)]) {
        graph.node(global, |key| {
            properties
                .iter()
                .find_map(|&(name, value)| (name == key).then(|| value.to_owned()))
        });
    }

    fn sink(graph: &mut Graph, global: u32, name: &str) {
        node(
            graph,
            global,
            &[("media.class", "Audio/Sink"), ("node.name", name)],
        );
    }

    fn names(devices: &Devices) -> Vec<(&str, &str)> {
        devices
            .connected()
            .iter()
            .map(|device| (device.id.as_str(), &*device.name))
            .collect()
    }

    #[test]
    fn the_devices_are_the_sink_nodes_named_by_their_description() {
        let mut graph = Graph::default();

        node(
            &mut graph,
            31,
            &[
                ("media.class", "Audio/Sink"),
                ("node.name", "alsa_output.usb"),
                ("node.description", "FiiO K5 Pro"),
            ],
        );
        node(
            &mut graph,
            32,
            &[("media.class", "Audio/Duplex"), ("node.name", "pro.audio")],
        );
        node(
            &mut graph,
            33,
            &[("media.class", "Audio/Source"), ("node.name", "microphone")],
        );
        node(&mut graph, 34, &[("media.class", "Audio/Sink")]);

        assert_eq!(
            names(&graph.devices()),
            [
                ("alsa_output.usb", "FiiO K5 Pro"),
                ("pro.audio", "pro.audio")
            ]
        );
    }

    #[test]
    fn the_default_is_the_sink_the_metadata_names() {
        let mut graph = Graph::default();
        sink(&mut graph, 31, "speakers");
        sink(&mut graph, 32, "headphones");
        let default = |graph: &Graph| {
            graph
                .devices()
                .default_device()
                .map(|device| device.id.clone())
        };
        assert_eq!(default(&graph), None);

        graph.property(
            0,
            Some("default.audio.sink"),
            Some(r#"{ "name": "headphones" }"#),
        );
        graph.property(0, Some("default.audio.source"), Some(r#"{"name":"mic"}"#));
        graph.property(
            7,
            Some("default.audio.sink"),
            Some(r#"{"name":"speakers"}"#),
        );
        assert_eq!(default(&graph), Some(DeviceId::new("headphones")));

        graph.property(0, Some("default.audio.sink"), None);
        assert_eq!(default(&graph), None);

        graph.property(
            0,
            Some("default.audio.sink"),
            Some(r#"{"name":"speakers"}"#),
        );
        graph.property(0, None, None);
        assert_eq!(default(&graph), None);
    }

    #[test]
    fn a_default_that_is_no_name_is_none() {
        assert_eq!(default_name("speakers"), None);
        assert_eq!(default_name(r#"{"id":4}"#), None);
        assert_eq!(default_name(r#"{"name":"a\"b"}"#).as_deref(), Some("a\"b"));
    }

    #[test]
    fn a_list_is_sent_on_only_when_it_differs() {
        let (sender, mut receiver) = watch::channel(Devices::default());
        let mut graph = Graph::default();
        sink(&mut graph, 31, "speakers");

        publish(&sender, Devices::default());
        assert!(!receiver.has_changed().expect("the sender is here"));

        publish(&sender, graph.devices());
        assert!(receiver.has_changed().expect("the sender is here"));
        assert_eq!(*receiver.borrow_and_update(), graph.devices());
    }
}
