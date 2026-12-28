//! The files the system asks aeri to open. macOS gives an application the files of "Open with" as
//! URLs, not as arguments.

use std::path::PathBuf;

use gpui_kit::{App, Application};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use url::Url;

use crate::commands::{Command, Commands};

/// What aeri was asked to open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Opened {
    pub(crate) paths: Vec<PathBuf>,
    /// What was asked for and is no file, each with why.
    pub(crate) left_out: Vec<String>,
}

impl Opened {
    /// Adds the files of the URLs that already wait in `urls`.
    pub(crate) fn add_waiting(&mut self, urls: &mut UnboundedReceiver<Vec<String>>) {
        while let Ok(asked) = urls.try_recv() {
            self.add_urls(asked);
        }
    }

    /// Adds the file of each of `urls`.
    pub(crate) fn add_urls(&mut self, urls: Vec<String>) {
        for url in urls {
            match file(&url) {
                Ok(path) => self.paths.push(path),
                Err(why) => self.left_out.push(format!("{url} cannot be opened: {why}")),
            }
        }
    }
}

/// The path `url` names on this computer.
fn file(url: &str) -> Result<PathBuf, String> {
    let url = Url::parse(url).map_err(|error| error.to_string())?;
    if url.scheme() != "file" {
        return Err("it is not a file".to_owned());
    }
    url.to_file_path()
        .map_err(|()| "it is not a file on this computer".to_owned())
}

/// The URLs the system asks `application` to open, from before it starts until it quits. They
/// wait until they are taken, and are dropped with the receiver.
pub(crate) fn receive(application: &Application) -> UnboundedReceiver<Vec<String>> {
    let (send, urls) = unbounded_channel();
    application.on_open_urls(move |opened| {
        if send.send(opened).is_err() {
            tracing::debug!("aeri cannot start, so what it was asked to open is dropped");
        }
    });
    urls
}

/// Opens what `urls` receives, what already waits there first, and then calls `opened`.
pub(crate) fn follow(
    mut urls: UnboundedReceiver<Vec<String>>,
    commands: Commands,
    opened: impl Fn(&mut App) + 'static,
    cx: &App,
) {
    cx.spawn(async move |cx| {
        while let Some(asked) = urls.recv().await {
            let mut request = Opened::default();
            request.add_urls(asked);
            cx.update(|cx| {
                commands.send(Command::Open(request), cx);
                opened(cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests;
