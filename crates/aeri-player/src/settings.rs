//! The settings file, `config.toml`: what the user can change about aeri without
//! rebuilding it: the fallback table of the script language, the format that names files, and
//! how playback fades and crossfades.
//!
//! The file is created with the defaults in full, and after that changed only as the user changes
//! a setting in aeri (see [`ConfigFile`]). A section missing from it
//! takes its defaults, so that a file written before a section existed still works; a section that
//! is there is the whole truth, and an entry the user deletes from it stays deleted. `[playback]`
//! differs: a key left out of it takes its default, because the section gains keys over time.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aeri_script::{Fallbacks, Format};
use serde::Deserialize;
use toml::Spanned;

use crate::config_file::{ConfigFile, ConfigFileError};

/// Where a file goes when the user gives no format.
const DEFAULT_FILES_FORMAT: &str = r"{albumartist}[ \[{country}\]]/[({date}) ]{album} \[{codec}\]/[{if(gt(totaldiscs, 1), discnumber)}.][{num(tracknumber, 2)} ]{title}";

/// How long playback fades when the file does not say, and the longest it may say, in
/// milliseconds.
const DEFAULT_FADE_MS: u16 = 120;
const LONGEST_FADE_MS: u16 = 150;
/// The longest crossfade the file may ask for, in seconds. Left out, there is none.
const LONGEST_CROSSFADE_SECONDS: u8 = 12;

/// What the settings file says.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub(crate) fallbacks: Fallbacks,
    /// Where a renamed or moved file goes.
    pub(crate) files: Format,
    /// [`files`](Self::files) as written, for a user to change.
    pub(crate) files_text: String,
    /// How long pause, resume, stop, seek and skip take to fade.
    pub(crate) fade: Duration,
    /// How long a track that ends by itself overlaps the next; zero is gapless.
    pub(crate) crossfade: Duration,
}

impl Settings {
    /// `fallbacks`, and every other setting as a file without its section has it.
    pub(crate) fn with_fallbacks(fallbacks: Fallbacks) -> Self {
        let files = Format::parse(DEFAULT_FILES_FORMAT, &fallbacks)
            .expect("the default format parses with any fallbacks");
        let files_text = DEFAULT_FILES_FORMAT.to_owned();
        Self {
            fallbacks,
            files,
            files_text,
            fade: Duration::from_millis(DEFAULT_FADE_MS.into()),
            crossfade: Duration::ZERO,
        }
    }
}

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
    /// `None` when the file has no such section, which is not the same as an empty one.
    fallbacks: Option<BTreeMap<String, Vec<String>>>,
    files: Option<Files>,
    #[serde(default)]
    playback: Playback,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Playback {
    /// Any integer, so that one out of range is refused with the range.
    fade_ms: Option<Spanned<i64>>,
    crossfade_seconds: Option<Spanned<i64>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    format: Spanned<String>,
}

/// The settings in the file at `path`. A file that does not exist is created first, holding
/// the defaults.
///
/// # Errors
///
/// [`SettingsError`], naming the file and, for a file that is not valid, the line.
pub(crate) fn load(path: &Path) -> Result<Settings, SettingsError> {
    let file = ConfigFile::open(path, &default_text())?;
    parse(path, file.text())
}

impl From<ConfigFileError> for SettingsError {
    fn from(error: ConfigFileError) -> Self {
        match error {
            ConfigFileError::Read { path, source } => Self::Read { path, source },
            ConfigFileError::Create { path, source } => Self::Create { path, source },
        }
    }
}

fn parse(path: &Path, text: &str) -> Result<Settings, SettingsError> {
    let invalid = |span: Option<Range<usize>>, message: String| SettingsError::Parse {
        path: path.to_owned(),
        line: span
            .and_then(|span| text.get(..span.start))
            .map_or(1, |before| before.matches('\n').count() + 1),
        message,
    };
    let file: File =
        toml::from_str(text).map_err(|error| invalid(error.span(), error.message().to_owned()))?;

    let fallbacks = match file.fallbacks {
        Some(entries) => table(path, &entries)?,
        None => Fallbacks::defaults(),
    };
    // A whole number from 0 to `longest`, or `None` when the key is left out.
    let within = |key: &str, written: Option<&Spanned<i64>>, longest: u16| {
        written
            .map(|written| {
                u16::try_from(*written.get_ref())
                    .ok()
                    .filter(|value| *value <= longest)
                    .ok_or_else(|| {
                        let message =
                            format!("`{key}` is 0 to {longest}, not {}", written.get_ref());
                        invalid(Some(written.span()), message)
                    })
            })
            .transpose()
    };
    let Playback {
        fade_ms,
        crossfade_seconds,
    } = &file.playback;
    let fade_ms = within("fade_ms", fade_ms.as_ref(), LONGEST_FADE_MS)?;
    let fade = Duration::from_millis(fade_ms.unwrap_or(DEFAULT_FADE_MS).into());
    let crossfade_seconds = within(
        "crossfade_seconds",
        crossfade_seconds.as_ref(),
        LONGEST_CROSSFADE_SECONDS.into(),
    )?;
    let crossfade = Duration::from_secs(crossfade_seconds.unwrap_or(0).into());
    let Some(Files { format }) = file.files else {
        return Ok(Settings {
            fade,
            crossfade,
            ..Settings::with_fallbacks(fallbacks)
        });
    };
    let files = Format::parse(format.get_ref(), &fallbacks).map_err(|error| {
        invalid(
            Some(format.span()),
            format!("`format` is not a format: {error}"),
        )
    })?;
    Ok(Settings {
        fallbacks,
        files,
        files_text: format.into_inner(),
        fade,
        crossfade,
    })
}

/// The `[fallbacks]` section as a table.
fn table(path: &Path, entries: &BTreeMap<String, Vec<String>>) -> Result<Fallbacks, SettingsError> {
    let mut fallbacks = Fallbacks::default();
    for (name, chain) in entries {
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
        "# Written by aeri on first run. aeri changes it only when you change a setting in aeri,\n\
         # and keeps your comments. Delete an entry to switch that fallback off; delete the\n\
         # file to get the defaults back.\n\
         #\n\
         # When a field is missing, `{artist}` in a format or a query shows the first field in its\n\
         # list that is present. `raw(artist)` is the tag alone.\n\
         [fallbacks]\n",
    );
    text.push_str(&table_text(&Fallbacks::defaults()));
    text.push_str(
        "\n# Where `aeri rename` and `aeri move` put a file when no format is given. A `/` makes a\n\
         # folder. Keep the single quotes, so that each backslash stays as written.\n\
         [files]\n",
    );
    let _ = writeln!(text, "format = '{DEFAULT_FILES_FORMAT}'");
    text.push_str(
        "\n# How long, in milliseconds, pause, resume, stop, seek and skip take to fade: 0 to 150,\n\
         # where 0 cuts. And how long, in seconds, a track that ends by itself overlaps the next:\n\
         # 0 to 12, where 0 is gapless. A key left out takes its default.\n\
         [playback]\n",
    );
    let _ = writeln!(text, "fade_ms = {DEFAULT_FADE_MS}");
    text.push_str("crossfade_seconds = 0\n");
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
