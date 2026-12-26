//! aeri's settings files, `config.toml`, `layout.toml` and `keys.toml`: how each is read, and how
//! it is made on a first run.

use std::ffi::OsString;
use std::fs::Permissions;
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// One of aeri's settings files, with the text it held when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    path: PathBuf,
    text: String,
}

/// Why a settings file could not be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigFileError {
    /// The file cannot be read.
    #[error("cannot read {}", path.display())]
    Read {
        /// The settings file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },

    /// There is no file, and the default text cannot be written to it.
    #[error("cannot create {}", path.display())]
    Create {
        /// The settings file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },
}

impl ConfigFile {
    /// Reads the file at `path`. A file that does not exist is created first, holding `default`,
    /// along with its directory.
    ///
    /// The new file appears whole or not at all, and never replaces one that is already there.
    /// A filesystem with neither hard links nor a rename that refuses to replace, exFAT on macOS
    /// among them, can do that for no new file: creating one there is an error.
    ///
    /// # Errors
    ///
    /// [`ConfigFileError`], naming the file.
    pub fn open(path: &Path, default: &str) -> Result<Self, ConfigFileError> {
        Self::open_with(path, default, |_| Ok(()))
    }

    /// What the file held when it was read.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// [`open`](Self::open), running `written` when the default text is on disk and not yet at
    /// `path`: where the write can still fail, and another process can create the file.
    fn open_with(
        path: &Path,
        default: &str,
        written: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<Self, ConfigFileError> {
        let read = |source| ConfigFileError::Read {
            path: path.to_owned(),
            source,
        };
        let text = match fs_err::read_to_string(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                create(path, default, written).map_err(|source| ConfigFileError::Create {
                    path: path.to_owned(),
                    source,
                })?;
                fs_err::read_to_string(path).map_err(read)?
            }
            other => other.map_err(read)?,
        };
        Ok(Self {
            path: path.to_owned(),
            text,
        })
    }
}

/// Puts a file holding `default` at `path` in one step, unless something is already there, which
/// is left as it is.
fn create(
    path: &Path,
    default: &str,
    written: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    fs_err::create_dir_all(directory)?;
    let mut prefix = OsString::from(".");
    prefix.push(name);
    let mut file = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".aeri-tmp")
        // The mode any new file gets, less the umask; a temporary file's own is owner-only.
        .permissions(Permissions::from_mode(0o666))
        .tempfile_in(directory)?;
    file.write_all(default.as_bytes())?;
    // On disk before it has the name, so that a crash cannot leave an empty file there.
    file.as_file().sync_all()?;
    written(path)?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error),
    }
}

#[cfg(test)]
mod tests;
