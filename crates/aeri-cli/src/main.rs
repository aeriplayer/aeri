//! The `aeri` command-line player. It depends on `aeri-player` and `aeri-core` only.

mod args;
mod commands;
mod controls;
mod keys;
mod log;
mod output;
mod script;

use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use aeri_core::{PlaybackState, Track, Volume};
use aeri_player::{
    FileAction, Listener, Player, PlayerConfig, PlayerError, PlaylistId, RemoteCommand,
    RemoteError, ReplayGainOptions,
};
use anyhow::{Context as _, Result};
use clap::Parser as _;
use crossterm::event::KeyEvent;
use tokio::sync::mpsc;
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::args::{Cli, Command, Gain, Order};
use crate::keys::{Action, Keys};
use crate::output::{Status, Style};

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
        Command::Rename { files } => {
            relocate(cli.database, cli.config, files, FileAction::Rename).await
        }
        Command::Move { files, to } => {
            relocate(cli.database, cli.config, files, FileAction::Move { to }).await
        }
        Command::Copy { files, to } => {
            relocate(cli.database, cli.config, files, FileAction::Copy { to }).await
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
        Command::Scan { directory } => {
            commands::scan(&open(cli.database, cli.config.clone())?, &directory).await
        }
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

async fn open_and_play(
    database: Option<PathBuf>,
    config: Option<PathBuf>,
    paths: &[PathBuf],
    flags: Flags,
    format: Option<String>,
) -> Result<()> {
    // Report a bad path before opening the library or the audio device.
    let files = commands::files_to_play(paths).await?;
    let player = open(database, config)?;
    let format = script::format(
        format.as_deref().unwrap_or(script::DEFAULT_FORMAT),
        &player.fallbacks(),
    )?;
    play(&player, files, flags, &format).await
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
fn open(database: Option<PathBuf>, config: Option<PathBuf>) -> Result<Player> {
    let named = database.clone();
    let database = database_or_default(database)?;
    let config = match config {
        Some(path) => path,
        None => aeri_player::default_settings()?,
    };
    Player::open(PlayerConfig::new(
        aeri_player::prepare_database(database)?,
        config,
    ))
    .map_err(|error| {
        let hint = error.restore_may_help().then(|| {
            format!(
                "; `{}` lists the copies of the database that can be put back",
                output::restore_command(named.as_deref())
            )
        });
        anyhow::Error::new(error).context(format!(
            "cannot start the player{}",
            hint.unwrap_or_default()
        ))
    })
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

/// The playlist that `play` with paths makes, emptied each time so that runs do not pile up.
const RUN_PLAYLIST: &str = "play";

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
    start(player, files, flags).await?;
    let _listener = listen(player);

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
            interrupted = tokio::signal::ctrl_c() => {
                interrupted.context("cannot listen for Ctrl-C")?;
                break;
            }
        }
    }
    output::finish(&mut stdout, style)?;
    drop(keys);
    Ok(())
}

/// Applies the flags given and starts playing: the files, from a playlist of their own, or with
/// none where the last session left off.
async fn start(player: &Player, files: Vec<PathBuf>, flags: Flags) -> Result<()> {
    let Flags {
        order,
        volume,
        replaygain,
    } = flags;
    if let Some(order) = order {
        player.set_order(order.into()).await?;
    }
    if let Some(db) = volume {
        player.set_volume(Volume::from_db(db)).await?;
    }
    if let Some(gain) = replaygain {
        player.set_replay_gain(gain.into()).await?;
    }
    if files.is_empty() {
        return match player.play().await {
            Err(error @ PlayerError::NothingToPlay) => {
                Err(error).context("nothing to play: give some files, or scan a directory first")
            }
            result => Ok(result?),
        };
    }
    let playlist = run_playlist(player).await?;
    let entries = player.append(playlist, files).await?;
    let first = entries.first().context("nothing could be played")?;
    player.set_active(playlist).await?;
    player
        .play_entry(playlist, *first)
        .await
        .context("nothing could be played")?;
    Ok(())
}

/// The playlist for this run: the one left by an earlier run, emptied, or a new one.
async fn run_playlist(player: &Player) -> Result<PlaylistId> {
    let earlier = player
        .subscribe()
        .borrow()
        .playlists
        .iter()
        .find(|list| list.name() == RUN_PLAYLIST)
        .cloned();
    let Some(earlier) = earlier else {
        return Ok(player.create_playlist(RUN_PLAYLIST.to_owned()).await?);
    };
    let entries: Vec<_> = earlier.entries().iter().map(|entry| entry.id).collect();
    if !entries.is_empty() {
        player.remove(earlier.id(), entries).await?;
    }
    Ok(earlier.id())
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
    use std::time::Duration;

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
        let error = start(player, Vec::new(), flags)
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

    fn names_and_sizes(player: &Player) -> Vec<(String, usize)> {
        player
            .subscribe()
            .borrow()
            .playlists
            .iter()
            .map(|list| (list.name().to_owned(), list.len()))
            .collect()
    }

    #[tokio::test]
    async fn the_playlist_for_a_run_is_made_once_and_emptied_each_time_after() {
        let (player, _directory) = fake_player();
        let other = player
            .create_playlist("other".to_owned())
            .await
            .expect("runs");
        player
            .append_tracks(other, vec![track(PathBuf::from("x.flac"))])
            .await
            .expect("exists");

        let first = run_playlist(&player).await.expect("made");
        player
            .append_tracks(
                first,
                vec![
                    track(PathBuf::from("a.flac")),
                    track(PathBuf::from("b.flac")),
                ],
            )
            .await
            .expect("exists");
        assert_eq!(
            names_and_sizes(&player),
            [("other".to_owned(), 1), ("play".to_owned(), 2)]
        );

        let second = run_playlist(&player).await.expect("reused");

        assert_eq!(second, first);
        assert_eq!(
            names_and_sizes(&player),
            [("other".to_owned(), 1), ("play".to_owned(), 0)]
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
                // Refused until `play` has started and listens.
                let started = std::time::Instant::now();
                while let Err(error) = send_command(&database, RemoteCommand::Stop) {
                    assert!(matches!(error, RemoteError::NotRunning(_)), "{error}");
                    assert!(started.elapsed() < Duration::from_secs(10), "{error}");
                    std::thread::sleep(Duration::from_millis(5));
                }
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
