//! The signals that ask what aeri is doing to stop: SIGINT, as Ctrl-C sends, SIGTERM, as `kill`
//! does, and SIGHUP, as a closing terminal does.

use std::io;

use anyhow::{Context as _, Result};
use tokio::signal::unix::{Signal, SignalKind, signal};

/// The requests to stop, listened for from [`Self::listen`] on: one that arrives before anyone
/// waits is kept. They no longer end the process, even once this is dropped.
#[derive(Debug)]
pub(crate) struct StopRequests {
    interrupt: Option<Signal>,
    terminate: Signal,
    hangup: Option<Signal>,
}

impl StopRequests {
    /// A SIGINT or SIGHUP that was ignored when aeri started stays ignored.
    pub(crate) fn listen() -> Result<Self> {
        let listen = |kind| signal(kind).context("cannot listen for a request to stop");
        Ok(Self {
            interrupt: (!left_ignored("SIGINT", aeri_player::interrupt_ignored()))
                .then(|| listen(SignalKind::interrupt()))
                .transpose()?,
            terminate: listen(SignalKind::terminate())?,
            hangup: (!left_ignored("SIGHUP", aeri_player::hangup_ignored()))
                .then(|| listen(SignalKind::hangup()))
                .transpose()?,
        })
    }

    /// Returns at the next request.
    pub(crate) async fn next(&mut self) {
        tokio::select! {
            () = arrival(&mut self.interrupt) => {}
            _ = self.terminate.recv() => {}
            () = arrival(&mut self.hangup) => {}
        }
    }
}

/// Whether to leave the signal `name` alone, given whether it was ignored at start. One that
/// cannot be told is left as it was: overriding what the caller may have set is the worse error.
fn left_ignored(name: &str, ignored: io::Result<bool>) -> bool {
    ignored.unwrap_or_else(|error| {
        tracing::warn!("{name} is left as it was: {error}");
        true
    })
}

/// The next arrival of the signal listened for, or never when it is not.
async fn arrival(signal: &mut Option<Signal>) {
    match signal {
        Some(signal) => {
            signal.recv().await;
        }
        None => std::future::pending().await,
    }
}
