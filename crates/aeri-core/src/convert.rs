//! A conversion of a file by a program the user configured, as plain values.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::stream::StreamSpec;
use crate::tags::Tags;
use crate::track::Codec;

/// The program that makes the copies of one conversion profile, and the format they are in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converter {
    extension: String,
    codec: Codec,
    program: String,
    arguments: Box<[Argument]>,
}

/// One argument of the command, split where a path goes.
type Argument = Box<[Part]>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Literal(String),
    /// `{in}`
    Input,
    /// `{out}`
    Output,
}

const INPUT: &str = "{in}";
const OUTPUT: &str = "{out}";

impl Converter {
    /// `command` is the program and its arguments. In an argument, `{in}` stands for the file
    /// to convert and `{out}` for the file to make.
    ///
    /// # Errors
    ///
    /// [`ConverterError`] when `extension` is not that of a format aeri reads and tags, or the
    /// command has no program, or no `{in}` or `{out}` among its arguments.
    pub fn new(extension: &str, command: &[String]) -> Result<Self, ConverterError> {
        let codec =
            Codec::from_extension(extension).ok_or_else(|| ConverterError::UnknownExtension {
                extension: extension.to_owned(),
            })?;
        let (program, arguments) = command
            .split_first()
            .filter(|(program, _)| !program.is_empty())
            .filter(|(program, _)| !program.contains(INPUT) && !program.contains(OUTPUT))
            .ok_or(ConverterError::NoProgram)?;
        let arguments: Box<[Argument]> = arguments.iter().map(|text| parts(text)).collect();
        let has = |wanted| arguments.iter().any(|argument| argument.contains(&wanted));
        if !has(Part::Input) {
            return Err(ConverterError::Missing { placeholder: INPUT });
        }
        if !has(Part::Output) {
            return Err(ConverterError::Missing {
                placeholder: OUTPUT,
            });
        }
        Ok(Self {
            extension: extension.to_owned(),
            codec,
            program: program.clone(),
            arguments,
        })
    }

    /// The extension the copies take, as the profile writes it.
    #[must_use]
    pub fn extension(&self) -> &str {
        &self.extension
    }

    /// The format the copies are in.
    #[must_use]
    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// The program, by name or by path.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The program's arguments, with `input` and `output` in their places. Each is one
    /// argument, whatever characters a path has.
    pub fn arguments<'a>(
        &'a self,
        input: &'a Path,
        output: &'a Path,
    ) -> impl Iterator<Item = OsString> + 'a {
        self.arguments.iter().map(move |argument| {
            argument.iter().fold(OsString::new(), |mut whole, part| {
                match part {
                    Part::Literal(text) => whole.push(text),
                    Part::Input => whole.push(input),
                    Part::Output => whole.push(output),
                }
                whole
            })
        })
    }
}

/// `text` cut at each placeholder.
fn parts(mut text: &str) -> Argument {
    let mut parts = Vec::new();
    while let Some((at, placeholder, part)) = [(INPUT, Part::Input), (OUTPUT, Part::Output)]
        .into_iter()
        .filter_map(|(placeholder, part)| Some((text.find(placeholder)?, placeholder, part)))
        .min_by_key(|&(at, ..)| at)
    {
        if at > 0 {
            parts.push(Part::Literal(text[..at].to_owned()));
        }
        parts.push(part);
        text = &text[at + placeholder.len()..];
    }
    if !text.is_empty() || parts.is_empty() {
        parts.push(Part::Literal(text.to_owned()));
    }
    parts.into()
}

/// Why a command is not one that converts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConverterError {
    /// The extension is of no format aeri reads and tags, so a copy could not be checked.
    UnknownExtension {
        /// The extension.
        extension: String,
    },
    /// The command is empty, or does not start with a program.
    NoProgram,
    /// No argument holds this placeholder.
    Missing {
        /// `{in}` or `{out}`.
        placeholder: &'static str,
    },
}

impl fmt::Display for ConverterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownExtension { extension } => {
                let known: Vec<&str> = Codec::ALL
                    .iter()
                    .flat_map(|codec| codec.extensions())
                    .copied()
                    .collect();
                write!(
                    f,
                    "{extension:?} is not an extension aeri reads and tags; use one of {known:?}"
                )
            }
            Self::NoProgram => f.write_str("a command starts with the program to run"),
            Self::Missing { placeholder } => {
                write!(f, "the command has no argument with `{placeholder}` in it")
            }
        }
    }
}

impl Error for ConverterError {}

/// What a converted copy is made from and by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversion {
    /// The original's tags, which the copy is given.
    pub tags: Tags,
    /// How long the original is, which the copy must be too.
    pub length: Duration,
    /// The original's sample rate and channels, when it states them.
    pub sound: Option<StreamSpec>,
    /// The program that makes the copy.
    pub converter: Arc<Converter>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|&part| part.to_owned()).collect()
    }

    #[test]
    fn a_path_takes_its_place_as_it_is_in_one_argument() {
        let converter = Converter::new(
            "mp3",
            &command(&["enc", "-i", "{in}", "--out={out}", "{x}", ""]),
        )
        .expect("a command");

        let arguments: Vec<OsString> = converter
            .arguments(Path::new("/a b/$(x) {out}.flac"), Path::new("/c;d"))
            .collect();

        assert_eq!(
            arguments,
            ["-i", "/a b/$(x) {out}.flac", "--out=/c;d", "{x}", ""]
        );
        assert_eq!(converter.program(), "enc");
        assert_eq!(converter.codec(), Codec::Mp3);
        assert_eq!(converter.extension(), "mp3");
    }

    #[test]
    fn a_command_that_cannot_convert_says_why() {
        for (extension, parts, why) in [
            ("opus", &["enc", "{in}", "{out}"][..], "\"opus\" is not"),
            ("mp3", &[], "starts with the program"),
            ("mp3", &[""], "starts with the program"),
            ("mp3", &["{in}", "{out}"], "starts with the program"),
            ("mp3", &["enc", "{out}"], "`{in}`"),
            ("mp3", &["enc", "{in}"], "`{out}`"),
        ] {
            let error = Converter::new(extension, &command(parts)).expect_err(why);

            assert!(error.to_string().contains(why), "{error}");
        }
    }
}
