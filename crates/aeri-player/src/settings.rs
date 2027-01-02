//! The settings file, `config.toml`: what the user can change about aeri without
//! rebuilding it: the fallback table of the script language, the format that names files, how
//! playback fades and crossfades, which device it plays through, and the programs that convert.
//!
//! The file is created with the defaults in full, and after that changed only as the user changes
//! a setting in aeri (see [`ConfigFile`]). A section missing from it
//! takes its defaults, so that a file written before a section existed still works; a section that
//! is there is the whole truth, and an entry the user deletes from it stays deleted. `[playback]`
//! differs: a key left out of it takes its default, because the section gains keys over time.
//!
//! While a player runs, the file belongs to a thread of its own: a change is checked and
//! written there first, and applied after, so that a save that fails changes nothing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aeri_core::ConverterError;
use aeri_engine::{Device, DeviceId};
use aeri_script::{Fallbacks, Format};
use serde::Deserialize;
use toml::Spanned;

use crate::config_file::{ConfigFile, ConfigFileError};

mod convert;
mod owner;

pub use convert::ConvertSettings;
pub(crate) use owner::SettingsThread;

/// Where a file goes when the user gives no format.
const DEFAULT_FILES_FORMAT: &str = r"{albumartist}[ \[{country}\]]/[({date}) ]{album} \[{codec}\]/[{if(gt(totaldiscs, 1), discnumber)}.][{num(tracknumber, 2)} ]{title}";

/// How long playback fades when the file does not say, and the longest it may say, in
/// milliseconds.
const DEFAULT_FADE_MS: u16 = 120;
const LONGEST_FADE_MS: u16 = 150;
/// The longest crossfade the file may ask for, in seconds. Left out, there is none.
const LONGEST_CROSSFADE_SECONDS: u8 = 12;

/// The settings, each as `config.toml` writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `fade_ms` in `[playback]`: how long pause, resume, stop, seek and skip take to fade, in
    /// milliseconds.
    pub fade_ms: u16,
    /// `crossfade_seconds` in `[playback]`: how long a track that ends by itself overlaps the
    /// next; zero is gapless.
    pub crossfade_seconds: u8,
    /// `device` in `[output]`: the device to play through, by its id and the name it had when
    /// it was chosen; `None` is the system default.
    pub output_device: Option<Device>,
    /// `format` in `[files]`: where a renamed, moved or copied file goes.
    pub files_format: String,
    /// `[convert]`: the profiles, each a program that converts.
    pub convert: ConvertSettings,
    /// `[fallbacks]`: each name and its chain, spelled as the user wrote them.
    pub fallbacks: BTreeMap<String, Vec<String>>,
}

impl Settings {
    /// The longest [`fade_ms`](Self::fade_ms) the file may say.
    pub const LONGEST_FADE_MS: u16 = LONGEST_FADE_MS;
    /// The longest [`crossfade_seconds`](Self::crossfade_seconds) the file may say.
    pub const LONGEST_CROSSFADE_SECONDS: u8 = LONGEST_CROSSFADE_SECONDS;

    /// How long pause, resume, stop, seek and skip take to fade.
    pub(crate) fn fade(&self) -> Duration {
        Duration::from_millis(self.fade_ms.into())
    }

    /// How long a track that ends by itself overlaps the next; zero is gapless.
    pub(crate) fn crossfade(&self) -> Duration {
        Duration::from_secs(self.crossfade_seconds.into())
    }
}

/// What a new settings file holds.
impl Default for Settings {
    fn default() -> Self {
        Self {
            fade_ms: DEFAULT_FADE_MS,
            crossfade_seconds: 0,
            output_device: None,
            files_format: DEFAULT_FILES_FORMAT.to_owned(),
            convert: ConvertSettings::default(),
            fallbacks: Fallbacks::defaults().entries().collect(),
        }
    }
}

/// The settings as a player has them now: see [`Player::settings`](crate::Player::settings).
#[derive(Debug, Clone)]
pub struct SettingsState {
    /// What the file held when it was last read or saved and was valid.
    pub saved: Settings,
    /// What the player goes by. Where it differs from [`saved`](Self::saved), aeri has to be
    /// started again for the change to take effect.
    pub running: Settings,
    /// Why the last [`reload`](crate::Player::reload_settings) could not take the file in.
    /// Nothing can be changed while there is a problem.
    pub problem: Option<Arc<SettingsError>>,
}

