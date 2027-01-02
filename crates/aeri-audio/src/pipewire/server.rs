//! The watch's thread, `aeri-devices`, and its connection of its own: the registry gives each
//! sink node as it comes and goes, and the metadata object named `default` says which is the
//! system default. When the server goes, the list is emptied and the thread connects again until
//! it is back.
//!
//! Everything here needs a running server to do more than start and stop.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pipewire as pw;
use pw::metadata::{Metadata, MetadataListener};
use pw::types::ObjectType;
use tokio::sync::watch;

use super::devices::{Graph, publish};
use crate::devices::{Devices, WatchError};

/// How long a watch waits before it connects to the server again.
const RETRY: Duration = Duration::from_secs(1);

/// What one connection knows.
#[derive(Default)]
struct Session {
    graph: Graph,
    /// The global number of the `default` metadata, while there is one.
    default_global: Option<u32>,
    /// Its listener and proxy: the listener first, so that it goes first.
    metadata: Option<(MetadataListener, Metadata)>,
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
        if self.default_global == Some(id) {
            self.default_global = None;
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
                                let mut session = session.borrow_mut();
                                session.default_global = Some(global.id);
                                session.metadata = Some((listener, metadata));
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
    thread: Option<JoinHandle<Result<(), pw::Error>>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Fails only when the loop has already stopped.
        let _ = self.stop.send(());
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(Err(error))) => tracing::error!(%error, "the PipeWire device watch failed"),
            Some(Err(_)) => tracing::error!("the PipeWire device watch panicked"),
            Some(Ok(Ok(()))) | None => {}
        }
    }
}

/// Why the watch's thread, which has ended, never listened.
fn setup_failure(ended: thread::Result<Result<(), pw::Error>>) -> WatchError {
    WatchError(match ended {
        Ok(Err(error)) => error.into(),
        _ => "the device watch's thread ended".into(),
    })
}

pub(crate) fn watch_devices() -> Result<(watch::Receiver<Devices>, Watcher), WatchError> {
    let (sender, receiver) = watch::channel(Devices::default());
    let (ready, ready_rx) = mpsc::sync_channel(1);
    let (stop, stop_rx) = pw::channel::channel();
    let thread = thread::Builder::new()
        .name("aeri-devices".into())
        .spawn(move || run(sender, ready, stop_rx))
        .map_err(|error| WatchError(Box::new(error)))?;
    match ready_rx.recv_timeout(super::STARTUP) {
        Ok(()) => {}
        // The thread ended before it could listen.
        Err(mpsc::RecvTimeoutError::Disconnected) => return Err(setup_failure(thread.join())),
        Err(error @ mpsc::RecvTimeoutError::Timeout) => {
            tracing::warn!(%error, "PipeWire has not listed its devices yet");
        }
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

    fn sink(graph: &mut Graph, global: u32, name: &str) {
        graph.node(global, |key| match key {
            "media.class" => Some("Audio/Sink".to_owned()),
            "node.name" => Some(name.to_owned()),
            _ => None,
        });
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

        let devices = session.graph.devices();
        let left: Vec<_> = devices
            .connected()
            .iter()
            .map(|device| device.id.as_str())
            .collect();
        assert_eq!(left, ["headphones"]);
    }

    /// A loop with no connection, so that it runs on a machine with no PipeWire at all.
    #[test]
    #[cfg_attr(miri, ignore = "runs PipeWire's main loop, which is C")]
    fn dropping_a_watch_stops_its_thread() {
        let (stop, stop_rx) = pw::channel::channel();
        let (done, done_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("test-devices".into())
            .spawn(move || {
                pw::init();
                let main_loop = pw::main_loop::MainLoopRc::new(None)?;
                let stopper = main_loop.clone();
                let _stop = stop_rx.attach(main_loop.loop_(), move |()| stopper.quit());
                main_loop.run();
                // The test waits for this only after the drop.
                let _ = done.send(());
                Ok(())
            })
            .expect("the thread starts");

        drop(Watcher {
            stop,
            thread: Some(thread),
        });

        assert!(
            done_rx.try_recv().is_ok(),
            "drop returned before the thread ended"
        );
    }

    #[test]
    fn the_default_is_forgotten_only_when_its_metadata_goes() {
        let mut session = Session {
            default_global: Some(40),
            ..Session::default()
        };
        sink(&mut session.graph, 31, "speakers");
        sink(&mut session.graph, 32, "headphones");
        session
            .graph
            .property(0, None, Some(r#"{"name":"speakers"}"#));
        let default = |session: &Session| {
            session
                .graph
                .devices()
                .default_device()
                .map(|device| device.id.as_str().to_owned())
        };

        session.remove(32);
        assert_eq!(default(&session).as_deref(), Some("speakers"));

        session.remove(40);
        assert_eq!(default(&session), None);
        assert_eq!(session.default_global, None);
    }

    #[test]
    fn the_watch_is_told_once_that_the_list_is_ready() {
        let (sender, receiver) = mpsc::sync_channel(2);
        let ready: Ready = Rc::new(Cell::new(Some(sender)));

        signal(&ready);
        signal(&ready);

        assert_eq!(receiver.try_iter().count(), 1);
    }

    #[test]
    fn a_watch_that_could_not_be_set_up_says_why() {
        let why = |ended| {
            let error = setup_failure(ended);
            std::error::Error::source(&error).map(ToString::to_string)
        };

        assert_eq!(
            why(Ok(Err(pw::Error::CreationFailed))),
            Some(pw::Error::CreationFailed.to_string())
        );
        assert_eq!(
            why(Ok(Ok(()))).as_deref(),
            Some("the device watch's thread ended")
        );
    }
}
