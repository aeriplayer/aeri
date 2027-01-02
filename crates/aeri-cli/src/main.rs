//! The `aeri` command-line player. It depends on `aeri-player` and `aeri-core` only.

mod args;
mod commands;
mod controls;
mod keys;
mod log;
mod output;
mod script;
mod signals;

use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use aeri_core::{PlaybackState, Track, Volume};
use aeri_player::{
    FileAction, HandOverError, Listener, Modes, OpenPathsError, OpenTurn, Opening, Player,
    PlayerConfig, PlayerError, Reached, RemoteCommand, RemoteError, RemoteOpened, RemotePlay,
    ReplayGainOptions,
};
use anyhow::{Context as _, Result};
use clap::Parser as _;
use crossterm::event::KeyEvent;
use tokio::sync::mpsc;
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::args::{Cli, Command, FoldersCommand, Gain, Order};
use crate::keys::{Action, Keys};
use crate::output::{Status, Style};
use crate::signals::StopRequests;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    // lofty's warnings name no file and ask nothing of the user, and a dry run sets them off;
    // what a write changes is already in aeri's own report.
    let shown = Targets::new()
        .with_default(Level::WARN)
        .with_target("lofty", Level::ERROR);
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(log::LogWriter))
        .with(shown)
        .init();
    let cli = Cli::parse();
    let failure = cli.command.failure();
    match run(cli).await {
        Ok(code) => code,
        Err(error) => {
            // A mistake in a format or query is laid out already; anything else gets the usual
            // prefix and its causes.
            let report = error
                .downcast_ref::<script::Rejected>()
                .map_or_else(|| output::failure(&error), ToString::to_string);
            // Nowhere to say it if stderr is closed.
            writeln!(io::stderr(), "{report}").ok();
            failure
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Health => {
            return commands::health(&open(cli.database, cli.config.clone())?).await;
        }
        Command::Play {
            paths,
            order,
            volume,
            replaygain,
            format,
        } => {
            let flags = Flags {
                order,
                volume,
                replaygain,
            };
            open_and_play(cli.database, cli.config, &paths, flags, format).await
        }
        Command::Search { query, format } => commands::search(
            &open(cli.database, cli.config.clone())?,
            &query,
            format.as_deref(),
        ),
        Command::Tag {
            query,
            edits,
            write,
            skip_unwritable,
        } => {
            // Refuse edits that contradict each other before opening the library.
            let edits = edits.into_tag_edits()?;
            commands::tag(
                &open(cli.database, cli.config.clone())?,
                &query,
                &edits,
                write,
                skip_unwritable,
            )
            .await
        }
        Command::Trash { query, write } => trash(cli.database, cli.config, query, write).await,
        Command::Rename { files } => {
            relocate(cli.database, cli.config, files, FileAction::Rename).await
        }
        Command::Move { files, to } => {
            relocate(cli.database, cli.config, files, FileAction::Move { to }).await
        }
        Command::Copy { files, to } => {
            relocate(cli.database, cli.config, files, FileAction::Copy { to }).await
        }
        Command::Convert { files, to, profile } => {
            let player = open(cli.database, cli.config)?;
            commands::convert(&player, files, to, profile.as_deref()).await
        }
        Command::Replaygain {
            query,
            again,
            track_only,
            write,
            skip_unwritable,
        } => {
            commands::replaygain(
                &open(cli.database, cli.config.clone())?,
                &query,
                ReplayGainOptions { again, track_only },
                write,
                skip_unwritable,
            )
            .await
        }
        Command::Autoplaylist { name, query } => {
            commands::autoplaylist(&open(cli.database, cli.config.clone())?, &name, &query).await
        }
        Command::Scan { directory } => scan(cli.database, cli.config, directory).await,
        Command::Folders { change } => folders(cli.database, cli.config, change).await,
        Command::Queue { paths } => queue(cli.database, &paths),
        Command::Control(control) => remote(cli.database, control.into()),
        Command::Status { format } => status(cli.database, format.as_deref()),
        Command::Restore { copy } => commands::restore(&database_or_default(cli.database)?, copy),
        Command::Reconnect { named, write } => {
            reconnect(&open(cli.database, cli.config.clone())?, named, write).await
        }
        Command::Import { file } => {
            commands::import(&open(cli.database, cli.config.clone())?, &file).await
        }
        Command::Export {
            playlist,
            file,
            force,
        } => commands::export(
            &open(cli.database, cli.config.clone())?,
            &playlist,
            &file,
            force,
        ),
    }?;
    Ok(ExitCode::SUCCESS)
}

