//! The handle frontends use.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use aeri_analysis::Analyzer;
use aeri_core::{
    ChangeSet, Job, JobKind, PlaybackOrder, PlaybackState, ReplayGainMode, Stopper, Track, Volume,
};
use aeri_engine::{Device, Devices, Engine, EngineError};
use aeri_library::{
    ApplyReport, CheckReport, Cover, DoubtfulMatch, Library, LibraryError, ScanReport, Snapshot,
};
use aeri_script::{Fallbacks, Format, Query, SortKey};
use tokio::sync::{mpsc, oneshot, watch};

use crate::actor::{Actor, Publishers};
use crate::block_on::block_on;
use crate::error::PlayerError;
use crate::file_plan::{self, FileAction, FilePlan};
use crate::health::HealthReport;
use crate::ids::{EntryId, PlaylistId, QueueId};
use crate::lock::DatabaseLock;
use crate::message::{Command, Message, PlaylistCommand, Reply};
use crate::paths::on_reader_thread;
use crate::persist;
use crate::replay_gain::{ReplayGainPlan, ReplayGainReport};
use crate::searcher::Searcher;
use crate::settings::{self, Loaded, SettingsChange, SettingsState, SettingsThread};
use crate::state::{PlayerState, Seek};

/// A cheap, cloneable handle to the player thread.
///
/// When the last handle is dropped the thread stops playback and exits, and the drop waits for
/// it, and for every setting change already asked for. There is no shutdown method to forget.
#[derive(Debug, Clone)]
pub struct Player {
    inner: Arc<Inner>,
    state: watch::Receiver<PlayerState>,
    playback: watch::Receiver<PlaybackState>,
    device_in_use: watch::Receiver<Option<Device>>,
    jobs: watch::Receiver<Arc<[Job]>>,
    settings: SettingsThread,
    analyzer: Analyzer,
    /// Last, so that the library's writer is joined after the player thread has queued its final
    /// writes.
    library: Library,
    /// After the library, so the lock outlives its writer.
    lock: Arc<DatabaseLock>,
}

mod files;
mod listed;

pub use files::{Exported, Imported, Modes, OpenTurn};
use listed::Listed;

/// What a [`Player`] needs to start.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlayerConfig {
    /// The library's database, created if it does not exist. Playlists, the queue and the
    /// player's state are restored from it.
    pub database: PathBuf,
    /// The settings file, `config.toml`, written with the defaults when it does not exist
    ///.
    pub settings: PathBuf,
}

impl PlayerConfig {
    /// A config for the database at `database` and the settings file at `settings`.
    #[must_use]
    pub fn new(database: impl Into<PathBuf>, settings: impl Into<PathBuf>) -> Self {
        Self {
            database: database.into(),
            settings: settings.into(),
        }
    }
}

/// Where the settings of a player for tests are, when the test names no file. A file that is
/// not there yet is written first, with no fades: the fake sink does not fade.
#[cfg(feature = "test-util")]
fn settings_beside(database: &Path) -> Result<PathBuf, settings::SettingsError> {
    let mut path = database.as_os_str().to_owned();
    path.push(".config.toml");
    let path = PathBuf::from(path);
    crate::config_file::ConfigFile::open(&path, "[playback]\nfade_ms = 0\n")?;
    Ok(path)
}

/// Opens the library of a player for tests, whose Trash is a folder beside the database, named
/// after it with `.trash` added: a test leaves the tester's own Trash alone.
#[cfg(feature = "test-util")]
fn open_for_tests(
    database: &Path,
    events: mpsc::UnboundedSender<Message>,
) -> Result<Library, LibraryError> {
    let mut trash = database.as_os_str().to_owned();
    trash.push(".trash");
    Library::open_with_trash(database, trash.into(), events)
}

#[derive(Debug)]
struct Inner {
    inbox: mpsc::UnboundedSender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The engine holds a sender too, so the inbox only closes because of this message.
        if self.inbox.send(Message::Shutdown).is_err() {
            tracing::debug!("the player thread had already exited");
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the player thread panicked");
        }
    }
}

impl Player {
    /// Opens the database, restores what it holds, and starts a player on this platform's
    /// output devices: the one the settings choose, or the system default.
    ///
    /// Blocks while the library opens and loads: on an async executor, call it where blocking is
    /// acceptable.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Settings`] when the settings file cannot be read, created or understood,
    /// [`PlayerError::Library`] when the database cannot be opened or read,
    /// [`PlayerError::Engine`] when the engine cannot start, [`PlayerError::Spawn`] when the
    /// operating system refuses a thread, [`PlayerError::InUse`] when another aeri has the
    /// database open, [`PlayerError::Lock`] when the lock file cannot be used.
    pub fn open(config: PlayerConfig) -> Result<Self, PlayerError> {
        let PlayerConfig { database, settings } = config;
        // Read now, so a missing file is created whatever the database does, but judged only
        // once the lock is ours: while another aeri has the database its settings are the ones in
        // use, and a second one must hear `InUse` to hand over, whatever the file says.
        let settings = settings::load(&settings);
        let lock = DatabaseLock::acquire(&database)?;
        let settings = settings?;
        let fade = settings.parsed.values.fade();
        Self::start(
            lock,
            settings,
            (Library::open, |events| {
                Engine::with_default_output(fade, events)
            }),
            Analyzer::new(),
            RandomState::new().hash_one(()),
        )
    }

