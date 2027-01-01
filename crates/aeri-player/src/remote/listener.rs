//! The end that listens.
//!
//! One thread accepts, one holds the player, and each connection has its own, so that a sender
//! that is slow or silent, and a command that takes long, hold up no other. They wait on the
//! player as any frontend does.
//!
//! The thread that accepts holds no player. It waits in `accept`, which only a connection ends,
//! and none can be made once the socket's file is gone. The thread that holds the player waits on
//! a channel, so it can always be told to stop.

use std::future::{self, Future as _};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::mpsc;
use std::task::Poll;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use aeri_core::{PlaybackState, Printable, Track, Transport};
use aeri_script::Format;

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use super::{
    BringForward, Heard, RemoteCommand, RemotePlay, RemoteRequest, RemoteStatus, Response,
    VolumeChange, line_of, read_request,
};
use crate::block_on::block_on;
use crate::error::PlayerError;
use crate::ids::Item;
use crate::lock::beside;
use crate::paths::{OpenPathsError, Opening, files_to_open};
use crate::player::{Modes, OpenTurn, Player};
use crate::state::place;
use crate::volume::VOLUME_STEP_DB;

/// How long a sender has to say what it wants, and to take the answer.
const SENDER_PATIENCE: Duration = Duration::from_secs(10);

/// The most a request may be. What is longer is cut off and so is no request. It holds every
/// path a command line can, however each has to be written.
const LONGEST_REQUEST: u64 = 16 << 20;

/// Why a [`Listener`] could not be started. The player is as it was.
#[derive(Debug, thiserror::Error)]
#[error("cannot listen on {}", .socket.display())]
pub struct ListenError {
    socket: PathBuf,
    #[source]
    source: io::Error,
}

/// Tells a connection that the listener is being dropped. Nothing is ever sent: the sender is
/// dropped.
#[derive(Debug, Clone)]
struct Closing(watch::Receiver<()>);

impl Closing {
    /// Resolves once the listener is being dropped.
    async fn closed(mut self) {
        // An error is the only way this ends, and it says just that.
        if self.0.changed().await.is_ok() {
            tracing::error!("something was sent on the channel that only closes");
        }
    }

    /// What `paths` name, or `None` when the listener is dropped while they are listed. With no
    /// paths there is nothing to drop.
    async fn list(&self, paths: Vec<PathBuf>) -> Option<Opening<Vec<PathBuf>>> {
        if paths.is_empty() {
            return Some(files_to_open(paths).await);
        }
        let mut closed = pin!(self.clone().closed());
        let mut listed = pin!(files_to_open(paths));
        future::poll_fn(|context| {
            if closed.as_mut().poll(context).is_ready() {
                return Poll::Ready(None);
            }
            listed.as_mut().poll(context).map(Some)
        })
        .await
    }
}

/// Why what was to be opened was not.
enum Unopened {
    /// The listener was dropped before the files were read.
    Closed,
    Failed(OpenPathsError),
}

impl<E: Into<OpenPathsError>> From<E> for Unopened {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

/// Where the frontend's window is told what to do, if it has one.
type Window = Option<UnboundedSender<BringForward>>;

/// What the thread that holds the player is told.
#[derive(Debug)]
enum Message {
    Connection(UnixStream),
    Stop,
}

/// Does what other `aeri` commands ask of a [`Player`], until it is dropped.
///
/// Dropping it answers the requests under way, removes the socket and lets go of the player, so
/// that the player can close and a new listener can be started on another. That holds even when
/// the socket's file is gone or is no longer this listener's, which is then left alone.
///
/// Files that a request under way is still adding, to play or to queue, are dropped rather than
/// waited for: no further one is read or stored, and the sender is told that nothing was queued,
/// or played. What the library had stored of a large add stays in it. An add that the library is
/// finishing is finished.
#[derive(Debug)]
pub struct Listener {
    socket: PathBuf,
    /// Which file the socket is, to tell it from one that has taken its place.
    inode: u64,
    messages: mpsc::Sender<Message>,
    server: Option<JoinHandle<()>>,
    acceptor: Option<JoinHandle<()>>,
    /// Keeps the database's lock until the socket is gone: the next aeri makes its own there.
    _player: Player,
}

impl Listener {
    /// Makes the socket beside `player`'s database, in place of one left by an aeri that
    /// crashed, and starts listening on it.
    ///
    /// # Errors
    ///
    /// [`ListenError`] when the socket cannot be made: its path is too long, something else is
    /// there, or the disk has no sockets.
    pub fn start(player: Player) -> Result<Self, ListenError> {
        Self::listen(player, None)
    }

