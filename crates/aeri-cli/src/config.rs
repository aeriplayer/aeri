//! Where the settings file lives (ADR 0044): in the per-user configuration directory, beside
//! where the database is on macOS and apart from it on Linux.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

const FILE: &str = "config.toml";

/// The settings file for this user on this platform.
pub(crate) fn locate() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    path_in(
        cfg!(target_os = "macos"),
        home.as_deref(),
        config_home.as_deref(),
    )
}

/// `~/Library/Application Support/aeri/config.toml` on macOS; on Linux
/// `$XDG_CONFIG_HOME/aeri/config.toml`, or `~/.config/aeri/config.toml` when that is unset or not
/// an absolute path, as the XDG specification says.
fn path_in(macos: bool, home: Option<&Path>, config_home: Option<&Path>) -> Result<PathBuf> {
    let base = if macos {
        home.map(|home| home.join("Library/Application Support"))
    } else {
        config_home
            .filter(|config_home| config_home.is_absolute())
            .map(Path::to_owned)
            .or_else(|| home.map(|home| home.join(".config")))
    };
    match base {
        Some(base) => Ok(base.join("aeri").join(FILE)),
        None => bail!("cannot find a home directory for the settings file"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_of_this_machine_are_named_for_aeri() {
        let path = locate().expect("a home directory");

        assert!(path.ends_with("aeri/config.toml"), "{}", path.display());
    }

    #[test]
    fn on_macos_the_settings_are_in_application_support() {
        let path = path_in(
            true,
            Some(Path::new("/Users/me")),
            Some(Path::new("/ignored")),
        );

        assert_eq!(
            path.expect("a path"),
            Path::new("/Users/me/Library/Application Support/aeri/config.toml")
        );
    }

    #[test]
    fn on_linux_the_config_home_is_used_when_it_is_set() {
        let path = path_in(
            false,
            Some(Path::new("/home/me")),
            Some(Path::new("/config")),
        );

        assert_eq!(path.expect("a path"), Path::new("/config/aeri/config.toml"));
    }

    #[test]
    fn on_linux_an_unset_or_relative_config_home_falls_back_to_dot_config() {
        let home = Some(Path::new("/home/me"));
        let wanted = Path::new("/home/me/.config/aeri/config.toml");

        assert_eq!(path_in(false, home, None).expect("a path"), wanted);
        assert_eq!(
            path_in(false, home, Some(Path::new("relative/config"))).expect("a path"),
            wanted
        );
    }

    #[test]
    fn without_a_home_directory_there_is_no_path_unless_the_config_home_is_set() {
        assert!(path_in(true, None, None).is_err());
        assert!(path_in(false, None, None).is_err());
        assert_eq!(
            path_in(false, None, Some(Path::new("/config"))).expect("a path"),
            Path::new("/config/aeri/config.toml")
        );
    }
}