    /// Starts a player over an in-memory sink and in-memory decoders, with a given
    /// shuffle seed and the database at `database`, for tests. Tracks are the fixture names
    /// `aeri_engine::fake_open` knows. Its settings file is beside the database, named after
    /// it with `.config.toml` added, and is created holding no fades and every other default.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    #[cfg(feature = "test-util")]
    pub fn with_fake_sink(
        sink: aeri_engine::FakeSink,
        seed: u64,
        database: &Path,
    ) -> Result<Self, PlayerError> {
        Self::with_fake_sink_and_settings(sink, seed, database, &settings_beside(database)?)
    }

    /// As [`with_fake_sink`](Self::with_fake_sink), but with the settings in the file at
    /// `settings`, which is created with the defaults when there is none. The fake sink does
    /// not fade, so the engine starts with no fade whatever the file says, until a setting is
    /// saved or reloaded.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    #[cfg(feature = "test-util")]
    pub fn with_fake_sink_and_settings(
        sink: aeri_engine::FakeSink,
        seed: u64,
        database: &Path,
        settings: &Path,
    ) -> Result<Self, PlayerError> {
        Self::with_fake_sink_and_devices(
            sink,
            seed,
            database,
            settings,
            aeri_engine::DeviceWatch::fake(),
        )
    }

    /// As [`with_fake_sink_and_settings`](Self::with_fake_sink_and_settings), but with the
    /// output devices that `devices` lists.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    #[cfg(feature = "test-util")]
    pub fn with_fake_sink_and_devices(
        sink: aeri_engine::FakeSink,
        seed: u64,
        database: &Path,
        settings: &Path,
        devices: aeri_engine::DeviceWatch,
    ) -> Result<Self, PlayerError> {
        let lock = DatabaseLock::acquire(database)?;
        Self::start(
            lock,
            settings::load(settings)?,
            (open_for_tests, |events| {
                let open = Box::new(aeri_engine::fake_open);
                Engine::spawn_with(Box::new(sink), devices, Duration::ZERO, events, open)
            }),
            Analyzer::with_opener(Arc::new(aeri_engine::fake_open)),
            seed,
        )
    }

    /// As [`with_fake_sink`](Self::with_fake_sink), but playing and measuring the tracks `open`
    /// opens, for tests of real files.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    #[cfg(feature = "test-util")]
    pub fn with_fake_sink_opening(
        sink: aeri_engine::FakeSink,
        seed: u64,
        database: &Path,
        open: impl Fn(&aeri_core::Source) -> aeri_engine::Opened + Send + Sync + 'static,
    ) -> Result<Self, PlayerError> {
        let open = Arc::new(open);
        let for_engine = Arc::clone(&open);
        let lock = DatabaseLock::acquire(database)?;
        Self::start(
            lock,
            settings::load(&settings_beside(database)?)?,
            (open_for_tests, |events| {
                let open = Box::new(move |source: &aeri_core::Source| for_engine(source));
                Engine::spawn_with(
                    Box::new(sink),
                    aeri_engine::DeviceWatch::fake(),
                    Duration::ZERO,
                    events,
                    open,
                )
            }),
            Analyzer::with_opener(open),
            seed,
        )
    }