    /// As [`start`](Self::start), for a frontend with a window: what asks for it to come
    /// forward is sent on `window`, and no thread waits for it to be taken. Once the receiver
    /// is dropped there is no window.
    ///
    /// # Errors
    ///
    /// As [`start`](Self::start).
    pub fn start_with_window(
        player: Player,
        window: UnboundedSender<BringForward>,
    ) -> Result<Self, ListenError> {
        Self::listen(player, Some(window))
    }

    fn listen(player: Player, window: Window) -> Result<Self, ListenError> {
        let socket = beside(player.database(), ".sock");
        let failed = |source| ListenError {
            socket: socket.clone(),
            source,
        };
        let listener = bind(&socket).map_err(failed)?;
        let inode = fs_err::symlink_metadata(&socket).map_err(failed)?.ino();
        let (messages, inbox) = mpsc::channel();
        let for_server = player.clone();
        let server = thread::Builder::new()
            .name("aeri-server".into())
            .spawn(move || serve_until_stopped(&inbox, &for_server, &window))
            .map_err(failed)?;
        let connections = messages.clone();
        let acceptor = thread::Builder::new()
            .name("aeri-listener".into())
            .spawn(move || accept(&listener, &connections))
            .map_err(failed)?;
        Ok(Self {
            socket,
            inode,
            messages,
            server: Some(server),
            acceptor: Some(acceptor),
            _player: player,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if self.messages.send(Message::Stop).is_err() {
            tracing::debug!("the server thread had already exited");
        }
        if let Some(server) = self.server.take()
            && server.join().is_err()
        {
            tracing::error!("the server thread panicked");
        }
        let ours =
            fs_err::symlink_metadata(&self.socket).is_ok_and(|found| found.ino() == self.inode);
        if !ours {
            tracing::warn!(socket = %self.socket.display(), "the socket was removed or replaced");
            return;
        }
        // The other thread ends once it has a connection to find nobody waiting for.
        let woken = UnixStream::connect(&self.socket);
        if let Err(error) = fs_err::remove_file(&self.socket) {
            tracing::warn!(%error, "cannot remove the socket");
        }
        match woken {
            Ok(_) => {
                if let Some(acceptor) = self.acceptor.take()
                    && acceptor.join().is_err()
                {
                    tracing::error!("the listener thread panicked");
                }
            }
            // Left waiting until the process exits. It holds nothing but the old socket.
            Err(error) => tracing::warn!(%error, "cannot stop listening"),
        }
    }
}

/// A socket at `socket` that only this account can connect to.
fn bind(socket: &Path) -> io::Result<UnixListener> {
    // What is bound below has a shorter path, so this one is checked for length here.
    SocketAddr::from_pathname(socket)?;
    // What cannot be looked at here fails below, which says why.
    if fs_err::symlink_metadata(socket).is_ok_and(|found| !found.file_type().is_socket()) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "something that is not a socket is there",
        ));
    }
    // A socket listens from the moment it is bound, with whatever the umask leaves it: so it is
    // bound where no other account can reach, then moved into place, over one left by a crash.
    let private = tempfile::Builder::new()
        .prefix(".")
        .rand_bytes(5)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(directory_of(socket))?;
    let bound = private.path().join("s");
    let listener = UnixListener::bind(&bound)?;
    fs_err::set_permissions(&bound, std::fs::Permissions::from_mode(0o600))?;
    fs_err::rename(&bound, socket)?;
    Ok(listener)
}

/// The directory `path` is in, which for a bare file name is the current one.
fn directory_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Passes each connection on, until nothing waits for one.
fn accept(listener: &UnixListener, connections: &mpsc::Sender<Message>) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                if connections.send(Message::Connection(stream)).is_err() {
                    break;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "cannot take a connection");
                // Such as too many open files, which would otherwise fail again at once.
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Serves each connection on a thread of its own until told to stop, then waits for them.
fn serve_until_stopped(inbox: &mpsc::Receiver<Message>, player: &Player, window: &Window) {
    let mut connections: Vec<(UnixStream, JoinHandle<()>)> = Vec::new();
    let (close, closing) = watch::channel(());
    let closing = Closing(closing);
    while let Ok(Message::Connection(stream)) = inbox.recv() {
        connections.retain(|(_, thread)| !thread.is_finished());
        match connect(stream, player.clone(), window.clone(), closing.clone()) {
            Ok(connection) => connections.push(connection),
            Err(error) => tracing::warn!(%error, "cannot serve a connection"),
        }
    }
    // Gives up the files still being added, which would otherwise be waited for.
    drop(close);
    for (stream, thread) in connections {
        // Ends the wait for a sender that has said nothing. What is under way is answered.
        if let Err(error) = stream.shutdown(Shutdown::Read) {
            tracing::debug!(%error, "the connection had already closed");
        }
        if thread.join().is_err() {
            tracing::error!("a connection thread panicked");
        }
    }
}

