//! What opening aeri needs before a window: where its files are, the player, the layout.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use aeri_layout::{DEFAULT_KEYS, DEFAULT_LAYOUT, Keymap};
use aeri_player::{
    LocationError, Player, PlayerConfig, PlayerError, default_database, default_settings,
    prepare_database,
};
use aeri_script::Fallbacks;

use crate::failure::Failure;
use crate::load::{LoadError, Loaded, load};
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
    /// The default places for this user: the layout sits beside the settings.
    pub(crate) fn resolve() -> Result<Self, LocationError> {
        let settings = default_settings()?;
        Ok(Self {
            database: default_database()?,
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
    pub(crate) keymap: Keymap,
    pub(crate) keys_path: PathBuf,
}

/// Opens the player and reads the layout, or says why not.
pub(crate) fn prepare(locations: &Locations, registry: &[WidgetEntry]) -> Result<Ready, Failure> {
    let database =
        prepare_database(locations.database.clone()).map_err(|error| location_failure(&error))?;
    let player = Player::open(PlayerConfig::new(database, locations.settings.clone()))
        .map_err(|error| player_failure(&error, locations))?;
    let loaded = read_layout(&locations.layout, registry, &player.fallbacks())?;
    let keymap = read_keymap(&locations.keys)?;
    Ok(Ready {
        player,
        loaded,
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
) -> Result<Loaded, Failure> {
    let source = ensure_file(path, DEFAULT_LAYOUT).map_err(|error| {
        Failure::new(
            "The layout file cannot be read",
            format!("{}: {error}", path.display()),
        )
    })?;
    load(&source, registry, fallbacks).map_err(|error| layout_failure(path, &error))
}

/// Reads the keymap file at `path`, writing the default there first when there is none, and checks
/// that every action and context in it is one aeri has.
pub(crate) fn read_keymap(path: &Path) -> Result<Keymap, Failure> {
    let source = ensure_file(path, DEFAULT_KEYS).map_err(|error| {
        Failure::new(
            "The keys file cannot be read",
            format!("{}: {error}", path.display()),
        )
    })?;
    Keymap::parse(&source, &crate::actions::ids(), &crate::keys::CONTEXTS)
        .map_err(|error| keys_failure(path, error.line, error.column, &error.message))
}

/// The text of the file at `path`, which is written first, once, with `default` when it does not
/// exist. aeri never writes it again.
fn ensure_file(path: &Path, default: &str) -> io::Result<String> {
    if let Some(directory) = path.parent() {
        fs_err::create_dir_all(directory)?;
    }
    match fs_err::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(default.as_bytes())?,
        Err(error) => {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
    }
    fs_err::read_to_string(path)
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
    Failure::new("aeri cannot find its files", error.to_string())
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
