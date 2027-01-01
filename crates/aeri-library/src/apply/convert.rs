//! A converted copy: a program the user configured writes it under a temporary name, aeri reads
//! it back, gives it the original's tags, and only then gives it its own name.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

use aeri_core::{Conversion, Converter, FileStamp, StreamSpec};
use rustix::fs::{Access, access};

use crate::apply::relocate::{in_new_folders, rename};
use crate::apply::{ApplyError, CopyFault, StreamChange, as_this_files_error, copy};
use crate::read;
use crate::write::{Normalization, WritableTags, WriteError, temporary_name, write};

#[cfg(test)]
mod tests;

/// How far a copy's length may be from the original's: encoders pad and trim a little.
const LENGTH_TOLERANCE: Duration = Duration::from_millis(100);
/// How much of the end of what a program printed a report keeps.
const KEPT_OUTPUT: usize = 2000;
/// Where an application opened from Finder does not look, and Homebrew installs.
#[cfg(target_os = "macos")]
const ALSO_LOOKED_IN: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
#[cfg(not(target_os = "macos"))]
const ALSO_LOOKED_IN: &[&str] = &[];

/// A conversion that can be tried: its tags can be written and its program is there.
#[derive(Debug)]
pub(super) struct Ready<'a> {
    conversion: &'a Conversion,
    tags: WritableTags,
    program: PathBuf,
}

/// Looks at what a conversion needs beside its files, and writes nothing.
pub(super) fn check(conversion: &Conversion) -> Result<Ready<'_>, ApplyError> {
    let tags = WritableTags::try_from(&conversion.tags)?;
    let named = conversion.converter.program();
    let program =
        find(named, std::env::var_os("PATH").as_deref(), ALSO_LOOKED_IN).ok_or_else(|| {
            ApplyError::NoProgram {
                program: named.into(),
            }
        })?;
    Ok(Ready {
        conversion,
        tags,
        program,
    })
}

impl Ready<'_> {
    /// What the copy's tags change beside the format.
    pub(super) fn normalizations(&self) -> Box<[Normalization]> {
        let merged = self.tags.merged().iter();
        merged
            .map(|(from, into)| Normalization::FieldMerged {
                from: from.clone(),
                into: into.clone(),
            })
            .collect()
    }

    /// Makes the copy of the file at `path`, whose stamp was `planned`, at `to`. Nothing is
    /// ever replaced. After an error there is no copy, no temporary file, and none of the
    /// folders made for it.
    pub(super) fn perform(
        &self,
        path: &Path,
        planned: FileStamp,
        to: &Path,
    ) -> Result<Option<StreamChange>, ApplyError> {
        let failed = |source: io::Error| match source.kind() {
            ErrorKind::AlreadyExists => ApplyError::Exists {
                path: to.to_owned(),
            },
            _ => ApplyError::Convert {
                path: path.to_owned(),
                to: to.to_owned(),
                source,
            },
        };
        in_new_folders(to, failed, |now, made| {
            // Caught here, so that the folders made for a file that panics go too.
            as_this_files_error(path, || {
                let (Some(folder), Some(name)) = (now.parent(), now.file_name()) else {
                    return Err(failed(ErrorKind::InvalidInput.into()));
                };
                let temporary = temporary_name(folder, name).map_err(failed)?;
                self.run(path, &temporary)?;
                let stream_change = self.read_back(path, &temporary)?;
                unchanged_since(path, planned)?;
                self.tag(path, &temporary)?;
                rename(&temporary, now).map_err(failed)?;
                copy::flush_names(folder, made).map_err(|error| {
                    copy::remove(now);
                    failed(error)
                })?;
                Ok(stream_change)
            })
        })
        .map(|(_, stream_change)| stream_change)
    }

    fn converter(&self) -> &Converter {
        &self.conversion.converter
    }

    /// Runs the program, without a shell, and waits for it.
    fn run(&self, input: &Path, output: &Path) -> Result<(), ApplyError> {
        let program = self.converter().program();
        let mut command = Command::new(&self.program);
        command.args(self.converter().arguments(input, output));
        let (status, said) = run(command).map_err(|source| ApplyError::Run {
            path: input.to_owned(),
            program: program.into(),
            source,
        })?;
        if status.success() {
            return Ok(());
        }
        Err(ApplyError::Program {
            path: input.to_owned(),
            program: program.into(),
            status,
            said: said.into(),
        })
    }

    /// Refuses a copy that is not in the profile's format or not as long as the original.
    fn read_back(&self, path: &Path, copy: &Path) -> Result<Option<StreamChange>, ApplyError> {
        let unusable = |fault| ApplyError::Unusable {
            path: path.to_owned(),
            program: self.converter().program().into(),
            fault,
        };
        match fs_err::symlink_metadata(copy) {
            Err(_) => return Err(unusable(CopyFault::Missing)),
            // A link would have the tags written into whatever it leads to.
            Ok(metadata) if !metadata.is_file() => {
                return Err(unusable(CopyFault::Unreadable(
                    "it is not a regular file".into(),
                )));
            }
            Ok(_) => {}
        }
        let read = read::read_track(copy).map_err(|error| {
            // Without the temporary name, which says nothing to the user.
            let why = match error {
                read::ReadError::Corrupt { reason, .. } => reason.to_owned(),
                read::ReadError::Io { source, .. } => source.to_string(),
                read::ReadError::Unsupported { .. } => "it is not FLAC or MP3".to_owned(),
            };
            unusable(CopyFault::Unreadable(why.into()))
        })?;
        let properties = read.track.properties;
        let wanted = self.converter().codec();
        if let Some(found) = properties.codec.filter(|&found| found != wanted) {
            return Err(unusable(CopyFault::Format { found, wanted }));
        }
        let found = properties.duration.unwrap_or_default();
        let length = self.conversion.length;
        if found.abs_diff(length) > LENGTH_TOLERANCE {
            return Err(unusable(CopyFault::Length {
                found,
                wanted: length,
            }));
        }
        let made =
            properties
                .sample_rate
                .zip(properties.channels)
                .map(|(sample_rate, channels)| StreamSpec {
                    sample_rate,
                    channels,
                });
        Ok(self
            .conversion
            .sound
            .zip(made)
            .filter(|(from, to)| from != to)
            .map(|(from, to)| StreamChange { from, to }))
    }

    /// Gives the copy the original's tags, in their canonical form, and flushes it.
    fn tag(&self, path: &Path, copy: &Path) -> Result<(), ApplyError> {
        let tagging = |source| ApplyError::Tagging {
            path: path.to_owned(),
            source: Box::new(source),
        };
        let stamp = fs_err::metadata(copy)
            .and_then(|metadata| FileStamp::of(&metadata))
            .map_err(|source| {
                tagging(WriteError::Io {
                    path: copy.to_owned(),
                    source,
                })
            })?;
        write(copy, stamp, &self.tags).map_err(tagging)?;
        Ok(())
    }
}

