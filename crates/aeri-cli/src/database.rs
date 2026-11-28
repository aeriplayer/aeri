//! Where the library's database lives (Phase 5, D7): aeri's own derived data, in the
//! per-user data directory, never in the user's music.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};

const FILE: &str = "library.db";

/// The database for this user on this platform.
pub(crate) fn locate() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    path_in(
        cfg!(target_os = "macos"),
        home.as_deref(),
        data_home.as_deref(),
    )
}

/// Makes the directory the database goes in.
pub(crate) fn prepare(path: PathBuf) -> Result<PathBuf> {
    if let Some(directory) = path.parent() {
        fs_err::create_dir_all(directory)
            .with_context(|| format!("cannot make {}", directory.display()))?;
    }
    Ok(path)
}

/// `~/Library/Application Support/aeri/library.db` on macOS; on Linux
/// `$XDG_DATA_HOME/aeri/library.db`, or `~/.local/share/aeri/library.db` when that is unset or
/// not an absolute path, as the XDG specification says.
fn path_in(macos: bool, home: Option<&Path>, data_home: Option<&Path>) -> Result<PathBuf> {
    let base = if macos {
        home.map(|home| home.join("Library/Application Support"))
    } else {
        data_home
            .filter(|data_home| data_home.is_absolute())
            .map(Path::to_owned)
            .or_else(|| home.map(|home| home.join(".local/share")))
    };
    match base {
        Some(base) => Ok(base.join("aeri").join(FILE)),
        None => bail!("cannot find a home directory for the library"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_database_of_this_machine_is_named_for_aeri() {
        let path = locate().expect("a home directory");

        assert!(path.ends_with("aeri/library.db"), "{}", path.display());
    }

    #[test]
    fn preparing_makes_the_directory_and_gives_the_path_back() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("a/b/library.db");

        let prepared = prepare(path.clone()).expect("prepared");

        assert_eq!(prepared, path);
        assert!(directory.path().join("a/b").is_dir());
    }

    #[test]
    fn on_macos_the_database_is_in_application_support() {
        let path = path_in(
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
        let path = path_in(false, Some(Path::new("/home/me")), Some(Path::new("/data")));

        assert_eq!(path.expect("a path"), Path::new("/data/aeri/library.db"));
    }

    #[test]
    fn on_linux_an_unset_or_relative_data_home_falls_back_to_the_home_directory() {
        let home = Some(Path::new("/home/me"));
        let wanted = Path::new("/home/me/.local/share/aeri/library.db");

        assert_eq!(path_in(false, home, None).expect("a path"), wanted);
        assert_eq!(
            path_in(false, home, Some(Path::new("relative/data"))).expect("a path"),
            wanted
        );
    }

    #[test]
    fn without_a_home_directory_there_is_no_path_unless_the_data_home_is_set() {
        assert!(path_in(true, None, None).is_err());
        assert!(path_in(false, None, None).is_err());
        assert_eq!(
            path_in(false, None, Some(Path::new("/data"))).expect("a path"),
            Path::new("/data/aeri/library.db")
        );
    }
}
