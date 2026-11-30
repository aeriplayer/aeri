//! What opening aeri needs before a window: where its files are, the player, the layout.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use aeri_layout::DEFAULT_LAYOUT;
use aeri_player::{
    LocationError, Player, PlayerConfig, PlayerError, default_database, default_settings,
    prepare_database,
};
use aeri_script::Fallbacks;

use crate::failure::Failure;
use crate::load::{LoadError, Loaded, load};
use crate::widget::WidgetEntry;

const LAYOUT_FILE: &str = "layout.toml";

/// Where aeri's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Locations {
    pub(crate) database: PathBuf,
    pub(crate) settings: PathBuf,
    pub(crate) layout: PathBuf,
}

impl Locations {
    /// The default places for this user: the layout sits beside the settings (ADR 0052).
    pub(crate) fn resolve() -> Result<Self, LocationError> {
        let settings = default_settings()?;
        Ok(Self {
            database: default_database()?,
            layout: settings.with_file_name(LAYOUT_FILE),
            settings,
        })
    }
}

/// A player and the layout it is shown in.
pub(crate) struct Ready {
    pub(crate) player: Player,
    pub(crate) loaded: Loaded,
}

/// Opens the player and reads the layout, or says why not.
pub(crate) fn prepare(locations: &Locations, registry: &[WidgetEntry]) -> Result<Ready, Failure> {
    let database =
        prepare_database(locations.database.clone()).map_err(|error| location_failure(&error))?;
    let player = Player::open(PlayerConfig::new(database, locations.settings.clone()))
        .map_err(|error| player_failure(&error, locations))?;
    let loaded = read_layout(&locations.layout, registry, &player.fallbacks())?;
    Ok(Ready { player, loaded })
}

/// Reads the layout file at `path`, writing the default there first when there is none, and
/// reads every widget's settings.
pub(crate) fn read_layout(
    path: &Path,
    registry: &[WidgetEntry],
    fallbacks: &Fallbacks,
) -> Result<Loaded, Failure> {
    let source = ensure_layout_file(path).map_err(|error| {
        Failure::new(
            "The layout file cannot be read",
            format!("{}: {error}", path.display()),
        )
    })?;
    load(&source, registry, fallbacks).map_err(|error| layout_failure(path, &error))
}

/// The text of the layout file, which is written first, once, with the default layout when it does
/// not exist (ADR 0052). aeri never writes it again.
fn ensure_layout_file(path: &Path) -> io::Result<String> {
    if let Some(directory) = path.parent() {
        fs_err::create_dir_all(directory)?;
    }
    match fs_err::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(DEFAULT_LAYOUT.as_bytes())?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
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
        other => Failure::new(
            "aeri cannot start",
            format!("{}\n\n{}", chain(other), locations.settings.display()),
        ),
    }
}

/// An error and its causes, outermost first.
fn chain(error: &(dyn std::error::Error + 'static)) -> String {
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