async fn scan(
    database: Option<PathBuf>,
    config: Option<PathBuf>,
    directory: Option<PathBuf>,
) -> Result<()> {
    commands::scan(&open(database, config)?, directory.as_deref()).await
}

async fn folders(
    database: Option<PathBuf>,
    config: Option<PathBuf>,
    change: Option<FoldersCommand>,
) -> Result<()> {
    commands::folders(&open(database, config)?, change).await
}

async fn open_and_play(
    database: Option<PathBuf>,
    config: Option<PathBuf>,
    paths: &[PathBuf],
    flags: Flags,
    format: Option<String>,
) -> Result<()> {
    // Report a bad path before opening the library or the audio device.
    // With no paths there is nothing to read.
    let Opening {
        left_out, outcome, ..
    } = aeri_player::files_to_open(paths.to_vec()).await;
    let files = match outcome {
        Ok(files) => files,
        Err(error) => {
            report_left_out(left_out.iter().map(|left_out| output::causes(left_out)))?;
            return Err(match error {
                error @ OpenPathsError::LeftOut(_) => {
                    anyhow::Error::new(error).context("cannot play")
                }
                error => error.into(),
            });
        }
    };

    let format = format.as_deref().unwrap_or(script::DEFAULT_FORMAT);
    let path = database_or_default(database.clone())?;
    let settings = config_or_default(config.clone())?;
    let settings = PlayerConfig::new(aeri_player::prepare_database(path.clone())?, settings);
    let asked = RemotePlay {
        paths: paths.to_vec(),
        order: flags.order.map(Into::into),
        volume: flags.volume.map(Volume::from_db),
        replay_gain: flags.replaygain.map(Into::into),
        format: format.to_owned(),
        escape_values: io::stdout().is_terminal(),
    };
    let reached = aeri_player::open_or_hand_over(
        || Player::open(settings.clone()),
        || {
            if config.is_some() {
                aeri_player::remote_reach(&path)?;
                return Err(RemoteError::Refused(
                    "the running aeri has its settings already, so --config cannot be used; \
                     leave it out"
                        .to_owned(),
                ));
            }
            aeri_player::remote_play(&path, &asked)
        },
    );
    match reached {
        Ok(Reached::Here(player)) => {
            report_left_out(left_out.iter().map(|left_out| output::causes(left_out)))?;
            let format = script::format(format, &player.fallbacks())?;
            play(&player, files, flags, &format).await
        }
        Ok(Reached::There(opened)) => handed_over(opened),
        Err(HandOverError::Open(error)) => Err(cannot_start(error, database.as_deref())),
        Err(HandOverError::Remote(RemoteError::BadFormat { span, why })) => {
            Err(script::rejected(format, span, &why).into())
        }
        Err(error) => Err(error.into()),
    }
}

/// Says on stderr what was left out of what was named.
fn report_left_out(reasons: impl IntoIterator<Item = String>) -> io::Result<()> {
    let mut stderr = io::stderr();
    for why in reasons {
        writeln!(stderr, "{}", output::skipped(&why))?;
    }
    Ok(())
}

/// Says what the running aeri made of the files it was sent.
fn handed_over(opened: RemoteOpened) -> Result<()> {
    report_left_out(opened.left_out)?;
    if let Some(started) = opened.outcome.map_err(anyhow::Error::msg)? {
        writeln!(io::stdout(), "{started}")?;
    }
    Ok(())
}

