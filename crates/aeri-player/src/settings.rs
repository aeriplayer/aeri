//! The settings file, `config.toml` (ADR 0044): what the user can change about aeri without
//! rebuilding it. This phase it holds the fallback table of the script language.
//!
//! The file is written once, with the defaults in full, and never again: the file is the whole
//! truth, and an entry the user deletes stays deleted.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use aeri_script::Fallbacks;
use serde::Deserialize;

/// Why the settings file could not be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SettingsError {
    /// The file exists and cannot be read.
    #[error("cannot read the settings file {}", path.display())]
    Read {
        /// The settings file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: std::io::Error,
    },

    /// There is no file, and the defaults cannot be written to it.
    #[error("cannot create the settings file {}", path.display())]
    Create {
        /// The settings file.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: std::io::Error,
    },

    /// The file is not valid settings.
    #[error(
        "{}:{line}: {message}; fix the file, or delete it to get the defaults back",
        path.display()
    )]
    Parse {
        /// The settings file.
        path: PathBuf,
        /// The line, from 1, that the problem is on.
        line: usize,
        /// What is wrong.
        message: String,
    },

    /// A fallback has an empty name.
    #[error(
        "{}: a fallback needs a field name, and so does each field in its list; fix the file, or \
         delete it to get the defaults back",
        path.display()
    )]
    EmptyName {
        /// The settings file.
        path: PathBuf,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    fallbacks: BTreeMap<String, Vec<String>>,
}

/// The fallback table in the file at `path`. A file that does not exist is created first, holding
/// the defaults.
///
/// # Errors
///
/// [`SettingsError`], naming the file and, for a file that is not valid, the line.
pub(crate) fn load(path: &Path) -> Result<Fallbacks, SettingsError> {
    load_after(path, || {})
}

/// [`load`], running `between` after the file is found missing and before it is created, which
/// is where another process could create it.
fn load_after(path: &Path, between: impl FnOnce()) -> Result<Fallbacks, SettingsError> {
    match fs_err::read_to_string(path) {
        Ok(text) => parse(path, &text),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            between();
            create_defaults(path).map_err(|source| SettingsError::Create {
                path: path.to_owned(),
                source,
            })?;
            let text = fs_err::read_to_string(path).map_err(|source| SettingsError::Read {
                path: path.to_owned(),
                source,
            })?;
            parse(path, &text)
        }
        Err(source) => Err(SettingsError::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

/// Writes the defaults to `path` unless something is already there, which is left as it is.
fn create_defaults(path: &Path) -> std::io::Result<()> {
    if let Some(directory) = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        fs_err::create_dir_all(directory)?;
    }
    match fs_err::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(default_text().as_bytes()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn parse(path: &Path, text: &str) -> Result<Fallbacks, SettingsError> {
    let file: File = toml::from_str(text).map_err(|error| SettingsError::Parse {
        path: path.to_owned(),
        line: error
            .span()
            .and_then(|span| text.get(..span.start))
            .map_or(1, |before| before.matches('\n').count() + 1),
        message: error.message().to_owned(),
    })?;

    let mut fallbacks = Fallbacks::default();
    for (name, chain) in &file.fallbacks {
        if name.is_empty() || chain.iter().any(String::is_empty) {
            return Err(SettingsError::EmptyName {
                path: path.to_owned(),
            });
        }
        fallbacks.insert(name, chain);
    }
    Ok(fallbacks)
}

/// The file a new installation gets: aeri's defaults, in full, with a note on how to change them.
fn default_text() -> String {
    let mut text = String::from(
        "# Written by aeri on first run; aeri never writes this file again. Delete an entry to\n\
         # switch that fallback off; delete the file to get the defaults back.\n\
         #\n\
         # When a field is missing, `{artist}` in a format or a query shows the first field in its\n\
         # list that is present. `raw(artist)` is the tag alone.\n\
         [fallbacks]\n",
    );
    text.push_str(&table_text(&Fallbacks::defaults()));
    text
}

/// `table` as the lines of a `[fallbacks]` table.
fn table_text(table: &Fallbacks) -> String {
    let mut text = String::new();
    for (name, chain) in table.entries() {
        let chain: Vec<String> = chain.iter().map(|entry| quoted(entry)).collect();
        let _ = writeln!(text, "{} = [{}]", key(&name), chain.join(", "));
    }
    text
}

/// A TOML key: bare when it can be, quoted otherwise.
fn key(name: &str) -> String {
    let bare = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare { name.to_owned() } else { quoted(name) }
}

/// A TOML basic string.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            control if control.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(control));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests;
