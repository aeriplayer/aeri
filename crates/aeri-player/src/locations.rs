//! Where aeri keeps its files by default, the same for every frontend: two
//! frontends that disagreed would open two databases, and the lock that keeps one player per
//! database would protect neither.

use std::io;
use std::path::{Path, PathBuf};

const DATABASE: &str = "library.db";
const SETTINGS: &str = "config.toml";
const LOG: &str = "aeri-gui.log";

/// Why a default location could not be worked out or made.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LocationError {
    /// There is no home directory to put the file under, and no environment variable names one.
    #[error("cannot find a home directory for {what}; set HOME, or name the file")]
    NoHome {
        /// What was being looked for.
        what: &'static str,
    },

    /// The directory for the database could not be made.
    #[error("cannot make {}", path.display())]
    Directory {
        /// The directory.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
}

/// The database for this user on this platform.
///
/// On macOS it is `~/Library/Application Support/aeri/library.db`. On Linux it is
/// `$XDG_DATA_HOME/aeri/library.db`, or `~/.local/share/aeri/library.db` when that is unset or not
/// an absolute path, as the XDG specification says.
///
/// # Errors
///
/// [`LocationError::NoHome`] when no home directory can be found.
pub fn default_database() -> Result<PathBuf, LocationError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    database_in(
        cfg!(target_os = "macos"),
        home.as_deref(),
        data_home.as_deref(),
    )
}

/// The settings file for this user.
///
/// It is `$XDG_CONFIG_HOME/aeri/config.toml`, or `~/.config/aeri/config.toml` when that is unset
/// or not an absolute path, on every platform, because it is a file meant to be edited by hand
///. The layout and key files of a frontend sit beside it.
///
/// # Errors
///
/// [`LocationError::NoHome`] when no home directory can be found.
pub fn default_settings() -> Result<PathBuf, LocationError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    settings_in(home.as_deref(), config_home.as_deref())
}

/// The graphical interface's log for this user on this platform.
///
/// On macOS it is `~/Library/Logs/aeri/aeri-gui.log`. On Linux it is
/// `$XDG_STATE_HOME/aeri/aeri-gui.log`, or `~/.local/state/aeri/aeri-gui.log` when that is unset
/// or not an absolute path.
///
/// # Errors
///
/// [`LocationError::NoHome`] when no home directory can be found.
pub fn default_log() -> Result<PathBuf, LocationError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let state_home = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    log_in(
        cfg!(target_os = "macos"),
        home.as_deref(),
        state_home.as_deref(),
    )
}

/// Makes the directory `database` goes in, and gives the path back.
///
/// # Errors
///
/// [`LocationError::Directory`] when the directory cannot be made.
pub fn prepare_database(database: PathBuf) -> Result<PathBuf, LocationError> {
    if let Some(directory) = database.parent() {
        fs_err::create_dir_all(directory).map_err(|source| LocationError::Directory {
            path: directory.to_owned(),
            source,
        })?;
    }
    Ok(database)
}

fn database_in(
    macos: bool,
    home: Option<&Path>,
    data_home: Option<&Path>,
) -> Result<PathBuf, LocationError> {
    let base = if macos {
        home.map(|home| home.join("Library/Application Support"))
    } else {
        data_home
            .filter(|data_home| data_home.is_absolute())
            .map(Path::to_owned)
            .or_else(|| home.map(|home| home.join(".local/share")))
    };
    base.map(|base| base.join("aeri").join(DATABASE))
        .ok_or(LocationError::NoHome {
            what: "the library",
        })
}

fn settings_in(home: Option<&Path>, config_home: Option<&Path>) -> Result<PathBuf, LocationError> {
    config_home
        .filter(|config_home| config_home.is_absolute())
        .map(Path::to_owned)
        .or_else(|| home.map(|home| home.join(".config")))
        .map(|base| base.join("aeri").join(SETTINGS))
        .ok_or(LocationError::NoHome {
            what: "the settings file",
        })
}

