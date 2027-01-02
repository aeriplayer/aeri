//! PipeWire's output devices and the notices of them.
//!
//! A thread, `aeri-devices`, keeps a connection of its own: the registry gives each sink node as
//! it comes and goes, and the metadata object named `default` says which is the system default.
//! When the server goes, the list is emptied and the thread connects again until it is back.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pipewire as pw;
use pw::metadata::{Metadata, MetadataListener};
use pw::types::ObjectType;
use tokio::sync::watch;

use crate::devices::{Device, DeviceId, Devices, WatchError};

/// How long a watch waits before it connects to the server again.
const RETRY: Duration = Duration::from_secs(1);

/// The media classes a stream can play into.
const SINKS: [&str; 2] = ["Audio/Sink", "Audio/Duplex"];

/// The key of the `default` metadata that names the sink the user hears.
const DEFAULT_SINK: &str = "default.audio.sink";

/// What the registry and the default metadata have said so far.
#[derive(Debug, Default)]
struct Graph {
    /// The sinks by the server's number for them, which it may give to another object later.
    sinks: BTreeMap<u32, Device>,
    /// The `node.name` of the default sink.
    default: Option<String>,
}

impl Graph {
    /// Takes in the node `global`, if it is one that plays.
    fn node(&mut self, global: u32, property: impl Fn(&str) -> Option<String>) {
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
    fn property(&mut self, subject: u32, key: Option<&str>, value: Option<&str>) {
        if subject != 0 || key.is_some_and(|key| key != DEFAULT_SINK) {
            return;
        }
        self.default = value.and_then(default_name);
    }

    fn devices(&self) -> Devices {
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
fn publish(sender: &watch::Sender<Devices>, devices: Devices) {
    sender.send_if_modified(|published| {
        let changed = *published != devices;
        *published = devices;
        changed
    });
}

/// What one connection knows.
#[derive(Default)]
struct Session {
    graph: Graph,
    /// The `default` metadata, by its global number: the listener first, so that it goes first.
    metadata: Option<(u32, MetadataListener, Metadata)>,
    /// Whether the server has answered for everything there was on connecting. Until then the
    /// list is part of one, and is not sent on.
    complete: bool,
}

impl Session {
    /// Sends the list on, once it is a whole one.
    fn publish(&self, sender: &watch::Sender<Devices>) {
        if self.complete {
            publish(sender, self.graph.devices());
        }
    }

    /// Forgets the global `id`, whatever it was.
    fn remove(&mut self, id: u32) {
        self.graph.sinks.remove(&id);
        if self
            .metadata
            .as_ref()
            .is_some_and(|(global, ..)| *global == id)
        {
            self.metadata = None;
            self.graph.default = None;
        }
    }
}

type Ready = Rc<Cell<Option<mpsc::SyncSender<()>>>>;

/// Says, the first time, that the list is as complete as it can be for now.
fn signal(ready: &Ready) {
    if let Some(ready) = ready.take() {
        // A send fails only once the watch has stopped waiting.
        let _ = ready.send(());
    }
}

/// Connects, then runs the loop until the watch is stopped or the connection is lost.
fn listen(
    main_loop: &pw::main_loop::MainLoopRc,
    context: &pw::context::ContextRc,
    sender: &Rc<watch::Sender<Devices>>,
    ready: &Ready,
) -> Result<(), pw::Error> {
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let session = Rc::new(RefCell::new(Session::default()));

    // The first answer covers the globals, and the second the properties of the metadata
    // bound while the first was coming.
    let pending = Cell::new(core.sync(0)?);
    let bound = Cell::new(false);
    let _core_listener = core
        .add_listener_local()
        .done({
            let core = core.downgrade();
            let session = Rc::clone(&session);
            let sender = Rc::clone(sender);
            let ready = Rc::clone(ready);
            move |_, seq| {
                if seq != pending.get() {
                    return;
                }
                if !bound.replace(true)
                    && let Some(core) = core.upgrade()
                    && let Ok(next) = core.sync(0)
                {
                    pending.set(next);
                    return;
                }
                let mut session = session.borrow_mut();
                session.complete = true;
                session.publish(&sender);
                signal(&ready);
            }
        })
        .error({
            let main_loop = main_loop.downgrade();
            move |id, _, _, message| {
                // An error of the core itself is the end of the connection.
                if id == pw::core::PW_ID_CORE
                    && let Some(main_loop) = main_loop.upgrade()
                {
                    tracing::warn!(message, "lost the PipeWire server");
                    main_loop.quit();
                }
            }
        })
        .register();

    let _registry_listener = follow_globals(&registry, &session, sender);

    main_loop.run();
    Ok(())
}

/// Keeps the session's graph up to date with the globals that come and go.
fn follow_globals(
    registry: &pw::registry::RegistryRc,
    session: &Rc<RefCell<Session>>,
    sender: &Rc<watch::Sender<Devices>>,
) -> pw::registry::Listener {
    registry
        .add_listener_local()
        .global({
            let registry = registry.downgrade();
            let session = Rc::clone(session);
            let sender = Rc::clone(sender);
            move |global| {
                let property = |key: &str| {
                    global
                        .props
                        .and_then(|props| props.get(key))
                        .map(str::to_owned)
                };
                match global.type_ {
                    ObjectType::Node => {
                        let mut session = session.borrow_mut();
                        session.graph.node(global.id, property);
                        session.publish(&sender);
                    }
                    ObjectType::Metadata
                        if property("metadata.name").as_deref() == Some("default") =>
                    {
                        let Some(registry) = registry.upgrade() else {
                            return;
                        };
                        match registry.bind::<Metadata, _>(global) {
                            Ok(metadata) => {
                                let listener = follow_default(&metadata, &session, &sender);
                                session.borrow_mut().metadata =
                                    Some((global.id, listener, metadata));
                            }
                            Err(error) => {
                                tracing::warn!(%error, "cannot follow PipeWire's default sink");
                            }
                        }
                    }
                    _ => {}
                }
            }
        })
        .global_remove({
            let session = Rc::clone(session);
            let sender = Rc::clone(sender);
            move |id| {
                let mut session = session.borrow_mut();
                session.remove(id);
                session.publish(&sender);
            }
        })
        .register()
}

fn follow_default(
    metadata: &Metadata,
    session: &Rc<RefCell<Session>>,
    sender: &Rc<watch::Sender<Devices>>,
) -> MetadataListener {
    // Weak: the session owns the listener.
    let session = Rc::downgrade(session);
    let sender = Rc::clone(sender);
    metadata
        .add_listener_local()
        .property(move |subject, key, _, value| {
            if let Some(session) = session.upgrade() {
                let mut session = session.borrow_mut();
                session.graph.property(subject, key, value);
                session.publish(&sender);
            }
            0
        })
        .register()
}

/// The watch's thread: listens, and connects again whenever the server is lost.
fn run(
    sender: watch::Sender<Devices>,
    ready: mpsc::SyncSender<()>,
    stop: pw::channel::Receiver<()>,
) -> Result<(), pw::Error> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let stopped = Rc::new(Cell::new(false));
    let _stop = stop.attach(main_loop.loop_(), {
        let main_loop = main_loop.clone();
        let stopped = Rc::clone(&stopped);
        move |()| {
            stopped.set(true);
            main_loop.quit();
        }
    });
    let sender = Rc::new(sender);
    let ready: Ready = Rc::new(Cell::new(Some(ready)));
    let retry = main_loop.loop_().add_timer({
        let main_loop = main_loop.downgrade();
        move |_| {
            if let Some(main_loop) = main_loop.upgrade() {
                main_loop.quit();
            }
        }
    });

    while !stopped.get() {
        if let Err(error) = listen(&main_loop, &context, &sender, &ready) {
            tracing::debug!(%error, "cannot reach the PipeWire server");
        }
        if stopped.get() {
            break;
        }
        publish(&sender, Devices::default());
        signal(&ready);
        retry
            .update_timer(Some(RETRY), None)
            .into_result()
            .map_err(pw::Error::SpaError)?;
        main_loop.run();
    }
    Ok(())
}

/// The watch's thread, stopped and joined on drop.
pub(crate) struct Watcher {
    stop: pw::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Fails only when the loop has already stopped.
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the PipeWire device watch panicked");
        }
    }
}

