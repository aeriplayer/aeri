//! What opening aeri needs before a window: where its files are, the player, the layout.

use std::path::{Path, PathBuf};

use aeri_layout::{DEFAULT_KEYS, DEFAULT_LAYOUT, Keymap};
use aeri_player::{
    ConfigFile, Front, HandOverError, LocationError, Player, PlayerConfig, PlayerError, Reached,
    RemoteError, RemotePlay, default_database, default_settings, open_or_hand_over,
    prepare_database, remote_bring_forward, remote_play,
};
use aeri_script::Fallbacks;

use crate::failure::Failure;
use crate::load::{LoadError, Loaded, load};
use crate::opened::Opened;
use crate::widget::WidgetEntry;

const LAYOUT_FILE: &str = "layout.toml";
const KEYS_FILE: &str = "keys.toml";

/// Where aeri's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Locations {
    pub(crate) database: PathBuf,
    pub(crate) settings: PathBuf,
    pub(crate) layout: PathBuf,
    pub(crate) keys: PathBuf,
}

impl Locations {
    /// The default places for this user, or why there are none: the layout sits beside the settings.
    pub(crate) fn resolve() -> Result<Self, Failure> {
        let settings = default_settings().map_err(|error| location_failure(&error))?;
        Ok(Self {
            database: default_database().map_err(|error| location_failure(&error))?,
            layout: settings.with_file_name(LAYOUT_FILE),
            keys: settings.with_file_name(KEYS_FILE),
            settings,
        })
    }
}

/// A player and the layout it is shown in.
pub(crate) struct Ready {
    pub(crate) player: Player,
    pub(crate) loaded: Loaded,
    /// The layout file, which `loaded` was read from and the window saves to.
    pub(crate) layout: ConfigFile,
    pub(crate) keymap: Keymap,
    pub(crate) keys_path: PathBuf,
}

/// Opens the player, or has the aeri that is already running open `opened` and bring its window
/// forward. `None` when that one has done it all, and why not when something is to be shown.
/// Blocks.
pub(crate) fn start(locations: &Locations, opened: &Opened) -> Result<Option<Player>, Failure> {
    let database =
        prepare_database(locations.database.clone()).map_err(|error| location_failure(&error))?;
    let config = PlayerConfig::new(database.clone(), locations.settings.clone());
    let reached = open_or_hand_over(
        || Player::open(config.clone()),
        || hand_over(&database, opened),
    );
    match reached {
        Ok(Reached::Here(player)) => Ok(Some(player)),
        Ok(Reached::There((Front::Brought, _))) => Ok(None),
        // The running one is in a terminal: with files it was given them, and they are done.
        Ok(Reached::There((Front::NoWindow, problems))) => {
            if *opened == Opened::default() {
                Err(player_failure(&PlayerError::InUse { database }, locations))
            } else if problems.is_empty() {
                Ok(None)
            } else {
                Err(Failure::new(
                    "aeri could not open everything",
                    problems.join("\n"),
                ))
            }
        }
        Err(HandOverError::Open(error)) => Err(player_failure(&error, locations)),
        Err(error @ HandOverError::Busy) => Err(Failure::new("aeri is busy", error.to_string())),
        Err(error) => Err(Failure::new(
            "aeri cannot reach the one that is open",
            chain(&error),
        )),
    }
}

/// Has the running aeri open `opened` and bring its window forward, and returns whether it has
/// one and what could not be opened.
fn hand_over(database: &Path, opened: &Opened) -> Result<(Front, Vec<String>), RemoteError> {
    let mut problems = opened.left_out.clone();
    // With no paths it would resume, which is not asked for.
    if !opened.paths.is_empty() {
        let played = remote_play(
            database,
            &RemotePlay {
                paths: opened.paths.clone(),
                order: None,
                volume: None,
                replay_gain: None,
                // The track that starts is not used, and a request has to name one.
                format: "{title}".to_owned(),
                escape_values: false,
            },
        )?;
        problems.extend(played.left_out);
        problems.extend(played.outcome.err());
    }
    let front = remote_bring_forward(database, &problems)?;
    Ok((front, problems))
}

/// Reads the layout and the keys for `player`, or says why not, and then has it notice what
/// changed while aeri was closed. For every player the window is about to show.
pub(crate) fn prepare(
    locations: &Locations,
    player: Player,
    registry: &[WidgetEntry],
) -> Result<Ready, Failure> {
    let (loaded, layout) = read_layout(&locations.layout, registry, &player.fallbacks())?;
    let keymap = read_keymap(&locations.keys)?;
    // The window opens whether or not it can: what is shown is what aeri last knew.
    if let Err(error) = player.rescan() {
        tracing::warn!(
            "what changed while aeri was closed is not looked for: {}",
            chain(&error)
        );
    }
    Ok(Ready {
        player,
        loaded,
        layout,
        keymap,
        keys_path: locations.keys.clone(),
    })
}

/// Reads the layout file at `path`, writing the default there first when there is none, and
/// reads every widget's settings.
pub(crate) fn read_layout(
    path: &Path,
    registry: &[WidgetEntry],
    fallbacks: &Fallbacks,
) -> Result<(Loaded, ConfigFile), Failure> {
    let file = ConfigFile::open(path, DEFAULT_LAYOUT)
        .map_err(|error| Failure::new("The layout file cannot be read", chain(&error)))?;
    match load(file.text(), registry, fallbacks) {
        Ok(loaded) => Ok((loaded, file)),
        Err(error) => Err(layout_failure(path, &error)),
    }
}

/// Reads the keymap file at `path`, writing the default there first when there is none, and checks
/// that every action and context in it is one aeri has.
pub(crate) fn read_keymap(path: &Path) -> Result<Keymap, Failure> {
    let file = ConfigFile::open(path, DEFAULT_KEYS)
        .map_err(|error| Failure::new("The keys file cannot be read", chain(&error)))?;
    Keymap::parse(file.text(), &crate::actions::ids(), &crate::keys::CONTEXTS)
        .map_err(|error| keys_failure(path, error.line, error.column, &error.message))
}

fn layout_failure(path: &Path, error: &LoadError) -> Failure {
    Failure::new(
        "The layout file cannot be used",
        format!(
            "{}:{}:{}: {}\n\nFix the file, or delete it to get the default layout back.",
            path.display(),
            error.line,
            error.column,
            error.message
        ),
    )
}

/// The failure for a keys file that cannot be used, at `line` and `column` of it.
pub(crate) fn keys_failure(path: &Path, line: usize, column: usize, message: &str) -> Failure {
    Failure::new(
        "The keys file cannot be used",
        format!(
            "{}:{line}:{column}: {message}\n\nFix the file, or delete it to get the default keys back.",
            path.display()
        ),
    )
}

fn location_failure(error: &LocationError) -> Failure {
    Failure::new("aeri cannot find its files", chain(error))
}

fn player_failure(error: &PlayerError, locations: &Locations) -> Failure {
    match error {
        PlayerError::InUse { database } => Failure::new(
            "aeri is already open",
            format!(
                "Another aeri has {} open. Close it and start this one again.",
                database.display()
            ),
        ),
        other => {
            let hint = if other.restore_may_help() {
                "To put back a copy of the database, run `aeri restore` in a terminal.\n\n"
            } else {
                ""
            };
            Failure::new(
                "aeri cannot start",
                format!("{}\n\n{hint}{}", chain(other), locations.settings.display()),
            )
        }
    }
}

/// An error and its causes, outermost first.
pub(crate) fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        text.push_str(": ");
        text.push_str(&next.to_string());
        cause = next.source();
    }
    text
}

#[cfg(test)]
mod tests;