fn log_in(
    macos: bool,
    home: Option<&Path>,
    state_home: Option<&Path>,
) -> Result<PathBuf, LocationError> {
    let base = if macos {
        home.map(|home| home.join("Library/Logs"))
    } else {
        state_home
            .filter(|state_home| state_home.is_absolute())
            .map(Path::to_owned)
            .or_else(|| home.map(|home| home.join(".local/state")))
    };
    base.map(|base| base.join("aeri").join(LOG))
        .ok_or(LocationError::NoHome { what: "the log" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_database_of_this_machine_is_named_for_aeri() {
        let path = default_database().expect("a home directory");

        assert!(path.ends_with("aeri/library.db"), "{}", path.display());
    }

    #[test]
    fn preparing_makes_the_directory_and_gives_the_path_back() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("a/b/library.db");

        let prepared = prepare_database(path.clone()).expect("prepared");

        assert_eq!(prepared, path);
        assert!(directory.path().join("a/b").is_dir());
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_naming_it() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("file");
        fs_err::write(&file, b"").expect("a file");

        let error =
            prepare_database(file.join("inside/library.db")).expect_err("a file is in the way");

        assert!(
            matches!(error, LocationError::Directory { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("inside"), "{error}");
    }

    #[test]
    fn on_macos_the_database_is_in_application_support() {
        let path = database_in(
            true,
            Some(Path::new("/Users/me")),
            Some(Path::new("/ignored")),
        );

        assert_eq!(
            path.expect("a path"),
            Path::new("/Users/me/Library/Application Support/aeri/library.db")
        );
    }

    #[test]
    fn on_linux_the_data_home_is_used_when_it_is_set() {
        let path = database_in(false, Some(Path::new("/home/me")), Some(Path::new("/data")));

        assert_eq!(path.expect("a path"), Path::new("/data/aeri/library.db"));
    }

    #[test]
    fn on_linux_an_unset_or_relative_data_home_falls_back_to_the_home_directory() {
        let home = Some(Path::new("/home/me"));
        let wanted = Path::new("/home/me/.local/share/aeri/library.db");

        assert_eq!(database_in(false, home, None).expect("a path"), wanted);
        assert_eq!(
            database_in(false, home, Some(Path::new("relative/data"))).expect("a path"),
            wanted
        );
    }

    #[test]
    fn without_a_home_directory_there_is_no_database_unless_the_data_home_is_set() {
        assert!(database_in(true, None, None).is_err());
        assert!(database_in(false, None, None).is_err());
        assert_eq!(
            database_in(false, None, Some(Path::new("/data"))).expect("a path"),
            Path::new("/data/aeri/library.db")
        );
    }

    #[test]
    fn the_settings_of_this_machine_are_named_for_aeri() {
        let path = default_settings().expect("a home directory");

        assert!(path.ends_with("aeri/config.toml"), "{}", path.display());
    }

    #[test]
    fn the_config_home_is_used_when_it_is_set() {
        let path = settings_in(Some(Path::new("/home/me")), Some(Path::new("/config")));

        assert_eq!(path.expect("a path"), Path::new("/config/aeri/config.toml"));
    }

    #[test]
    fn an_unset_or_relative_config_home_falls_back_to_dot_config() {
        let home = Some(Path::new("/Users/me"));
        let wanted = Path::new("/Users/me/.config/aeri/config.toml");

        assert_eq!(settings_in(home, None).expect("a path"), wanted);
        assert_eq!(
            settings_in(home, Some(Path::new("relative/config"))).expect("a path"),
            wanted
        );
    }

    #[test]
    fn without_a_home_directory_there_is_no_settings_path_unless_the_config_home_is_set() {
        assert!(settings_in(None, None).is_err());
        assert!(settings_in(None, Some(Path::new("relative"))).is_err());
        assert_eq!(
            settings_in(None, Some(Path::new("/config"))).expect("a path"),
            Path::new("/config/aeri/config.toml")
        );
    }

    #[test]
    fn the_log_of_this_machine_is_named_for_the_gui() {
        let path = default_log().expect("a home directory");

        assert!(path.ends_with("aeri/aeri-gui.log"), "{}", path.display());
    }

    #[test]
    fn on_macos_the_log_is_in_library_logs() {
        let path = log_in(
            true,
            Some(Path::new("/Users/me")),
            Some(Path::new("/ignored")),
        );

        assert_eq!(
            path.expect("a path"),
            Path::new("/Users/me/Library/Logs/aeri/aeri-gui.log")
        );
    }

    #[test]
    fn on_linux_the_log_is_in_the_state_home() {
        let path = log_in(
            false,
            Some(Path::new("/home/me")),
            Some(Path::new("/state")),
        );

        assert_eq!(path.expect("a path"), Path::new("/state/aeri/aeri-gui.log"));
    }

    #[test]
    fn on_linux_an_unset_or_relative_state_home_falls_back_to_the_home_directory() {
        let home = Some(Path::new("/home/me"));
        let wanted = Path::new("/home/me/.local/state/aeri/aeri-gui.log");

        assert_eq!(log_in(false, home, None).expect("a path"), wanted);
        assert_eq!(
            log_in(false, home, Some(Path::new("relative/state"))).expect("a path"),
            wanted
        );
    }

    #[test]
    fn without_a_home_directory_there_is_no_log_path_unless_the_state_home_is_set() {
        assert!(log_in(true, None, None).is_err());
        assert!(log_in(false, None, None).is_err());
        assert_eq!(
            log_in(false, None, Some(Path::new("/state"))).expect("a path"),
            Path::new("/state/aeri/aeri-gui.log")
        );
    }

    #[test]
    fn no_home_says_what_is_missing_and_what_to_do() {
        let error = settings_in(None, None).expect_err("no home");

        assert_eq!(
            error.to_string(),
            "cannot find a home directory for the settings file; set HOME, or name the file"
        );
    }
}