    fn start(
        lock: DatabaseLock,
        settings: Loaded,
        (open_library, make_engine): (
            impl FnOnce(&Path, mpsc::UnboundedSender<Message>) -> Result<Library, LibraryError>,
            impl FnOnce(mpsc::UnboundedSender<Message>) -> Result<Engine, EngineError>,
        ),
        analyzer: Analyzer,
        seed: u64,
    ) -> Result<Self, PlayerError> {
        let (inbox, receiver) = mpsc::unbounded_channel();
        let library = open_library(lock.database(), inbox.clone())?;
        let restored = persist::restore(seed, library.session()?, &settings.parsed.fallbacks);
        let engine = make_engine(inbox.clone())?;
        let playback = engine.subscribe();
        let device_in_use = engine.device_in_use();
        let (volume, replay_gain, resume) = (
            restored.volume,
            restored.replay_gain,
            restored.resume.clone(),
        );
        if volume != Volume::UNITY {
            block_on(engine.set_volume(volume))?;
        }
        if replay_gain != ReplayGainMode::default() {
            block_on(engine.set_replay_gain(replay_gain))?;
        }
        let crossfade = settings.parsed.values.crossfade();
        if !crossfade.is_zero() {
            block_on(engine.set_crossfade(crossfade))?;
        }
        if let Some(device) = settings.parsed.values.output_device.clone() {
            block_on(engine.set_device(Some(device)))?;
        }
        let (publisher, state) = watch::channel(Actor::snapshot(
            &restored.sequence,
            None,
            resume,
            volume,
            replay_gain,
        ));
        let (job_list, jobs) = watch::channel(Arc::from([]));
        let searcher = Searcher::spawn(inbox.clone()).map_err(PlayerError::Spawn)?;
        let publishers = Publishers {
            state: publisher,
            jobs: job_list,
        };
        let actor = Actor::new(restored, engine, publishers, library.clone(), searcher);
        let thread = thread::Builder::new()
            .name("aeri-player".into())
            .spawn(move || actor.run(receiver))
            .map_err(PlayerError::Spawn)?;
        let to_player = inbox.clone();
        Ok(Self {
            inner: Arc::new(Inner {
                inbox,
                thread: Some(thread),
            }),
            state,
            playback,
            device_in_use,
            jobs,
            settings: SettingsThread::spawn(settings, to_player).map_err(PlayerError::Spawn)?,
            analyzer,
            library,
            lock: Arc::new(lock),
        })
    }

    /// The database this player holds the lock of.
    pub(crate) fn database(&self) -> &Path {
        self.lock.database()
    }

    async fn request<T, C: Into<Command>>(
        &self,
        command: impl FnOnce(Reply<T>) -> C,
    ) -> Result<T, PlayerError> {
        let (reply, response) = oneshot::channel();
        self.inner
            .inbox
            .send(Message::Command(command(reply).into()))
            .map_err(|_| PlayerError::Stopped)?;
        response.await.map_err(|_| PlayerError::Stopped)?
    }

    /// The fallback table the settings define, for frontends to parse formats and queries with.
    #[must_use]
    pub fn fallbacks(&self) -> Fallbacks {
        self.settings.fallbacks()
    }

    /// The format that names files when the user gives none: `format` in the `[files]` section
    /// of the settings.
    #[must_use]
    pub fn files_format(&self) -> Format {
        self.settings.files()
    }

    /// [`files_format`](Self::files_format) as the settings write it, for a frontend that lets
    /// the user change it. Parsing it with [`fallbacks`](Self::fallbacks) gives the format.
    #[must_use]
    pub fn files_format_text(&self) -> String {
        self.settings.files_format()
    }

    /// How long a track that ends by itself overlaps the next now: `crossfade_seconds` in the
    /// `[playback]` section of `config.toml`. Zero is gapless, and so is the change to the next
    /// track of an album whatever this is.
    #[must_use]
    pub fn crossfade(&self) -> Duration {
        self.settings.crossfade()
    }

    /// How long pause, resume, stop, seek and skip take to fade now: `fade_ms` in the
    /// `[playback]` section of the settings.
    #[must_use]
    pub fn fade(&self) -> Duration {
        self.settings.fade()
    }

    /// The settings: those saved in `config.toml`, those the player goes by, and what is
    /// wrong with the file, if anything.
    #[must_use]
    pub fn settings(&self) -> watch::Receiver<SettingsState> {
        self.settings.subscribe()
    }

    /// Writes `change` to the settings file, keeping its comments, and then publishes it on
    /// [`settings`](Self::settings). A new fade, crossfade or file name format is used from
    /// then on; a change to the fallbacks takes effect when aeri is next started.
    ///
    /// The change is saved even when this future is dropped, once it has been polled.
    ///
    /// # Errors
    ///
    /// [`PlayerError::SettingsNotSaved`] when the changed file would not be valid, the file
    /// has been written by something else since it was read, or it cannot be written;
    /// [`PlayerError::SettingsProblem`] while the file has a problem. Nothing is changed.
    pub async fn change_setting(&self, change: SettingsChange) -> Result<(), PlayerError> {
        self.settings.change(change).await
    }

    /// Reads the settings file again, after it has been changed outside aeri, and publishes
    /// what it says on [`settings`](Self::settings). A file that cannot be read or is not
    /// valid is published as the problem, and the settings stay as they were.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the settings thread has exited.
    pub async fn reload_settings(&self) -> Result<(), PlayerError> {
        self.settings.reload().await
    }

