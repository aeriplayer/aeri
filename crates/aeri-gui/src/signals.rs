//! The signals that ask aeri to quit: SIGINT, as Ctrl-C sends, SIGTERM, as `kill` does, and
//! SIGHUP, as a closing terminal does. A SIGINT or SIGHUP that was ignored when aeri started stays
//! ignored.

use std::io;

use gpui_kit::App;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

/// Calls `quit` once one of the signals arrives. Once this has returned, those it listens for no
/// longer end the process, so `quit` is what must.
pub(crate) fn follow(quit: impl FnOnce(&App) + 'static, cx: &App) -> io::Result<()> {
    // Asked before listening, which would answer for itself.
    let interrupt_ignored = left_ignored("SIGINT", aeri_player::interrupt_ignored());
    let hangup_ignored = left_ignored("SIGHUP", aeri_player::hangup_ignored());
    // GPUI's executor drives no signals, so a thread of its own does.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    // Registered here, not on the thread, so that none is missed.
    let (mut interrupt, mut terminate, mut hangup) = {
        let _entered = runtime.enter();
        (
            (!interrupt_ignored)
                .then(|| signal(SignalKind::interrupt()))
                .transpose()?,
            signal(SignalKind::terminate())?,
            (!hangup_ignored)
                .then(|| signal(SignalKind::hangup()))
                .transpose()?,
        )
    };
    let (send, asked) = oneshot::channel();
    std::thread::Builder::new()
        .name("aeri-signals".to_owned())
        .spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    _ = async { interrupt.as_mut()?.recv().await }, if interrupt.is_some() => {}
                    _ = terminate.recv() => {}
                    _ = async { hangup.as_mut()?.recv().await }, if hangup.is_some() => {}
                }
            });
            // Nobody waits once aeri is quitting.
            let _ = send.send(());
        })?;
    cx.spawn(async move |cx| {
        if asked.await.is_ok() {
            cx.update(|cx| quit(cx));
        }
    })
    .detach();
    Ok(())
}

/// Whether to leave the signal `name` alone, given whether it was ignored at start. One that
/// cannot be told is left as it was: overriding what the caller may have set is the worse error.
fn left_ignored(name: &str, ignored: io::Result<bool>) -> bool {
    ignored.unwrap_or_else(|error| {
        tracing::warn!("{name} is left as it was: {error}");
        true
    })
}
