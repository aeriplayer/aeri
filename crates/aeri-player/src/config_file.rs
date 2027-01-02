//! aeri's settings files, `config.toml`, `layout.toml`, `keys.toml` and the layouts in
//! `layouts/`: how each is read, how it is made on a first run, and how aeri changes it without
//! losing what the user wrote.

use std::ffi::OsString;
use std::fs::Permissions;
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

mod rewrite;

/// One of aeri's settings files, with the text it held when it was last read or saved.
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

/// Why a change to a settings file was not saved. The file is as it was.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigEditError<E> {
    /// The file cannot be read.
    #[error("cannot read {}", path.display())]
    Read {
        /// The settings file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: io::Error,
    },

    /// Something else has written the file since this [`ConfigFile`] read it.
    /// [`reload`](ConfigFile::reload) reads it again.
    #[error("{} changed since aeri read it; reload it and try again", path.display())]
    Changed {
        /// The settings file.
        path: PathBuf,
    },

    /// The file is not TOML, so there is nothing to change a value in.
    #[error("{} is not valid TOML; fix the file, then reload it", path.display())]
    Invalid {
        /// The settings file.
        path: PathBuf,
        /// Where it goes wrong.
        #[source]
        source: toml::de::Error,
    },

    /// The file's own check refuses the changed text, which aeri would not read at its next start.
    #[error("the change would leave {} unusable", path.display())]
    Rejected {
        /// The settings file.
        path: PathBuf,
        /// What the check said.
        #[source]
        source: E,
    },

    /// The changed table cannot be written as TOML.
    #[error("cannot write the change to {} as TOML", path.display())]
    Unwritable {
        /// The settings file.
        path: PathBuf,
    },

    /// The new text cannot be put in the file's place.
    #[error("cannot write {}", path.display())]
    Write {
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

    /// Reads the file at `path`, which must be there.
    ///
    /// # Errors
    ///
    /// [`ConfigFileError::Read`].
    pub fn read(path: &Path) -> Result<Self, ConfigFileError> {
        let mut file = Self {
            path: path.to_owned(),
            text: String::new(),
        };
        file.reload()?;
        Ok(file)
    }

    /// The names, without `.toml`, of the TOML files in `directory`, in no particular order:
    /// none when there is no such directory. A name that is not Unicode is left out.
    ///
    /// # Errors
    ///
    /// [`ConfigFileError::Read`], naming the directory.
    pub fn names_in(directory: &Path) -> Result<Vec<String>, ConfigFileError> {
        let read = |source| ConfigFileError::Read {
            path: directory.to_owned(),
            source,
        };
        let entries = match fs_err::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(read(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let path = entry.map_err(read)?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "toml")
                && path.is_file()
                && let Some(name) = path.file_stem().and_then(|stem| stem.to_str())
            {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    /// Removes the file at `path`, if it is there. Of a symbolic link, the link goes.
    ///
    /// # Errors
    ///
    /// What the operating system said, naming the file.
    pub fn delete(path: &Path) -> io::Result<()> {
        match fs_err::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Where the file is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the file held when it was last read or saved.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Changes values in the file: `change` edits the file's table, and only what it changes is
    /// rewritten. Everything else keeps its comments, order and spelling, and a changed value
    /// keeps the comments around it. A deleted entry takes its own comments with it: those on its
    /// line and those directly above, with no blank line between. A new section goes at the end,
    /// its keys in the order `change` inserted them. Keys of an existing table that `change` only
    /// puts in another order stay where they are.
    ///
    /// A table, a string or a list of them that `change` moves unchanged, deeper, shallower or to
    /// another list, is written with the text and comments it had. One that is altered on the way
    /// is written afresh around the parts of it that did not change, which keep theirs.
    ///
    /// `check` is the parser that reads this file at start: nothing is saved that it refuses. A
    /// change that changes nothing writes nothing.
    ///
    /// The file is replaced in one step, so a crash leaves the old one or the new one, whole. A
    /// symbolic link stays, and what it points to is replaced, with the same permissions. The
    /// first save turns Windows line endings into `\n` and drops a byte-order mark.
    ///
    /// This waits for the disk: call it off a thread that draws.
    ///
    /// # Errors
    ///
    /// [`ConfigEditError`], naming the file, which is left as it was.
    pub fn edit<E: std::error::Error + 'static>(
        &mut self,
        change: impl FnOnce(&mut toml::Table),
        check: impl FnOnce(&str) -> Result<(), E>,
    ) -> Result<(), ConfigEditError<E>> {
        self.edit_with(change, check, |_| Ok(()))
    }

    /// Puts `text` in the file's place, exactly as it is: an earlier [`text`](Self::text) of this
    /// file, or another one whole. It is refused, checked and written as an [`edit`](Self::edit)
    /// is. The text the file already holds writes nothing.
    ///
    /// # Errors
    ///
    /// [`ConfigEditError`], naming the file, which is left as it was.
    pub fn replace<E: std::error::Error + 'static>(
        &mut self,
        text: &str,
        check: impl FnOnce(&str) -> Result<(), E>,
    ) -> Result<(), ConfigEditError<E>> {
        self.unchanged()?;
        if text == self.text {
            return Ok(());
        }
        self.save(text.to_owned(), check, |_| Ok(()))
    }

    /// Reads the file again, taking in what has changed in it since.
    ///
    /// # Errors
    ///
    /// [`ConfigFileError::Read`], and the text read before is kept.
    pub fn reload(&mut self) -> Result<(), ConfigFileError> {
        self.text = fs_err::read_to_string(&self.path).map_err(|source| ConfigFileError::Read {
            path: self.path.clone(),
            source,
        })?;
        Ok(())
    }

    /// [`edit`](Self::edit), running `written` when the new text is on disk and not yet in the
    /// file's place.
    fn edit_with<E: std::error::Error + 'static>(
        &mut self,
        change: impl FnOnce(&mut toml::Table),
        check: impl FnOnce(&str) -> Result<(), E>,
        written: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<(), ConfigEditError<E>> {
        self.unchanged()?;

        let path = || self.path.clone();
        let text = self.text.strip_prefix('\u{feff}').unwrap_or(&self.text);
        let before: toml::Table =
            toml::from_str(text).map_err(|source| ConfigEditError::Invalid {
                path: path(),
                source,
            })?;
        let mut wanted = before.clone();
        change(&mut wanted);
        if rewrite::same_table(&before, &wanted) {
            return Ok(());
        }
        let after = rewrite::rewrite(&self.text, &wanted)
            .ok_or_else(|| ConfigEditError::Unwritable { path: path() })?;
        self.save(after, check, written)
    }

    /// An error if the file no longer holds what was last read or saved.
    fn unchanged<E>(&self) -> Result<(), ConfigEditError<E>> {
        match fs_err::read(&self.path) {
            Ok(bytes) if bytes == self.text.as_bytes() => Ok(()),
            Ok(_) => Err(ConfigEditError::Changed {
                path: self.path.clone(),
            }),
            Err(source) => Err(ConfigEditError::Read {
                path: self.path.clone(),
                source,
            }),
        }
    }

    /// Puts `after` in the file's place in one step, if `check` accepts it and the file is still
    /// unchanged.
    fn save<E: std::error::Error + 'static>(
        &mut self,
        after: String,
        check: impl FnOnce(&str) -> Result<(), E>,
        written: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<(), ConfigEditError<E>> {
        check(&after).map_err(|source| ConfigEditError::Rejected {
            path: self.path.clone(),
            source,
        })?;

        let write = |source| ConfigEditError::Write {
            path: self.path.clone(),
            source,
        };
        let target = fs_err::canonicalize(&self.path).map_err(write)?;
        let permissions = fs_err::metadata(&target).map_err(write)?.permissions();
        let file = temporary(&target, &after, permissions.clone()).map_err(write)?;
        // Exactly the old ones, with what the umask took off.
        file.as_file().set_permissions(permissions).map_err(write)?;
        file.as_file().sync_all().map_err(write)?;
        written(&target).map_err(write)?;
        // Again, as near to the swap as can be: whatever was written meanwhile must not be lost.
        self.unchanged()?;
        file.persist(&target).map_err(|error| write(error.error))?;
        self.text = after;
        Ok(())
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
    if let Some(directory) = path.parent() {
        fs_err::create_dir_all(directory)?;
    }
    // The mode any new file gets, less the umask; a temporary file's own is owner-only.
    let file = temporary(path, default, Permissions::from_mode(0o666))?;
    written(path)?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error),
    }
}

/// A file holding `text` beside `path`, to take its place, readable by no more than `permissions`
/// says. It is on disk before it has the name, so that a crash cannot leave an empty file there.
fn temporary(path: &Path, text: &str, permissions: Permissions) -> io::Result<NamedTempFile> {
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let mut prefix = OsString::from(".");
    prefix.push(name);
    let mut file = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".aeri-tmp")
        .permissions(permissions)
        .tempfile_in(directory)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    Ok(file)
}

#[cfg(test)]
mod tests;