/// Adds the files of `paths` to the queue of the aeri running on the database at `database`.
fn queue(database: Option<PathBuf>, paths: &[PathBuf]) -> Result<()> {
    handed_over(aeri_player::remote_queue(
        &database_or_default(database)?,
        paths,
    )?)
}

async fn reconnect(player: &Player, named: Option<args::Named>, write: bool) -> Result<()> {
    match named {
        Some(args::Named { old, new }) => commands::reconnect(player, &old, &new).await,
        None => commands::doubtful(player, write).await,
    }
}

async fn relocate(
    database: Option<PathBuf>,
    config: Option<PathBuf>,
    files: args::Files,
    action: FileAction,
) -> Result<()> {
    commands::relocate(&open(database, config)?, files, action).await
}

/// A player on the library at `database` with the settings at `config`, each at its default place
/// when not given.
async fn trash(
    database: Option<PathBuf>,
    config: Option<PathBuf>,
    query: String,
    write: bool,
) -> Result<()> {
    commands::trash(&open(database, config)?, &query, write).await
}

fn open(database: Option<PathBuf>, config: Option<PathBuf>) -> Result<Player> {
    let named = database.clone();
    let database = database_or_default(database)?;
    let config = config_or_default(config)?;
    Player::open(PlayerConfig::new(
        aeri_player::prepare_database(database)?,
        config,
    ))
    .map_err(|error| cannot_start(error, named.as_deref()))
}

/// Why no player started on the database named on the command line, if one was.
fn cannot_start(error: PlayerError, named: Option<&Path>) -> anyhow::Error {
    let hint = error.restore_may_help().then(|| {
        format!(
            "; `{}` lists the copies of the database that can be put back",
            output::restore_command(named)
        )
    });
    anyhow::Error::new(error).context(format!(
        "cannot start the player{}",
        hint.unwrap_or_default()
    ))
}

/// The settings file named on the command line, or the one at its default place.
fn config_or_default(config: Option<PathBuf>) -> Result<PathBuf> {
    match config {
        Some(path) => Ok(path),
        None => Ok(aeri_player::default_settings()?),
    }
}

/// Tells the aeri running on the database at `database` to do `command`.
fn remote(database: Option<PathBuf>, command: RemoteCommand) -> Result<()> {
    Ok(aeri_player::send_command(
        &database_or_default(database)?,
        command,
    )?)
}

/// Prints what the aeri running on the database at `database` is doing.
fn status(database: Option<PathBuf>, format: Option<&str>) -> Result<()> {
    let stdout = io::stdout();
    let to_terminal = stdout.is_terminal();
    show_status(
        &mut stdout.lock(),
        &database_or_default(database)?,
        format,
        to_terminal,
    )
}

/// Writes what the aeri running on the database at `database` is doing, or with `format` only
/// the track it has loaded.
fn show_status(
    out: &mut impl io::Write,
    database: &Path,
    format: Option<&str>,
    to_terminal: bool,
) -> Result<()> {
    let named = format.unwrap_or(script::DEFAULT_FORMAT);
    let status =
        aeri_player::remote_status(database, named, to_terminal).map_err(|error| match error {
            RemoteError::BadFormat { span, why } => {
                anyhow::Error::new(script::rejected(named, span, &why))
            }
            error => error.into(),
        })?;
    if format.is_none() {
        output::status(out, &status)?;
    } else if let Some(heard) = &status.heard {
        writeln!(out, "{}", heard.track)?;
    }
    Ok(())
}

/// Lets other `aeri` commands control `player` for as long as the result is held. Where that
/// cannot be done, playback does without it.
fn listen(player: &Player) -> Option<Listener> {
    Listener::start(player.clone())
        .map_err(|error| {
            let error = anyhow::Error::new(error);
            tracing::warn!("other aeri commands cannot control this one: {error:#}");
        })
        .ok()
}

/// The database named on the command line, or the one at its default place.
fn database_or_default(database: Option<PathBuf>) -> Result<PathBuf> {
    match database {
        Some(path) => Ok(path),
        None => Ok(aeri_player::default_database()?),
    }
}

