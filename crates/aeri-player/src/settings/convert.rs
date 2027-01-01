//! `[convert]`: the profiles, each a program that converts, and which of them is the default.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use aeri_core::{Converter, ConverterError};
use serde::Deserialize;
use toml::Spanned;

use super::quoted;

const DEFAULT_PROFILE: &str = "mp3";
const DEFAULT_COMMAND: &[&str] = &[
    "ffmpeg",
    "-v",
    "error",
    "-nostdin",
    "-y",
    "-i",
    "{in}",
    "-map",
    "0:a",
    "-map",
    "0:v?",
    "-c:v",
    "copy",
    "-c:a",
    "libmp3lame",
    "-q:a",
    "0",
    "-f",
    "mp3",
    "{out}",
];

/// The conversion profiles. There is always the default one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertSettings {
    profile: String,
    profiles: BTreeMap<String, Arc<Converter>>,
}

impl ConvertSettings {
    /// The name of the default profile.
    #[must_use]
    pub fn default_profile(&self) -> &str {
        &self.profile
    }

    /// The names of the profiles, in order.
    pub fn profiles(&self) -> impl Iterator<Item = &str> {
        self.profiles.keys().map(String::as_str)
    }

    /// The converter of the profile called `name`, or with none that of the default profile.
    /// `None` when there is no such profile.
    #[must_use]
    pub fn converter(&self, name: Option<&str>) -> Option<Arc<Converter>> {
        self.profiles.get(name.unwrap_or(&self.profile)).cloned()
    }
}

impl Default for ConvertSettings {
    fn default() -> Self {
        let command: Vec<String> = DEFAULT_COMMAND
            .iter()
            .map(|&part| part.to_owned())
            .collect();
        let converter =
            Converter::new(DEFAULT_PROFILE, &command).expect("the default command converts to MP3");
        Self {
            profile: DEFAULT_PROFILE.to_owned(),
            profiles: BTreeMap::from([(DEFAULT_PROFILE.to_owned(), Arc::new(converter))]),
        }
    }
}

/// The section as it is read.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Section {
    profile: Spanned<String>,
    profiles: BTreeMap<String, Profile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    extension: Spanned<String>,
    command: Spanned<Vec<String>>,
}

/// What is wrong in the section, and where.
pub(super) enum Problem {
    NoProfile(Spanned<String>),
    Converter(ConverterError, Range<usize>),
}

impl Section {
    pub(super) fn parse(self) -> Result<ConvertSettings, Problem> {
        let profiles = self
            .profiles
            .into_iter()
            .map(|(name, profile)| {
                let converter =
                    Converter::new(profile.extension.get_ref(), profile.command.get_ref())
                        .map_err(|error| {
                            let span = match error {
                                ConverterError::UnknownExtension { .. } => profile.extension.span(),
                                _ => profile.command.span(),
                            };
                            Problem::Converter(error, span)
                        })?;
                Ok((name, Arc::new(converter)))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        if !profiles.contains_key(self.profile.get_ref()) {
            return Err(Problem::NoProfile(self.profile));
        }
        Ok(ConvertSettings {
            profile: self.profile.into_inner(),
            profiles,
        })
    }
}

/// The section a new settings file gets.
pub(super) fn write_default(text: &mut String) {
    let command: Vec<String> = DEFAULT_COMMAND.iter().map(|part| quoted(part)).collect();
    // Writing to a String cannot fail.
    let _ = write!(
        text,
        "\n# How `aeri convert` makes a copy in another format. `profile` is the one used when\n\
         # none is named. A command is the program and its arguments, run without a shell,\n\
         # with `{{in}}` for the file to convert and `{{out}}` for the copy to make, whose name\n\
         # ends in `.aeri-tmp`. An extension is `mp3` or `flac`.\n\
         [convert]\n\
         profile = {}\n\n\
         [convert.profiles.{DEFAULT_PROFILE}]\n\
         extension = {}\n\
         command = [{}]\n",
        quoted(DEFAULT_PROFILE),
        quoted(DEFAULT_PROFILE),
        command.join(", "),
    );
}
