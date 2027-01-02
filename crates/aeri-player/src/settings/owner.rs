//! The thread that owns `config.toml`: the only [`ConfigFile`] for it, so that no save is
//! refused because of another, and the only place that waits for its disk.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use aeri_script::{Fallbacks, Format};
use tokio::sync::{mpsc, oneshot, watch};

use super::{Loaded, Parsed, SettingsChange, SettingsError, SettingsState, parse};
use crate::config_file::ConfigFile;
use crate::error::PlayerError;
use crate::message::{Message, Reply};

#[derive(Debug)]
enum Request {
    Change(SettingsChange, Reply<()>),
    Reload(Reply<()>),
}

/// The handle of the settings thread. Dropping it waits for what has been asked of the thread.
#[derive(Debug, Clone)]
pub(crate) struct SettingsThread(Arc<Handle>);

#[derive(Debug)]
struct Handle {
    requests: Option<Sender<Request>>,
    thread: Option<JoinHandle<()>>,
    /// The table the player started with, which only a restart changes.
    fallbacks: Fallbacks,
    state: watch::Receiver<SettingsState>,
    /// The format in use and its text, which change without a restart.
    files: watch::Receiver<(Format, String)>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the settings thread panicked");
        }
    }
}

impl SettingsThread {
    /// Starts the thread, which tells the player thread, through `player`, what it can take
    /// up while aeri runs.
    pub(crate) fn spawn(
        loaded: Loaded,
        player: mpsc::UnboundedSender<Message>,
    ) -> io::Result<Self> {
        let Loaded { path, file, parsed } = loaded;
        let (state_sender, state) = watch::channel(SettingsState {
            saved: parsed.values.clone(),
            running: parsed.values.clone(),
            problem: None,
        });
        let (files_sender, files) =
            watch::channel((parsed.files.clone(), parsed.values.files_format.clone()));
        let owner = Owner {
            path,
            file,
            fallbacks: parsed.fallbacks.clone(),
            state: state_sender,
            files: files_sender,
            player,
        };
        let (requests, receiver) = channel();
        let thread = thread::Builder::new()
            .name("aeri-settings".into())
            .spawn(move || owner.run(&receiver))?;
        Ok(Self(Arc::new(Handle {
            requests: Some(requests),
            thread: Some(thread),
            fallbacks: parsed.fallbacks,
            state,
            files,
        })))
    }

    pub(crate) fn fallbacks(&self) -> Fallbacks {
        self.0.fallbacks.clone()
    }

    /// How long pause, resume, stop, seek and skip take to fade now.
    pub(crate) fn fade(&self) -> Duration {
        self.0.state.borrow().running.fade()
    }

    /// How long a track that ends by itself overlaps the next now; zero is gapless.
    pub(crate) fn crossfade(&self) -> Duration {
        self.0.state.borrow().running.crossfade()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<SettingsState> {
        self.0.state.clone()
    }

    pub(crate) fn files(&self) -> Format {
        self.0.files.borrow().0.clone()
    }

    pub(crate) fn files_format(&self) -> String {
        self.0.files.borrow().1.clone()
    }

    pub(crate) async fn change(&self, change: SettingsChange) -> Result<(), PlayerError> {
        self.request(|reply| Request::Change(change, reply)).await
    }

    pub(crate) async fn reload(&self) -> Result<(), PlayerError> {
        self.request(Request::Reload).await
    }

    async fn request(&self, request: impl FnOnce(Reply<()>) -> Request) -> Result<(), PlayerError> {
        let (reply, response) = oneshot::channel();
        self.0
            .requests
            .as_ref()
            .and_then(|requests| requests.send(request(reply)).ok())
            .ok_or(PlayerError::Stopped)?;
        response.await.map_err(|_| PlayerError::Stopped)?
    }
}

struct Owner {
    path: PathBuf,
    file: ConfigFile,
    /// The running table, which parses a new format.
    fallbacks: Fallbacks,
    state: watch::Sender<SettingsState>,
    files: watch::Sender<(Format, String)>,
    /// The player thread's inbox. It is unbounded, so that playback never waits for this
    /// thread, nor this thread for it.
    player: mpsc::UnboundedSender<Message>,
}

impl Owner {
    /// Answers requests until every handle is gone and none is waiting.
    fn run(mut self, requests: &Receiver<Request>) {
        while let Ok(request) = requests.recv() {
            let (result, reply) = match request {
                Request::Change(change, reply) => (self.change(change), reply),
                Request::Reload(reply) => {
                    self.reload();
                    (Ok(()), reply)
                }
            };
            // Nobody waits for the answer, so the log is where a failed save is told.
            if let Err(Err(error)) = reply.send(result) {
                tracing::warn!(
                    error = &error as &dyn std::error::Error,
                    "setting not saved"
                );
            }
        }
    }

    fn change(&mut self, change: SettingsChange) -> Result<(), PlayerError> {
        if let Some(problem) = &self.state.borrow().problem {
            return Err(PlayerError::SettingsProblem(Arc::clone(problem)));
        }
        let path = &self.path;
        self.file.edit(
            |file| change.apply_to(file),
            |text| parse(path, text).map(drop),
        )?;
        let saved = parse(&self.path, self.file.text())?;
        self.publish(saved);
        Ok(())
    }

    fn reload(&mut self) {
        let read = self
            .file
            .reload()
            .map_err(SettingsError::from)
            .and_then(|()| parse(&self.path, self.file.text()));
        match read {
            Ok(saved) => self.publish(saved),
            Err(error) => {
                let problem = Some(Arc::new(error));
                self.state.send_modify(|state| state.problem = problem);
            }
        }
    }

    /// Takes `saved` in: publishes it, and applies what can be applied while aeri runs.
    fn publish(&self, saved: Parsed) {
        let text = saved.values.files_format.clone();
        // With the fallbacks in use, not the saved ones, which wait for a restart.
        let format = Format::parse(&text, &self.fallbacks)
            .expect("a table says what a name stands for, not whether a format parses");
        self.files.send_replace((format, text.clone()));
        // Before the reply and the watch, so that what is asked of the player in answer to
        // either comes after.
        let fades = Message::Fades {
            fade: saved.values.fade(),
            crossfade: saved.values.crossfade(),
        };
        let device = Message::OutputDevice(saved.values.output_device.clone());
        if self.player.send(fades).is_err() || self.player.send(device).is_err() {
            tracing::debug!("the player thread has exited");
        }
        self.state.send_modify(|state| {
            state.running.fade_ms = saved.values.fade_ms;
            state.running.crossfade_seconds = saved.values.crossfade_seconds;
            state
                .running
                .output_device
                .clone_from(&saved.values.output_device);
            state.saved = saved.values;
            state.running.files_format = text;
            state.running.convert = state.saved.convert.clone();
            state.problem = None;
        });
    }
}