/// Playback is over when the engine is stopped and the player has nothing current. The engine
/// is stopped for a moment between a track that failed and the one the player starts next,
/// so the engine alone would end the loop early.
fn is_over(playback: &PlaybackState, player_has_current: bool) -> bool {
    matches!(playback, PlaybackState::Stopped) && !player_has_current
}

/// The track to announce: the one playing now, if it is not the one already shown.
fn newly_started<'a>(
    shown: Option<&Arc<Track>>,
    playback: &'a PlaybackState,
) -> Option<&'a Arc<Track>> {
    match playback {
        PlaybackState::Active { track, .. }
            if !shown.is_some_and(|shown| Arc::ptr_eq(shown, track)) =>
        {
            Some(track)
        }
        _ => None,
    }
}

/// What `play` was asked to set before it starts.
#[derive(Debug, Clone, Copy)]
struct Flags {
    order: Option<Order>,
    volume: Option<f32>,
    replaygain: Option<Gain>,
}

async fn play(
    player: &Player,
    files: Vec<PathBuf>,
    flags: Flags,
    format: &aeri_script::Format,
) -> Result<()> {
    let mut playback = player.playback();
    let mut roster = player.subscribe();
    // Before listening, so that what another aeri opens comes after these files.
    let turn = player.open_turn();
    // Listening first, so that another aeri is answered while the files are opened.
    let _listener = listen(player);
    start(player, turn, files, flags).await?;

    // Before the keyboard is taken, so that none of these ends the process with the terminal in
    // raw mode. There Ctrl-C is a key instead of a signal.
    let mut stop_requests = StopRequests::listen()?;

    // Keys only when a person is typing: with input piped in there is no keyboard to read.
    let (keys, mut pressed) = if io::stdin().is_terminal() {
        let (keys, pressed) = Keys::start().context("cannot read the keyboard")?;
        (Some(keys), Some(pressed))
    } else {
        (None, None)
    };
    let style = if keys.is_some() {
        Style::RAW_TERMINAL
    } else {
        Style::PLAIN
    };
    log::set_screen(if keys.is_some() {
        log::Screen::RawTerminal
    } else if io::stdout().is_terminal() {
        log::Screen::ProgressLine
    } else {
        log::Screen::Quiet
    });

    let mut shown: Option<Arc<Track>> = None;
    let mut stdout = io::stdout();
    loop {
        let current = playback.borrow_and_update().clone();
        let (playing, status) = {
            let state = roster.borrow_and_update();
            (state.current.is_some(), Status::of(&state))
        };
        if is_over(&current, playing) {
            break;
        }
        if let Some(track) = newly_started(shown.as_ref(), &current) {
            if shown.is_some() {
                output::finish(&mut stdout, style)?;
            }
            let name = output::rendered(format, track, stdout.is_terminal());
            output::now_playing(&mut stdout, style, &name)?;
            shown = Some(Arc::clone(track));
        }
        output::progress(&mut stdout, style, &current, &status)?;

        tokio::select! {
            changed = playback.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            changed = roster.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            key = next_key(&mut pressed) => {
                let Some(key) = key else {
                    pressed = None;
                    continue;
                };
                match keys::action(key) {
                    Some(Action::Quit) => break,
                    Some(action) => {
                        let state = roster.borrow().clone();
                        if let Err(error) = controls::apply(action, player, &state).await {
                            tracing::debug!(%error, ?action, "a key did not take effect");
                        }
                    }
                    None => {}
                }
            }
            () = stop_requests.next() => break,
        }
    }
    output::finish(&mut stdout, style)?;
    drop(keys);
    Ok(())
}