/// Starts the thread that serves `stream`, keeping a handle on the stream to end its wait with.
fn connect(
    stream: UnixStream,
    player: Player,
    window: Window,
    closing: Closing,
) -> io::Result<(UnixStream, JoinHandle<()>)> {
    let ours = stream.try_clone()?;
    // Here, on the thread that takes connections one at a time, so that what two senders open is
    // done in the order they came, however long each takes to read.
    let turn = player.open_turn();
    let thread = thread::Builder::new()
        .name("aeri-connection".into())
        .spawn(move || {
            if let Err(error) = serve(&stream, turn, &player, &window, &closing) {
                tracing::debug!(%error, "a sender was not answered");
            }
            // The other handle keeps the stream open, and the sender waits for its end.
            if let Err(error) = stream.shutdown(Shutdown::Both) {
                tracing::debug!(%error, "the connection had already closed");
            }
        })?;
    Ok((ours, thread))
}

/// Reads one request, carries it out and answers.
fn serve(
    mut stream: &UnixStream,
    turn: OpenTurn,
    player: &Player,
    window: &Window,
    closing: &Closing,
) -> io::Result<()> {
    stream.set_read_timeout(Some(SENDER_PATIENCE))?;
    stream.set_write_timeout(Some(SENDER_PATIENCE))?;
    let mut request = Vec::new();
    BufReader::new(stream.take(LONGEST_REQUEST)).read_until(b'\n', &mut request)?;
    // A line cut off, as by the drop of the listener, has not asked anything yet: left
    // unanswered, the sender can ask again. So has a sender that sent nothing.
    let cut_short = !request.ends_with(b"\n")
        && u64::try_from(request.len()).is_ok_and(|length| length < LONGEST_REQUEST);
    if cut_short {
        return Ok(());
    }
    let response = match read_request(&request) {
        Ok(asked) => answer(asked, turn, player, window, closing),
        Err(refused) => Response::Failed(refused.to_string()),
    };
    stream.write_all(&line_of(&response)?)
}

/// Does what was asked and says how it went.
fn answer(
    asked: RemoteRequest,
    turn: OpenTurn,
    player: &Player,
    window: &Window,
    closing: &Closing,
) -> Response {
    match asked {
        RemoteRequest::Do(command) => match block_on(carry_out(command, player)) {
            Ok(()) => Response::Done,
            Err(error) => Response::Failed(with_causes(&error)),
        },
        RemoteRequest::Status {
            format,
            escape_values,
        } => match Format::parse(&format, &player.fallbacks()) {
            Ok(format) => Response::Status(status(player, &format, escape_values).into()),
            Err(error) => bad_format(error),
        },
        RemoteRequest::Play(asked) => match Format::parse(&asked.format, &player.fallbacks()) {
            Ok(format) => block_on(play(asked, turn, player, &format, closing)),
            Err(error) => bad_format(error),
        },
        RemoteRequest::Queue(paths) => block_on(queue(paths, player, closing)),
        RemoteRequest::BringForward(asked) => match window {
            Some(window) if window.send(asked).is_ok() => Response::Done,
            _ => Response::NoWindow,
        },
    }
}

fn bad_format(error: aeri_script::ParseError) -> Response {
    Response::BadFormat {
        why: error.kind.to_string(),
        span: error.span,
    }
}

/// Opens or resumes as `aeri play` does, and names what started.
async fn play(
    asked: RemotePlay,
    turn: OpenTurn,
    player: &Player,
    format: &Format,
    closing: &Closing,
) -> Response {
    // With no paths there is nothing to read.
    let Some(Opening { left_out, outcome }) = closing.list(asked.paths.clone()).await else {
        return dropped(Asked::Play);
    };
    // What is named is read first, so that a wrong path changes nothing.
    let done = match outcome {
        Ok(files) => start(&asked, turn, files, player, closing).await,
        Err(error) => Err(error.into()),
    };
    Response::Opened {
        left_out: left_out
            .iter()
            .map(|left_out| with_causes(left_out))
            .collect(),
        outcome: match done {
            Ok(()) => Ok(heard(player, format, asked.escape_values)),
            Err(error) => Err(why_not(Asked::Play, &error)),
        },
    }
}

/// The answer to a request that was dropped before it was known what it named.
fn dropped(asked: Asked) -> Response {
    Response::Opened {
        left_out: Vec::new(),
        outcome: Err(why_not(asked, &Unopened::Closed)),
    }
}

