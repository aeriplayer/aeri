//! Where the settings file lives (ADR 0044): the XDG configuration directory on every platform,
//! because it is a file meant to be edited by hand.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

const FILE: &str = "config.toml";

/// The settings file for this user.
pub(crate) fn locate() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    path_in(home.as_deref(), config_home.as_deref())
}

/// `$XDG_CONFIG_HOME/aeri/config.toml`, or `~/.config/aeri/config.toml` when that is unset or not
/// an absolute path, as the XDG specification says.
fn path_in(home: Option<&Path>, config_home: Option<&Path>) -> Result<PathBuf> {
    let base = config_home
        .filter(|config_home| config_home.is_absolute())
        .map(Path::to_owned)
        .or_else(|| home.map(|home| home.join(".config")));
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
    fn the_config_home_is_used_when_it_is_set() {
        let path = path_in(Some(Path::new("/home/me")), Some(Path::new("/config")));

        assert_eq!(path.expect("a path"), Path::new("/config/aeri/config.toml"));
    }

    #[test]
    fn an_unset_or_relative_config_home_falls_back_to_dot_config() {
        let home = Some(Path::new("/Users/me"));
        let wanted = Path::new("/Users/me/.config/aeri/config.toml");

        assert_eq!(path_in(home, None).expect("a path"), wanted);
        assert_eq!(
            path_in(home, Some(Path::new("relative/config"))).expect("a path"),
            wanted
        );
    }

    #[test]
    fn without_a_home_directory_there_is_no_path_unless_the_config_home_is_set() {
        assert!(path_in(None, None).is_err());
        assert!(path_in(None, Some(Path::new("relative"))).is_err());
        assert_eq!(
            path_in(None, Some(Path::new("/config"))).expect("a path"),
            Path::new("/config/aeri/config.toml")
        );
    }
}
