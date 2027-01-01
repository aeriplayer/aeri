//! The signals that ask aeri to quit: SIGINT, as Ctrl-C sends, SIGTERM, as `kill` does, and
//! SIGHUP, as a closing terminal does.

use std::io;

use gpui_kit::App;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

/// Calls `quit` once one of the signals arrives. They no longer end the process once this has
/// returned, so `quit` is what must.
pub(crate) fn follow(quit: impl FnOnce(&App) + 'static, cx: &App) -> io::Result<()> {
    // GPUI's executor drives no signals, so a thread of its own does.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    // Registered here, not on the thread, so that none is missed.
    let (mut interrupt, mut terminate, mut hangup) = {
        let _entered = runtime.enter();
        (
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
            signal(SignalKind::hangup())?,
        )
    };
    let (send, asked) = oneshot::channel();
    std::thread::Builder::new()
        .name("aeri-signals".to_owned())
        .spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    _ = interrupt.recv() => {}
                    _ = terminate.recv() => {}
                    _ = hangup.recv() => {}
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