pub(crate) fn watch_devices() -> Result<(watch::Receiver<Devices>, Watcher), WatchError> {
    let (sender, receiver) = watch::channel(Devices::default());
    let (ready, ready_rx) = mpsc::sync_channel(1);
    let (stop, stop_rx) = pw::channel::channel();
    let thread = thread::Builder::new()
        .name("aeri-devices".into())
        .spawn(move || {
            if let Err(error) = run(sender, ready, stop_rx) {
                tracing::error!(%error, "cannot watch PipeWire's devices");
            }
        })
        .map_err(|error| WatchError(Box::new(error)))?;
    if let Err(error) = ready_rx.recv_timeout(super::STARTUP) {
        tracing::warn!(%error, "PipeWire has not listed its devices yet");
    }
    let watcher = Watcher {
        stop,
        thread: Some(thread),
    };
    Ok((receiver, watcher))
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

    #[test]
    fn a_session_sends_its_list_only_once_it_is_whole() {
        let (sender, receiver) = watch::channel(Devices::default());
        let mut session = Session::default();
        sink(&mut session.graph, 31, "speakers");

        session.publish(&sender);
        assert_eq!(*receiver.borrow(), Devices::default());

        session.complete = true;
        session.publish(&sender);
        assert_eq!(*receiver.borrow(), session.graph.devices());
    }

    #[test]
    fn a_global_that_goes_takes_its_sink_with_it() {
        let mut session = Session::default();
        sink(&mut session.graph, 31, "speakers");
        sink(&mut session.graph, 32, "headphones");

        session.remove(31);

        assert_eq!(
            names(&session.graph.devices()),
            [("headphones", "headphones")]
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "runs PipeWire's main loop, which is C")]
    fn dropping_a_watch_stops_its_thread() {
        let (devices, watcher) = watch_devices().expect("the thread starts");

        drop(watcher);

        assert!(
            devices.has_changed().is_err(),
            "drop returned before the thread ended"
        );
    }
}