/// Applies the flags given and starts playing: the files, from a playlist of their own, or with
/// none where the last session left off.
async fn start(player: &Player, turn: OpenTurn, files: Vec<PathBuf>, flags: Flags) -> Result<()> {
    let Flags {
        order,
        volume,
        replaygain,
    } = flags;
    let modes = Modes {
        order: order.map(Into::into),
        volume: volume.map(Volume::from_db),
        replay_gain: replaygain.map(Into::into),
    };
    if files.is_empty() {
        player.set_modes(modes).await?;
        return match player.play().await {
            Err(error @ PlayerError::NothingToPlay) => {
                Err(error).context("nothing to play: give some files, or scan a directory first")
            }
            result => Ok(result?),
        };
    }
    match player.play_files(turn, files, modes).await {
        Err(error @ (PlayerError::CannotPlay { .. } | PlayerError::Engine(_))) => {
            Err(error).context("nothing could be played")
        }
        result => Ok(result?),
    }
}

/// The next key from the keyboard, or never when there is none to read.
async fn next_key(pressed: &mut Option<mpsc::UnboundedReceiver<KeyEvent>>) -> Option<KeyEvent> {
    match pressed {
        Some(pressed) => pressed.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::time::{Duration, Instant};

    use aeri_core::{Source, Transport};
    use aeri_player::send_command;

    use super::*;

    fn track(path: PathBuf) -> Arc<Track> {
        Arc::new(Track::new(Source::File(path)))
    }

    fn active(track: &Arc<Track>) -> PlaybackState {
        PlaybackState::Active {
            track: Arc::clone(track),
            transport: Transport::Playing,
            position: Duration::ZERO,
            output: None,
        }
    }

    fn fake_player() -> (Player, tempfile::TempDir) {
        let (player, _observer, directory) = observed_player();
        (player, directory)
    }

    fn observed_player() -> (Player, aeri_player::FakeSinkObserver, tempfile::TempDir) {
        let sink =
            aeri_player::FakeSink::new(std::num::NonZeroUsize::new(4_096).expect("non-zero"));
        let observer = sink.observer();
        let directory = tempfile::tempdir().expect("a temporary directory");
        let player = Player::with_fake_sink(sink, 1, &directory.path().join("library.db"))
            .expect("the player opens");
        (player, observer, directory)
    }

    /// What `play` without paths or flags says when it cannot start.
    async fn why_it_cannot_continue(player: &Player) -> String {
        let flags = Flags {
            order: None,
            volume: None,
            replaygain: None,
        };
        let error = start(player, player.open_turn(), Vec::new(), flags)
            .await
            .expect_err("it cannot start");
        format!("{error:?}")
    }

    #[tokio::test]
    async fn continuing_when_the_output_cannot_be_opened_names_the_output() {
        let (player, observer, _directory) = observed_player();
        let playlist = player
            .create_playlist("songs".to_owned())
            .await
            .expect("runs");
        player
            .append_tracks(playlist, vec![track(PathBuf::from("sine.flac"))])
            .await
            .expect("exists");
        player.set_active(playlist).await.expect("exists");
        observer.refuse();

        let said = why_it_cannot_continue(&player).await;

        assert!(said.contains("cannot use the audio output"), "{said}");
        assert!(!said.contains("nothing to play"), "{said}");
    }

    #[tokio::test]
    async fn continuing_with_nothing_to_play_says_what_to_do() {
        let (player, _directory) = fake_player();

        let said = why_it_cannot_continue(&player).await;

        assert!(
            said.starts_with("nothing to play: give some files, or scan a directory first"),
            "{said}"
        );
    }

    #[test]
    fn playback_is_over_only_when_the_engine_is_stopped_and_the_player_has_nothing_current() {
        let song = track(PathBuf::from("a.flac"));

        assert!(is_over(&PlaybackState::Stopped, false));
        assert!(!is_over(&PlaybackState::Stopped, true));
        assert!(!is_over(&active(&song), false));
        assert!(!is_over(&active(&song), true));
    }

    #[test]
    fn a_track_is_announced_once_and_again_when_a_different_one_starts() {
        let first = track(PathBuf::from("a.flac"));
        let second = track(PathBuf::from("a.flac"));

        let (playing_first, playing_second) = (active(&first), active(&second));

        let at_start = newly_started(None, &playing_first).expect("the first is announced");
        assert!(Arc::ptr_eq(at_start, &first));
        assert!(newly_started(Some(&first), &playing_first).is_none());
        let next = newly_started(Some(&first), &playing_second).expect("a new offer is announced");
        assert!(Arc::ptr_eq(next, &second));
        assert!(newly_started(Some(&first), &PlaybackState::Stopped).is_none());
        assert!(newly_started(None, &PlaybackState::Stopped).is_none());
    }

    #[tokio::test]
    async fn playing_can_be_stopped_from_outside() {
        let (player, observer, directory) = observed_player();
        // The track cannot end by itself, so only the command ends the playing.
        observer.hold();
        let database = directory.path().join("library.db");
        let stopper = std::thread::Builder::new()
            .name("test-sender".into())
            .spawn(move || {
                // It listens before it plays, so a stop sent too soon would be played over.
                let started = Instant::now();
                while !aeri_player::remote_status(&database, "", false)
                    .is_ok_and(|status| status.heard.is_some())
                {
                    assert!(started.elapsed() < Duration::from_secs(10), "it plays");
                    std::thread::sleep(Duration::from_millis(5));
                }
                send_command(&database, RemoteCommand::Stop).expect("it is stopped");
            })
            .expect("the thread starts");
        let flags = Flags {
            order: None,
            volume: None,
            replaygain: None,
        };
        let format =
            script::format(script::DEFAULT_FORMAT, &player.fallbacks()).expect("it parses");

        tokio::time::timeout(
            Duration::from_secs(10),
            play(&player, vec![PathBuf::from("sine.flac")], flags, &format),
        )
        .await
        .expect("the stop ends it")
        .expect("it plays");

        stopper.join().expect("the sender did not panic");
    }

    /// Names the folder a process started to play keeps its library in, and marks it as that
    /// process.
    const PLAY_IN: &str = "AERI_TEST_PLAY_IN";

    /// What that process does: plays a track that cannot end by itself, to no device.
    async fn play_until_ended(directory: &Path) {
        let sink =
            aeri_player::FakeSink::new(std::num::NonZeroUsize::new(4_096).expect("non-zero"));
        sink.observer().hold();
        let player = Player::with_fake_sink(sink, 1, &directory.join("library.db"))
            .expect("the player opens");
        let flags = Flags {
            order: None,
            volume: None,
            replaygain: None,
        };
        let format =
            script::format(script::DEFAULT_FORMAT, &player.fallbacks()).expect("it parses");
        play(&player, vec![PathBuf::from("sine.flac")], flags, &format)
            .await
            .expect("it plays");
    }

    /// A process running [`play_until_ended`], which has said what it plays.
    struct Playing {
        process: Child,
        directory: tempfile::TempDir,
    }

    impl Playing {
        /// Starts one with `shell` run first, by a shell that then becomes this test binary,
        /// and with nothing to read keys from.
        fn start(shell: &str) -> Self {
            Self::reading(shell, Stdio::null())
        }

        /// As [`Self::start`], with `stdin` as its standard input.
        fn reading(shell: &str, stdin: Stdio) -> Self {
            let module = module_path!().split_once("::").expect("in the crate").1;
            let directory = tempfile::tempdir().expect("a temporary directory");
            let mut process = Command::new("/bin/sh")
                .args(["-c", &format!("{shell} exec \"$0\" \"$@\"")])
                .arg(std::env::current_exe().expect("this test"))
                .args(["--exact", &format!("{module}::an_interrupt_ends_playing")])
                .env(PLAY_IN, directory.path())
                .stdin(stdin)
                .stdout(Stdio::piped())
                .spawn()
                .expect("started");
            let said = BufReader::new(process.stdout.take().expect("piped"));
            let playing = Self { process, directory };
            // Read on a thread of its own, so that one that says nothing fails the test. It goes
            // on reading, so that what is said later has somewhere to go.
            let (lines, said_lines) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("test-reader".into())
                .spawn(move || {
                    for line in said.lines().map_while(Result::ok) {
                        // Nobody listens once it has said what it plays.
                        let _ = lines.send(line);
                    }
                })
                .expect("the thread starts");
            while !said_lines
                .recv_timeout(Duration::from_secs(10))
                .expect("it says what it plays")
                .contains("sine")
            {}
            playing
        }

        /// Sends it the signal `kill` knows by `name`.
        fn send(&self, name: &str) {
            // Time to be listening, were it to listen only once it has said what it plays.
            std::thread::sleep(Duration::from_millis(200));
            let sent = Command::new("kill")
                .args([format!("-{name}"), self.process.id().to_string()])
                .status()
                .expect("kill runs");
            assert!(sent.success());
        }

        fn ends(&mut self) -> ExitStatus {
            let started = Instant::now();
            loop {
                if let Some(status) = self.process.try_wait().expect("asked") {
                    return status;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "it still plays"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Drop for Playing {
        fn drop(&mut self) {
            // One that has ended cannot be killed.
            self.process.kill().ok();
            self.process.wait().ok();
        }
    }

    /// Holds unless the tests are themselves run with SIGINT ignored.
    #[tokio::test]
    async fn an_interrupt_ends_playing() {
        if let Some(directory) = std::env::var_os(PLAY_IN) {
            return play_until_ended(Path::new(&directory)).await;
        }
        let mut playing = Playing::start("");

        playing.send("INT");

        let status = playing.ends();
        assert!(status.success(), "{status}");
    }

    #[test]
    fn playing_goes_on_after_an_interrupt_that_was_ignored_at_start() {
        let mut playing = Playing::start("trap '' INT;");

        playing.send("INT");

        // Long enough for a signal that was listened for to have been acted on.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(playing.process.try_wait().expect("asked"), None);
        send_command(
            &playing.directory.path().join("library.db"),
            RemoteCommand::Stop,
        )
        .expect("it is stopped");
        let status = playing.ends();
        assert!(status.success(), "{status}");
    }

    /// A pseudo-terminal, held open as a terminal emulator holds one.
    struct Terminal {
        /// The emulator's end. Nothing is written to the terminal, so nothing has to be read.
        screen: rustix::fd::OwnedFd,
        /// The program's end, kept open so that its settings outlast the program.
        keyboard: fs_err::File,
    }

    impl Terminal {
        fn open() -> Self {
            use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

            let screen =
                openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("a pseudo-terminal");
            // Or a program started on this terminal would hold it open too.
            rustix::io::fcntl_setfd(&screen, rustix::io::FdFlags::CLOEXEC).expect("set");
            grantpt(&screen).expect("granted");
            unlockpt(&screen).expect("unlocked");
            let name = ptsname(&screen, Vec::new()).expect("it has a name");
            let keyboard = fs_err::OpenOptions::new()
                .read(true)
                .write(true)
                .open(name.to_str().expect("UTF-8"))
                .expect("the terminal opens");
            Self { screen, keyboard }
        }

        fn stdin(&self) -> Stdio {
            let (keyboard, _) = self.keyboard.try_clone().expect("cloned").into_parts();
            keyboard.into()
        }

        /// Every setting of it, as `stty` writes them to be put back.
        fn settings(&self) -> String {
            let output = Command::new("stty")
                .arg("-g")
                .stdin(self.stdin())
                .output()
                .expect("stty runs");
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).expect("UTF-8")
        }
    }

    /// Holds unless the tests are themselves run with SIGINT or SIGHUP ignored.
    #[test]
    fn a_signal_that_ends_playing_leaves_the_terminal_as_it_was() {
        for signal in ["INT", "TERM", "HUP"] {
            let terminal = Terminal::open();
            let before = terminal.settings();
            let mut playing = Playing::reading("", terminal.stdin());
            assert_ne!(terminal.settings(), before, "it reads keys");

            playing.send(signal);

            let status = playing.ends();
            assert_eq!(terminal.settings(), before, "{signal}");
            assert!(status.success(), "{signal}: {status}");
        }
    }

    #[test]
    fn a_terminal_that_closes_ends_playing() {
        let Terminal { screen, keyboard } = Terminal::open();
        let (stdin, _) = keyboard.into_parts();
        let mut playing = Playing::reading("", stdin.into());

        drop(screen);
        playing.send("HUP");

        let status = playing.ends();
        assert!(status.success(), "{status}");
    }

    #[test]
    fn playing_goes_on_after_a_hangup_that_was_ignored_at_start() {
        let mut playing = Playing::start("trap '' HUP;");

        playing.send("HUP");

        // Long enough for a signal that was listened for to have been acted on.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(playing.process.try_wait().expect("asked"), None);
        send_command(
            &playing.directory.path().join("library.db"),
            RemoteCommand::Stop,
        )
        .expect("it is stopped");
        let status = playing.ends();
        assert!(status.success(), "{status}");
    }

    /// What `status` prints for the player in `directory`.
    fn status_of(directory: &tempfile::TempDir, format: Option<&str>) -> String {
        let mut out = Vec::new();
        show_status(
            &mut out,
            &directory.path().join("library.db"),
            format,
            false,
        )
        .expect("status succeeds");
        String::from_utf8(out).expect("UTF-8")
    }

    #[tokio::test]
    async fn status_says_stopped_playing_or_paused_and_with_a_format_only_the_track() {
        let (player, observer, directory) = observed_player();
        observer.hold();
        let _listener = listen(&player).expect("it listens");

        assert_eq!(status_of(&directory, None), "stopped  default  0.0 dB\n");
        assert_eq!(status_of(&directory, Some("{title}")), "");

        let playlist = player
            .create_playlist("songs".to_owned())
            .await
            .expect("runs");
        player
            .append_tracks(playlist, vec![track(PathBuf::from("sine.flac"))])
            .await
            .expect("exists");
        player.set_active(playlist).await.expect("exists");
        player.play().await.expect("it plays");
        observer.allow(5_000);
        let mut playback = player.playback();
        let playing = playback.wait_for(|state| {
            matches!(
                state,
                PlaybackState::Active {
                    transport: Transport::Playing,
                    ..
                }
            )
        });
        tokio::time::timeout(Duration::from_secs(10), playing)
            .await
            .expect("it starts")
            .expect("the engine runs");

        let said = status_of(&directory, None);
        assert!(
            said.starts_with("sine\nplaying   0:00  1 of 1  default  0.0 dB"),
            "{said:?}"
        );
        assert_eq!(status_of(&directory, Some("<{title}>")), "<sine>\n");

        player.pause().await.expect("it pauses");
        assert_eq!(
            status_of(&directory, None),
            "sine\npaused    0:00  1 of 1  default  0.0 dB\n"
        );
    }

    #[test]
    fn a_mistake_in_a_status_format_is_laid_out_as_play_lays_it_out() {
        let (player, _observer, directory) = observed_player();
        let _listener = listen(&player).expect("it listens");
        let wrong = "{shout(title)}";

        let error = show_status(
            &mut Vec::new(),
            &directory.path().join("library.db"),
            Some(wrong),
            false,
        )
        .expect_err("the format is wrong");

        let as_play = script::format(wrong, &player.fallbacks()).expect_err("it is wrong");
        let rejected = error
            .downcast_ref::<script::Rejected>()
            .expect("laid out already");
        assert_eq!(rejected.to_string(), as_play.to_string());
    }

    #[tokio::test]
    async fn the_next_key_is_the_next_one_sent_and_nothing_when_there_is_no_keyboard() {
        let (send, receive) = mpsc::unbounded_channel();
        send.send(KeyEvent::new(
            crossterm::event::KeyCode::Char('n'),
            crossterm::event::KeyModifiers::NONE,
        ))
        .expect("the receiver is open");
        let mut pressed = Some(receive);

        let key = next_key(&mut pressed).await.expect("a key was sent");
        assert_eq!(key.code, crossterm::event::KeyCode::Char('n'));
        drop(send);
        assert!(next_key(&mut pressed).await.is_none());

        let mut none = None;
        let waited = tokio::time::timeout(Duration::from_millis(30), next_key(&mut none)).await;
        assert!(waited.is_err(), "with no keyboard it should wait forever");
    }
}