/// One change to the settings, for [`Player::change_setting`](crate::Player::change_setting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsChange {
    /// `fade_ms` in `[playback]`.
    FadeMs(u16),
    /// `crossfade_seconds` in `[playback]`.
    CrossfadeSeconds(u8),
    /// `device` in `[output]`; `None` takes it out, which is the system default. What is
    /// playing or paused moves to the device at once, as
    /// [`device_in_use`](crate::Player::device_in_use) then says.
    OutputDevice(Option<Device>),
    /// `format` in `[files]`.
    FilesFormat(String),
    /// The whole `[fallbacks]` section. An entry spelled as the file has it keeps its line and
    /// its comments.
    Fallbacks(BTreeMap<String, Vec<String>>),
}

impl SettingsChange {
    /// Makes this change in the table of a settings file.
    fn apply_to(self, file: &mut toml::Table) {
        let (section, key, value) = match self {
            Self::FadeMs(millis) => ("playback", "fade_ms", i64::from(millis).into()),
            Self::CrossfadeSeconds(seconds) => {
                ("playback", "crossfade_seconds", i64::from(seconds).into())
            }
            Self::OutputDevice(Some(device)) => {
                let written = [("id", device.id.as_str()), ("name", &*device.name)];
                let table: toml::Table = written
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value.into()))
                    .collect();
                ("output", "device", table.into())
            }
            Self::OutputDevice(None) => {
                // With no section, there is no device to take out, and none to add.
                if let Some(toml::Value::Table(output)) = file.get_mut("output") {
                    output.remove("device");
                }
                return;
            }
            Self::FilesFormat(format) => ("files", "format", format.into()),
            Self::Fallbacks(entries) => {
                let table: toml::Table = entries
                    .into_iter()
                    .map(|(name, chain)| (name, chain.into()))
                    .collect();
                file.insert("fallbacks".to_owned(), table.into());
                return;
            }
        };
        let mut table = match file.remove(section) {
            Some(toml::Value::Table(table)) => table,
            _ => toml::Table::new(),
        };
        table.insert(key.to_owned(), value);
        file.insert(section.to_owned(), table.into());
    }
}

/// What a settings file says, parsed.
#[derive(Debug, Clone)]
pub(crate) struct Parsed {
    pub(crate) fallbacks: Fallbacks,
    /// Where a renamed or moved file goes.
    pub(crate) files: Format,
    /// The same settings, as written.
    pub(crate) values: Settings,
}

/// A settings file that has been read: the file, to change it, and what it says.
#[derive(Debug)]
pub(crate) struct Loaded {
    pub(crate) path: PathBuf,
    pub(crate) file: ConfigFile,
    pub(crate) parsed: Parsed,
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

    /// `profile` in `[convert]` names no profile.
    #[error(
        "{}:{line}: there is no profile {name:?}; name one of the profiles in \
         `[convert.profiles]`",
        path.display()
    )]
    NoProfile {
        /// The settings file.
        path: PathBuf,
        /// The line, from 1, that names it.
        line: usize,
        /// The name.
        name: String,
    },

    /// A profile's command or extension cannot convert.
    #[error("{}:{line}: {source}; fix the file", path.display())]
    Converter {
        /// The settings file.
        path: PathBuf,
        /// The line, from 1, that the problem is on.
        line: usize,
        /// What is wrong.
        source: ConverterError,
    },

    /// A fallback has an empty name.
    #[error(
        "{}:{line}: a fallback needs a field name, and so does each field in its list; fix the \
         file, or delete it to get the defaults back",
        path.display()
    )]
    EmptyName {
        /// The settings file.
        path: PathBuf,
        /// The line, from 1, that has the empty name.
        line: usize,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    /// `None` when the file has no such section, which is not the same as an empty one.
    fallbacks: Option<Entries>,
    files: Option<Files>,
    #[serde(default)]
    output: Output,
    convert: Option<convert::Section>,
    #[serde(default)]
    playback: Playback,
}