async fn start(
    asked: &RemotePlay,
    turn: OpenTurn,
    files: Vec<PathBuf>,
    player: &Player,
    closing: &Closing,
) -> Result<(), Unopened> {
    let modes = Modes {
        order: asked.order,
        volume: asked.volume,
        replay_gain: asked.replay_gain,
    };
    // With no files nothing is opened: what is there plays on, or starts.
    if files.is_empty() {
        player.set_modes(modes).await?;
        player.play().await?;
    } else {
        player
            .play_files_unless(turn, files, modes, closing.clone().closed())
            .await?
            .ok_or(Unopened::Closed)?;
    }
    Ok(())
}

async fn queue(paths: Vec<PathBuf>, player: &Player, closing: &Closing) -> Response {
    let Some(Opening { left_out, outcome }) = closing.list(paths).await else {
        return dropped(Asked::Queue);
    };
    let done = match outcome {
        Ok(files) => match player
            .enqueue_files_unless(files, closing.clone().closed())
            .await
        {
            Ok(Some(())) => Ok(()),
            Ok(None) => Err(Unopened::Closed),
            Err(error) => Err(error.into()),
        },
        Err(error) => Err(error.into()),
    };
    Response::Opened {
        left_out: left_out
            .iter()
            .map(|left_out| with_causes(left_out))
            .collect(),
        outcome: done
            .map(|()| None)
            .map_err(|error| why_not(Asked::Queue, &error)),
    }
}

/// What a sender asked to have done with its files.
#[derive(Debug, Clone, Copy)]
enum Asked {
    Play,
    Queue,
}

/// Why nothing was done, as `aeri play` says it of its own player.
fn why_not(asked: Asked, error: &Unopened) -> String {
    let (verb, done) = match asked {
        Asked::Play => ("play", "played"),
        Asked::Queue => ("queue", "queued"),
    };
    let error = match error {
        Unopened::Closed => {
            return format!("cannot {verb}: aeri was closed, so nothing was {done}");
        }
        Unopened::Failed(error) => error,
    };
    let why = with_causes(error);
    match error {
        OpenPathsError::LeftOut(_) => format!("cannot {verb}: {why}"),
        OpenPathsError::Player(PlayerError::NothingToPlay) => {
            "nothing to play: give some files, or scan a directory first".to_owned()
        }
        OpenPathsError::Player(PlayerError::CannotPlay { .. } | PlayerError::Engine(_)) => {
            format!("nothing could be played: {why}")
        }
        _ => why,
    }
}

/// The track that is current, named by `format`.
fn heard(player: &Player, format: &Format, escape_values: bool) -> Option<String> {
    let state = player.subscribe().borrow().clone();
    let track = state.track(state.current.as_ref()?)?;
    Some(named(format, track, escape_values))
}

fn named(format: &Format, track: &Track, escape_values: bool) -> String {
    if escape_values {
        format.render_with(track, |value| Printable(value).to_string())
    } else {
        format.render(track)
    }
}

/// What `player` is doing now, with the track heard named by `format`.
fn status(player: &Player, format: &Format, escape_values: bool) -> RemoteStatus {
    let playback = player.playback().borrow().clone();
    let state = player.subscribe().borrow().clone();
    let heard = match playback {
        PlaybackState::Active {
            track,
            transport,
            position,
            ..
        } => Some(Heard {
            track: named(format, &track, escape_values),
            paused: transport == Transport::Paused,
            position,
        }),
        _ => None,
    };
    RemoteStatus {
        heard,
        place: place(
            &state.playlists,
            state.current.as_ref().and_then(Item::entry),
        ),
        order: state.order,
        volume: state.volume,
        stop_after_current: state.stop_after_current,
    }
}

async fn carry_out(command: RemoteCommand, player: &Player) -> Result<(), PlayerError> {
    match command {
        RemoteCommand::Pause => player.pause().await,
        RemoteCommand::Toggle => player.toggle_pause().await,
        RemoteCommand::Stop => player.stop().await,
        RemoteCommand::Next => player.next().await,
        RemoteCommand::Previous => player.previous().await,
        RemoteCommand::Seek(seek) => player.seek(seek).await,
        RemoteCommand::Volume(VolumeChange::To(volume)) => player.set_volume(volume).await,
        RemoteCommand::Volume(VolumeChange::Up) => player.step_volume(VOLUME_STEP_DB).await,
        RemoteCommand::Volume(VolumeChange::Down) => player.step_volume(-VOLUME_STEP_DB).await,
        RemoteCommand::Order(order) => player.set_order(order).await,
    }
}

/// `error` and what caused it, in one line: the sender has only the text.
fn with_causes(error: &dyn std::error::Error) -> String {
    let mut said = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        said.push_str(": ");
        said.push_str(&next.to_string());
        cause = next.source();
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_named_without_a_directory_is_in_the_current_one() {
        assert_eq!(directory_of(Path::new("library.db.sock")), Path::new("."));
        assert_eq!(
            directory_of(Path::new("/data/library.db.sock")),
            Path::new("/data")
        );
    }
}