/// Refuses an original that changed while it was converted.
fn unchanged_since(path: &Path, planned: FileStamp) -> Result<(), ApplyError> {
    let now = fs_err::symlink_metadata(path)
        .and_then(|metadata| FileStamp::of(&metadata))
        .map_err(|source| WriteError::Io {
            path: path.to_owned(),
            source,
        })?;
    if now == planned {
        return Ok(());
    }
    Err(WriteError::Changed {
        path: path.to_owned(),
    }
    .into())
}

/// Runs `command` to its end, and keeps the last of what it printed on both outputs, in order.
fn run(mut command: Command) -> io::Result<(ExitStatus, String)> {
    let (mut printed, writer) = io::pipe()?;
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let mut child = command.spawn()?;
    // It holds the writing end, which has to close for the reading to end.
    drop(command);
    let mut kept = VecDeque::with_capacity(KEPT_OUTPUT);
    let mut chunk = [0; 4096];
    let read = loop {
        match printed.read(&mut chunk) {
            Ok(0) => break Ok(()),
            Ok(count) => {
                kept.extend(&chunk[..count]);
                kept.drain(..kept.len().saturating_sub(KEPT_OUTPUT));
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => break Err(error),
        }
    };
    // So that a program that still prints ends, rather than waits to be read.
    drop(printed);
    let status = child.wait()?;
    read?;
    let said = String::from_utf8_lossy(kept.make_contiguous());
    Ok((status, said.trim().to_owned()))
}

/// The program `named` is: a path as it is, and a name in the folders of `path`, then in `also`.
fn find(named: &str, path: Option<&OsStr>, also: &[&str]) -> Option<PathBuf> {
    let runs = |program: &Path| {
        fs_err::metadata(program).is_ok_and(|metadata| metadata.is_file())
            && access(program, Access::EXEC_OK).is_ok()
    };
    if named.contains('/') {
        return Some(PathBuf::from(named)).filter(|program| runs(program));
    }
    path.into_iter()
        .flat_map(std::env::split_paths)
        // A relative entry would run what happens to be in the current folder.
        .filter(|folder| folder.is_absolute())
        .chain(also.iter().map(PathBuf::from))
        .map(|folder| folder.join(named))
        .find(|program| runs(program))
}