/// `[fallbacks]` as it is read, each name with where it is.
type Entries = BTreeMap<Spanned<String>, Vec<Spanned<String>>>;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    device: Option<WrittenDevice>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenDevice {
    id: String,
    name: String,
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
pub(crate) fn load(path: &Path) -> Result<Loaded, SettingsError> {
    let file = ConfigFile::open(path, &default_text())?;
    let parsed = parse(path, file.text())?;
    Ok(Loaded {
        path: path.to_owned(),
        file,
        parsed,
    })
}

impl From<ConfigFileError> for SettingsError {
    fn from(error: ConfigFileError) -> Self {
        match error {
            ConfigFileError::Read { path, source } => Self::Read { path, source },
            ConfigFileError::Create { path, source } => Self::Create { path, source },
        }
    }
}

fn parse(path: &Path, text: &str) -> Result<Parsed, SettingsError> {
    let line = |span: Range<usize>| {
        text.get(..span.start)
            .map_or(1, |before| before.matches('\n').count() + 1)
    };
    let invalid = |span: Option<Range<usize>>, message: String| SettingsError::Parse {
        path: path.to_owned(),
        line: span.map_or(1, line),
        message,
    };
    let file: File =
        toml::from_str(text).map_err(|error| invalid(error.span(), error.message().to_owned()))?;

    let fallbacks_written: BTreeMap<String, Vec<String>> = match file.fallbacks {
        Some(entries) => written(entries).map_err(|span| SettingsError::EmptyName {
            path: path.to_owned(),
            line: line(span),
        })?,
        None => Fallbacks::defaults().entries().collect(),
    };
    let mut fallbacks = Fallbacks::default();
    for (name, chain) in &fallbacks_written {
        fallbacks.insert(name, chain);
    }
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
    let fade_ms = within("fade_ms", fade_ms.as_ref(), LONGEST_FADE_MS)?.unwrap_or(DEFAULT_FADE_MS);
    let crossfade_seconds = within(
        "crossfade_seconds",
        crossfade_seconds.as_ref(),
        LONGEST_CROSSFADE_SECONDS.into(),
    )?;
    let crossfade_seconds = crossfade_seconds
        .and_then(|seconds| u8::try_from(seconds).ok())
        .unwrap_or(0);
    let (files, files_format) = match file.files {
        Some(Files { format }) => {
            let files = Format::parse(format.get_ref(), &fallbacks).map_err(|error| {
                invalid(
                    Some(format.span()),
                    format!("`format` is not a format: {error}"),
                )
            })?;
            (files, format.into_inner())
        }
        None => (default_format(&fallbacks), DEFAULT_FILES_FORMAT.to_owned()),
    };
    let convert = match file.convert {
        Some(section) => section.parse().map_err(|problem| match problem {
            convert::Problem::NoProfile(name) => SettingsError::NoProfile {
                path: path.to_owned(),
                line: line(name.span()),
                name: name.into_inner(),
            },
            convert::Problem::Converter(source, span) => SettingsError::Converter {
                path: path.to_owned(),
                line: line(span),
                source,
            },
        })?,
        None => ConvertSettings::default(),
    };
    Ok(Parsed {
        fallbacks,
        files,
        values: Settings {
            fade_ms,
            crossfade_seconds,
            output_device: file.output.device.map(|WrittenDevice { id, name }| Device {
                id: DeviceId::new(id),
                name: name.into(),
            }),
            files_format,
            convert,
            fallbacks: fallbacks_written,
        },
    })
}

fn default_format(fallbacks: &Fallbacks) -> Format {
    Format::parse(DEFAULT_FILES_FORMAT, fallbacks)
        .expect("the default format parses with any fallbacks")
}

/// The `[fallbacks]` section as written; else where its first empty name is.
fn written(entries: Entries) -> Result<BTreeMap<String, Vec<String>>, Range<usize>> {
    let named = |name: Spanned<String>| {
        if name.get_ref().is_empty() {
            Err(name.span())
        } else {
            Ok(name.into_inner())
        }
    };
    entries
        .into_iter()
        .map(|(name, chain)| {
            let name = named(name)?;
            let chain = chain.into_iter().map(named).collect::<Result<_, _>>()?;
            Ok((name, chain))
        })
        .collect()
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
    convert::write_default(&mut text);
    text.push_str(
        "\n# The device aeri plays through. Without `device`, the system default, and so while the\n\
         # chosen one is not connected. A device is found by its `id`, CoreAudio's device UID or\n\
         # PipeWire's `node.name`, and failing that by its `name` when only one has it.\n\
         [output]\n\
         # device = { id = \"...\", name = \"...\" }\n",
    );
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