    /// Latest-value subscription to everything but playback position. A new subscriber sees
    /// the current state at once.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<PlayerState> {
        self.state.clone()
    }

    /// The engine's own state, passed through: position, transport, output spec.
    #[must_use]
    pub fn playback(&self) -> watch::Receiver<PlaybackState> {
        self.playback.clone()
    }

    /// The connected output devices and the system default, kept up to date: what
    /// `device` in the `[output]` section of `config.toml` chooses among. The saved choice is
    /// [`Settings::output_device`](crate::Settings::output_device), and
    /// [`device_in_use`](Self::device_in_use) is what plays.
    ///
    /// The first call starts watching the devices, when nothing has been played yet.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] if the output devices cannot be watched.
    pub async fn output_devices(&self) -> Result<watch::Receiver<Devices>, PlayerError> {
        self.request(Command::OutputDevices).await
    }

    /// The device the output is open on, `None` while none is. With a saved choice that is
    /// not connected, it is the system default.
    #[must_use]
    pub fn device_in_use(&self) -> watch::Receiver<Option<Device>> {
        self.device_in_use.clone()
    }

    /// Creates an empty playlist. The first one created becomes the active playlist.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited. This applies to every
    /// command below.
    pub async fn create_playlist(&self, name: String) -> Result<PlaylistId, PlayerError> {
        self.request(|reply| PlaylistCommand::CreatePlaylist { name, reply })
            .await
    }

    /// The cover of `track`: its embedded front cover, or else a `cover`, `folder` or `front`
    /// image in its directory. It is read when asked for and not kept, off the player
    /// thread, and not decoded. `None` when there is none.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Cover`] when the track's file or its directory cannot be read.
    pub async fn cover(&self, track: &Track) -> Result<Option<Cover>, PlayerError> {
        let Some(path) = track.source.file() else {
            return Ok(None);
        };
        Ok(aeri_library::cover(path.to_owned()).await?)
    }

    /// Gives a playlist a new name.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist does not exist.
    pub async fn rename_playlist(
        &self,
        playlist: PlaylistId,
        name: String,
    ) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::RenamePlaylist {
            playlist,
            name,
            reply,
        })
        .await
    }

    /// Deletes a playlist, its entries, and their places in the queue. Nothing undoes it.
    /// Deleting the active playlist leaves none active. What is playing from it plays on.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist does not exist.
    pub async fn delete_playlist(&self, playlist: PlaylistId) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::DeletePlaylist { playlist, reply })
            .await
    }

    /// Moves a playlist to just before `before`, or to the end when `before` is `None`, which
    /// changes the order of [`PlayerState::playlists`].
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if either playlist does not exist.
    pub async fn move_playlist_before(
        &self,
        playlist: PlaylistId,
        before: Option<PlaylistId>,
    ) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::MovePlaylistBefore {
            playlist,
            before,
            reply,
        })
        .await
    }

    /// Creates a playlist whose entries are what `query` matches in the library, in the query's
    /// order, and keeps it current as the library changes. Parse the query with
    /// [`fallbacks`](Self::fallbacks). Its entries cannot be edited by hand.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited.
    pub async fn create_autoplaylist(
        &self,
        name: String,
        query: Query,
    ) -> Result<PlaylistId, PlayerError> {
        self.request(|reply| PlaylistCommand::CreateAutoplaylist { name, query, reply })
            .await
    }

    /// Replaces the query of an autoplaylist and fills it again. Entries whose files still match
    /// keep their ids, so the queue and the playing entry survive.
    ///
    /// # Errors
    ///
    /// [`PlayerError::NotAnAutoplaylist`] if the playlist is an ordinary one, and
    /// [`PlayerError::Sequence`] if it does not exist.
    pub async fn set_query(&self, playlist: PlaylistId, query: Query) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::SetQuery {
            playlist,
            query,
            reply,
        })
        .await
    }

    /// Adds an entry for each file at the end of `to` and returns their ids in order. The
    /// library reads the tags of files it has not read; a file that cannot be read still gets an
    /// entry, without tags, and playback skips it as it skips any file that fails to open.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] if the library fails, [`PlayerError::Sequence`] if the playlist
    /// does not exist.
    pub async fn append(
        &self,
        to: PlaylistId,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<EntryId>, PlayerError> {
        self.insert_before(to, None, paths).await
    }

    /// As [`append`](Self::append), but the entries go just before `before`, as one edit. When
    /// `before` is `None`, or is no longer in `to` once the files have been read, they go at the
    /// end.
    ///
    /// # Errors
    ///
    /// As for [`append`](Self::append).
    pub async fn insert_before(
        &self,
        to: PlaylistId,
        before: Option<EntryId>,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<EntryId>, PlayerError> {
        let tracks = self.library.tracks(paths).await?;
        let entries = self
            .request(|reply| PlaylistCommand::Insert {
                to,
                before,
                tracks,
                reply,
            })
            .await?;
        self.library.settled().await?;
        Ok(entries)
    }

    /// As [`append`](Self::append), for tracks already built: the library is not asked to read
    /// them, so their tags are the caller's, except for a file the library already has, whose
    /// entry gets the library's. For tests against the fake sink, whose files are fixture names.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist does not exist.
    #[cfg(feature = "test-util")]
    pub async fn append_tracks(
        &self,
        to: PlaylistId,
        tracks: Vec<Arc<Track>>,
    ) -> Result<Vec<EntryId>, PlayerError> {
        let entries = self
            .request(|reply| PlaylistCommand::Insert {
                to,
                before: None,
                tracks,
                reply,
            })
            .await?;
        self.library.settled().await?;
        Ok(entries)
    }

    /// Scans `root`, as [`Library::scan`](aeri_library::Library::scan) does. One that is not
    /// inside a library folder becomes one, in place of those inside it, and the library follows
    /// changes under it. One inside a library folder adds no folder.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] if the directory cannot be scanned.
    pub async fn scan(&self, root: PathBuf) -> Result<ScanReport, PlayerError> {
        Ok(self.library.scan(root).await?)
    }

    /// Notices what changed while aeri was closed, as
    /// [`Library::rescan`](aeri_library::Library::rescan) does: rescans every library folder and
    /// looks at the files outside them that a playlist or the queue holds. Returns at once.
    ///
    /// For a frontend that stays open, each time it opens a player.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] when the library refuses, as when the operating system gives no
    /// thread.
    pub fn rescan(&self) -> Result<(), PlayerError> {
        Ok(self.library.rescan()?)
    }

    /// Takes a folder out of the library, as
    /// [`Library::remove_folder`](aeri_library::Library::remove_folder) does: its tracks leave,
    /// except those that a playlist or the queue holds, which stay where they are and play as
    /// before.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] when `folder` is not a library folder, or the library fails.
    pub async fn remove_folder(&self, folder: PathBuf) -> Result<(), PlayerError> {
        Ok(self.library.remove_folder(folder).await?)
    }

    /// Says that the file of the track at `old` is now the one at `new`, as
    /// [`Library::reconnect`] does: every entry of the track keeps its id and takes the new
    /// path, in the playlists, the queue and where playback is, and what is playing plays on.
    /// An autoplaylist that then holds the file twice keeps the older entry.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] when the library refuses: the file at `old` is still there, it
    /// has no track at `old`, or `new` cannot be read.
    pub async fn reconnect(&self, old: PathBuf, new: PathBuf) -> Result<(), PlayerError> {
        self.library.reconnect(old, new).await?;
        self.request(Command::Settle).await
    }

    /// The tracks a scan would not reconnect by itself, each with every file it may be, as
    /// [`Library::doubtful_matches`] finds them.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] when the database cannot be read.
    pub async fn doubtful_matches(&self) -> Result<Vec<DoubtfulMatch>, PlayerError> {
        Ok(self.library.doubtful_matches().await?)
    }

    /// Marks the tracks at `paths` as [`dismissed`](DoubtfulMatch::dismissed), as
    /// [`Library::dismiss_matches`] does.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] when the database cannot be written.
    pub async fn dismiss_matches(&self, paths: Vec<PathBuf>) -> Result<(), PlayerError> {
        Ok(self.library.dismiss_matches(paths).await?)
    }

    /// Accepts some of the [`doubtful matches`](Self::doubtful_matches), each as the track's
    /// path and one of its candidates', as [`Library::accept_matches`] does, and returns those
    /// it moved. Each takes its entries along as [`reconnect`](Self::reconnect) does.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] when the database cannot be written.
    pub async fn accept_matches(
        &self,
        matches: Vec<(PathBuf, PathBuf)>,
    ) -> Result<Vec<(PathBuf, PathBuf)>, PlayerError> {
        let moved = self.library.accept_matches(matches).await?;
        self.request(Command::Settle).await?;
        Ok(moved)
    }

    /// The jobs that are running, in the order they started, those nothing here asked for
    /// included: a scan the library starts when a folder changes. A job leaves the list however
    /// it ends, which may be shortly after its own call has answered.
    #[must_use]
    pub fn jobs(&self) -> watch::Receiver<Arc<[Job]>> {
        self.jobs.clone()
    }

    /// Where `action` puts the files at `paths`, named by `format`, such as
    /// [`files_format`](Self::files_format). Nothing is changed: the plan's
    /// [`changes`](FilePlan::changes) are for [`check`](Self::check) and
    /// [`apply`](Self::apply). A path given twice counts once.
    ///
    /// Take `paths` from `snapshot`, which gives each file's tags and stamp.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Unplannable`] when `snapshot` lacks a track or a stamp for any of the
    /// paths, [`PlayerError::Destination`] when the folder to move to cannot be made a full
    /// path, [`PlayerError::ReadPaths`] when the thread that looks at the disk fails.
    pub async fn plan_files(
        &self,
        snapshot: Arc<Snapshot>,
        paths: Vec<PathBuf>,
        action: FileAction,
        format: Format,
    ) -> Result<FilePlan, PlayerError> {
        let planned = on_reader_thread(move || file_plan::plan(&snapshot, paths, &action, &format))
            .await?
            .map_err(PlayerError::Destination)?;
        Ok(planned?)
    }

    /// What moves the files at `paths` to the system's Trash, as `snapshot` has them. A folder
    /// goes whole, as one change, when every audio file in it and below it on the disk is among
    /// them and it is strictly inside a library folder; the change set says which folders keep
    /// other files. Nothing is changed: the change set is for [`check`](Self::check) and [`apply`](Self::apply),
    /// after which the tracks of the files that went are missing and keep their places, or have
    /// gone to a kept copy. A path given twice counts once.
    ///
    /// Take `paths` from `snapshot`, which gives each file's stamp.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Unplannable`] when `snapshot` lacks a track or a stamp for any of the
    /// paths, [`PlayerError::ReadPaths`] when the thread that plans fails.
    pub async fn plan_trash(
        &self,
        snapshot: Arc<Snapshot>,
        paths: Vec<PathBuf>,
    ) -> Result<ChangeSet, PlayerError> {
        Ok(on_reader_thread(move || crate::trash_plan::plan(&snapshot, paths)).await??)
    }

    /// `changes` without the files at `left_out`, planned again: a folder's other files stay if
    /// one of its audio files does, and only folders that are still emptied are removed. A
    /// change of tags, or a copy, is only filtered.
    ///
    /// # Errors
    ///
    /// [`PlayerError::ReadPaths`] if the folders cannot be read.
    pub async fn leave_out(
        &self,
        changes: Arc<ChangeSet>,
        left_out: Vec<PathBuf>,
    ) -> Result<ChangeSet, PlayerError> {
        let snapshot = self.library().borrow().clone();
        Ok(on_reader_thread(move || file_plan::leave_out(&snapshot, &changes, left_out)).await?)
    }

    /// Says what [`apply`](Self::apply) would do to each file of `changes`, and writes nothing,
    /// as [`Library::check`] does.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] if the library has stopped. What is wrong with a file is in the
    /// report.
    pub async fn check(&self, changes: Arc<ChangeSet>) -> Result<CheckReport, PlayerError> {
        Ok(self.library.check(changes).await?)
    }

    /// Says what is wrong with the files in the library's folders, as [`Library::check_files`]
    /// does. What is wrong in their tags is [`tag_findings`](crate::tag_findings)'s to say.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] if the database cannot be read or the library has stopped.
    pub async fn check_files(&self) -> Result<HealthReport, PlayerError> {
        Ok(self.library.check_files().await?.into())
    }

    /// Carries out `changes`, stopping at the first file that fails, as [`Library::apply`]
    /// does. A moved file's entries keep their ids and take its new path, in the playlists, the
    /// queue and where playback is, and what is playing plays on. A trashed file's entries stay,
    /// or go to a copy the library keeps.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] if the library has stopped. A file that cannot be written is in
    /// the report.
    pub async fn apply(&self, changes: Arc<ChangeSet>) -> Result<ApplyReport, PlayerError> {
        let report = self.library.apply(changes).await?;
        // So that the playlists have followed every file that moved.
        self.request(Command::Settle).await?;
        Ok(report)
    }

    /// Measures the gain and peak of each track and album of `plan`, and writes nothing: the
    /// report's [`changes`](ReplayGainReport::changes) are for [`check`](Self::check) and
    /// [`apply`](Self::apply).
    ///
    /// It runs on at most half the processor's cores, and after a scan that is already running.
    /// Once its turn has come it is on the list of [`jobs`](Self::jobs), with a
    /// [`Stopper`]: a stopped scan drops the files it is in the middle of and
    /// still answers, with a report that says so. Dropping the future ends the work too.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Scan`] when nothing could be measured at all. What is wrong with one file
    /// is in the report.
    pub async fn measure_replay_gain(
        &self,
        plan: ReplayGainPlan,
    ) -> Result<ReplayGainReport, PlayerError> {
        let mut job = Job::new(JobKind::ReplayGain);
        job.total = u64::try_from(plan.len()).ok();
        let stopper = Stopper::default();
        job.stopper = Some(stopper.clone());
        let inbox = self.inner.inbox.clone();
        let begin = move || {
            let listed = Listed::new(inbox, job);
            move || listed.advance()
        };
        let results = self.analyzer.measure(plan.groups(), stopper, begin).await?;
        Ok(plan.report(results))
    }

    /// The library's snapshot, passed through: the newest, and a way to wait for the next.
    #[must_use]
    pub fn library(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.library.snapshot()
    }

    /// Removes entries from a playlist, and from the queue. All or none are removed.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist or any entry does not exist.
    pub async fn remove(&self, from: PlaylistId, entries: Vec<EntryId>) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::Remove {
            from,
            entries,
            reply,
        })
        .await
    }

    /// Moves `entries` together to just before `before`, or to the end when `before` is `None`,
    /// as one edit and one published state, so a drag is one write. They keep the order they
    /// have in the playlist.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist, an entry or `before` does not exist,
    /// [`PlayerError::ReadOnly`] for an autoplaylist.
    pub async fn move_entries_before(
        &self,
        playlist: PlaylistId,
        entries: Vec<EntryId>,
        before: Option<EntryId>,
    ) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::MoveEntriesBefore {
            playlist,
            entries,
            before,
            reply,
        })
        .await
    }

    /// Sorts a playlist by `keys`, stably: the playlist itself is reordered, so what plays is
    /// what is shown. Sorting by the same key the other way round is a second click.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist does not exist, [`PlayerError::ReadOnly`] for an
    /// autoplaylist, whose order is its query's `sort:`.
    pub async fn sort(&self, playlist: PlaylistId, keys: Vec<SortKey>) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::Sort {
            playlist,
            keys,
            reply,
        })
        .await
    }

    /// Moves `entry` to just before `before`, or to the end when `before` is `None`.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist, the entry or `before` does not exist.
    pub async fn move_before(
        &self,
        playlist: PlaylistId,
        entry: EntryId,
        before: Option<EntryId>,
    ) -> Result<(), PlayerError> {
        self.request(|reply| PlaylistCommand::MoveBefore {
            playlist,
            entry,
            before,
            reply,
        })
        .await
    }

    /// Makes `playlist` the one the playback order is read from.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if it does not exist.
    pub async fn set_active(&self, playlist: PlaylistId) -> Result<(), PlayerError> {
        self.request(|reply| Command::SetActive { playlist, reply })
            .await
    }

    /// Starts playing, or resumes when paused. Does nothing while playing. When stopped it
    /// starts at [`PlayerState::resume`] if that is set, else the entry the order names
    /// next, or the first of the active playlist.
    ///
    /// # Errors
    ///
    /// [`PlayerError::NothingToPlay`] when there is no entry to start;
    /// [`PlayerError::CannotPlay`] when the track cannot be played, after skipping as many failed
    /// tracks as the playlist holds. When it is the output that cannot be opened, nothing is
    /// skipped: the player stops with nothing current, and the track becomes
    /// [`PlayerState::resume`].
    pub async fn play(&self) -> Result<(), PlayerError> {
        self.request(Command::Play).await
    }

    /// Plays this entry now.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if it does not exist; [`PlayerError::CannotPlay`] as for
    /// [`play`](Self::play).
    pub async fn play_entry(
        &self,
        playlist: PlaylistId,
        entry: EntryId,
    ) -> Result<(), PlayerError> {
        self.request(|reply| Command::PlayEntry {
            playlist,
            entry,
            reply,
        })
        .await
    }

    /// Pauses when playing. Does nothing when paused or stopped.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] if the engine fails to pause.
    pub async fn pause(&self) -> Result<(), PlayerError> {
        self.request(Command::Pause).await
    }

    /// Pauses when playing and resumes when paused. The player decides, so two frontends
    /// that both read "playing" cannot undo each other.
    ///
    /// # Errors
    ///
    /// As for [`play`](Self::play), when stopped.
    pub async fn toggle_pause(&self) -> Result<(), PlayerError> {
        self.request(Command::TogglePause).await
    }

    /// Stops playback. The queue and the playlists are kept.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] if the engine fails to stop.
    pub async fn stop(&self) -> Result<(), PlayerError> {
        self.request(Command::Stop).await
    }

    /// Skips to the next entry after the one heard, the queue first, even when the engine
    /// has already taken it. Does nothing when there is none.
    ///
    /// # Errors
    ///
    /// As for [`play`](Self::play).
    pub async fn next(&self) -> Result<(), PlayerError> {
        self.request(Command::Next).await
    }

    /// Goes to the entry before the one heard, never restarting it, and further back past
    /// files that cannot be opened. Does nothing when there is none.
    ///
    /// # Errors
    ///
    /// As for [`play`](Self::play).
    pub async fn previous(&self) -> Result<(), PlayerError> {
        self.request(Command::Previous).await
    }

    /// Moves within the playing track. A backward seek stops at the start.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] when nothing is playing or the track cannot seek there, such
    /// as past its end; playback continues as it was.
    pub async fn seek(&self, seek: Seek) -> Result<(), PlayerError> {
        self.request(|reply| Command::Seek { seek, reply }).await
    }

    /// Adds entries to the queue, together and in the order given, just before `before`, or at
    /// the end when it is `None`. When `before` has gone, they go to the front. One may be
    /// queued more than once.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Sequence`] if the playlist or an entry does not exist; nothing is queued.
    pub async fn enqueue(
        &self,
        playlist: PlaylistId,
        entries: Vec<EntryId>,
        before: Option<QueueId>,
    ) -> Result<(), PlayerError> {
        self.request(|reply| Command::Enqueue {
            playlist,
            entries,
            before,
            reply,
        })
        .await
    }

    /// Adds each file to the queue, as a track on its own that is in no playlist, where
    /// [`enqueue`](Self::enqueue) would put it. Tags are read as [`append`](Self::append)
    /// reads them.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Library`] if the library fails.
    pub async fn enqueue_files(
        &self,
        paths: Vec<PathBuf>,
        before: Option<QueueId>,
    ) -> Result<(), PlayerError> {
        let tracks = self.library.tracks(paths).await?;
        self.enqueue_read(tracks, before).await
    }

    /// As [`enqueue_files`](Self::enqueue_files), at the end of the queue, unless `give_up`
    /// resolves before the library has added the files: then nothing is queued, and this is
    /// `None`. The library may keep the part of them it has stored.
    pub(crate) async fn enqueue_files_unless(
        &self,
        paths: Vec<PathBuf>,
        give_up: impl Future<Output = ()>,
    ) -> Result<Option<()>, PlayerError> {
        match self.library.tracks_unless(paths, give_up).await? {
            Some(tracks) => self.enqueue_read(tracks, None).await.map(Some),
            None => Ok(None),
        }
    }

    async fn enqueue_read(
        &self,
        tracks: Vec<Arc<Track>>,
        before: Option<QueueId>,
    ) -> Result<(), PlayerError> {
        self.request(|reply| Command::EnqueueTracks {
            tracks,
            before,
            reply,
        })
        .await?;
        Ok(self.library.settled().await?)
    }

    /// As [`enqueue_files`](Self::enqueue_files), for tracks already built, as
    /// [`append_tracks`](Self::append_tracks) is to [`append`](Self::append).
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited.
    #[cfg(feature = "test-util")]
    pub async fn enqueue_tracks(
        &self,
        tracks: Vec<Arc<Track>>,
        before: Option<QueueId>,
    ) -> Result<(), PlayerError> {
        self.enqueue_read(tracks, before).await
    }

    /// Plays what is queued at `place` now. It leaves the queue, those ahead of it stay, and the
    /// order afterwards continues from where it was. One that has already gone is ignored.
    ///
    /// # Errors
    ///
    /// As [`play_entry`](Self::play_entry).
    pub async fn play_queued(&self, place: QueueId) -> Result<(), PlayerError> {
        self.request(|reply| Command::PlayQueued { place, reply })
            .await
    }

    /// Takes places out of the queue. One that has already gone is ignored, because the queue
    /// empties by itself as it plays. The playlists stay as they are. A track the engine has
    /// already taken may still be heard, but does not come back to the queue.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited.
    pub async fn remove_queued(&self, places: Vec<QueueId>) -> Result<(), PlayerError> {
        self.request(|reply| Command::RemoveQueued { places, reply })
            .await
    }

    /// Moves places of the queue, together and in the order they are queued in, to just before
    /// `before`, or to the end when it is `None`. A place that has already gone is ignored, and
    /// when `before` has, they go to the front. The playlists stay as they are. A track the
    /// engine has already taken has left the queue: should playback stop before it is heard,
    /// it returns to the front.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited.
    pub async fn move_queued(
        &self,
        places: Vec<QueueId>,
        before: Option<QueueId>,
    ) -> Result<(), PlayerError> {
        self.request(|reply| Command::MoveQueued {
            places,
            before,
            reply,
        })
        .await
    }

    /// Changes how the active playlist is played through.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited.
    pub async fn set_order(&self, order: PlaybackOrder) -> Result<(), PlayerError> {
        self.request(|reply| Command::SetOrder { order, reply })
            .await
    }

    /// Sets whether playback stops when the current entry ends. The flag clears when it has.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Stopped`] if the player thread has exited.
    pub async fn set_stop_after_current(&self, stop: bool) -> Result<(), PlayerError> {
        self.request(|reply| Command::SetStopAfterCurrent { stop, reply })
            .await
    }

    /// Sets the output volume. It is heard after the audio already buffered.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] if the engine has exited.
    pub async fn set_volume(&self, volume: Volume) -> Result<(), PlayerError> {
        self.request(|reply| Command::SetVolume { volume, reply })
            .await
    }

    /// Raises the output volume by `delta_db` decibels, or lowers it when negative, as
    /// [`step_volume`](crate::step_volume) does. The player decides the new volume, so steps
    /// that overlap all count.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] if the engine has exited.
    pub async fn step_volume(&self, delta_db: f32) -> Result<(), PlayerError> {
        self.request(|reply| Command::StepVolume { delta_db, reply })
            .await
    }

    /// Chooses which `ReplayGain` value is applied.
    ///
    /// # Errors
    ///
    /// [`PlayerError::Engine`] if the engine has exited.
    pub async fn set_replay_gain(&self, mode: ReplayGainMode) -> Result<(), PlayerError> {
        self.request(|reply| Command::SetReplayGain { mode, reply })
            .await
    }
}

#[cfg(test)]
#[cfg(feature = "test-util")]
mod tests;
