//! A converted copy: a program the user configured writes it under a temporary name, aeri reads
//! it back, gives it the original's tags, and only then gives it its own name.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::Duration;

use aeri_core::{Conversion, Converter, FileChange, FileStamp, StreamSpec};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Access, access};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};
use tempfile::TempPath;

use crate::apply::conversion::Target;
use crate::apply::relocate::rename;
use crate::apply::{ApplyError, CopyFault, StreamChange, copy};
use crate::read;
use crate::write::{Normalization, WritableTags, WriteError, temporary_name, write};

#[cfg(test)]
pub(super) mod tests;

/// How far a copy's length may be from the original's: encoders pad and trim a little.
const LENGTH_TOLERANCE: Duration = Duration::from_millis(100);
/// How much of the end of what a program printed a report keeps.
const KEPT_OUTPUT: usize = 2000;
/// The permission bit that lets a file's owner write it.
const OWNER_WRITE: u32 = 0o200;
/// The permissions of a copy while it is tagged, when its own would not let it be written.
const OWNER_ONLY: u32 = 0o600;
/// Where an application opened from Finder does not look, and Homebrew installs.
#[cfg(target_os = "macos")]
const ALSO_LOOKED_IN: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
#[cfg(not(target_os = "macos"))]
const ALSO_LOOKED_IN: &[&str] = &[];
/// How long a running program is left before it is asked again whether to stop it.
const LOOK_EVERY: Duration = Duration::from_millis(20);

/// How making one copy ended, when nothing was wrong with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Made {
    /// The copy is there. Its sample rate or channels may differ from the original's.
    Copy(Option<StreamChange>),
    /// The program was stopped, and there is no copy.
    Stopped,
}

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

    /// Starts the program on the file at `path`, writing under a temporary name in the folder of
    /// `target`.
    ///
    /// Call it for one copy after another: on macOS a pipe made while another thread starts a
    /// program can be left open in that program, and then the copy it belongs to waits for it.
    pub(super) fn start(&self, path: &Path, target: &Target<'_>) -> Result<Started, ApplyError> {
        let to = target.to;
        let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
            return Err(failed(path, to, ErrorKind::InvalidInput.into()));
        };
        // Its symlinks resolved, as a scan would store it.
        let folder = fs_err::canonicalize(folder).map_err(|error| failed(path, to, error))?;
        let temporary = temporary_name(&folder, name).map_err(|error| failed(path, to, error))?;
        let mut command = Command::new(&self.program);
        command.args(self.converter().arguments(path, &temporary));
        let program = spawn(command).map_err(|source| self.cannot_run(path, source))?;
        Ok(Started {
            program,
            temporary,
            now: folder.join(name),
            folder,
        })
    }

    /// Waits for the program `started` and makes its output the copy of `file`. Nothing is ever
    /// replaced. The program is stopped once `stop` says so. Unless the copy is made, there is no copy and no temporary file.
    pub(super) fn finish(
        &self,
        file: &FileChange,
        target: &Target<'_>,
        started: Started,
        stop: &dyn Fn() -> bool,
    ) -> Result<Made, ApplyError> {
        let &Target { to, ref made } = target;
        let path = file.path();
        let Started {
            program,
            temporary,
            folder,
            now,
        } = started;
        match program
            .wait(stop)
            .map_err(|source| self.cannot_run(path, source))?
        {
            Ran::Stopped => return Ok(Made::Stopped),
            Ran::Ended(status, _) if status.success() => {}
            Ran::Ended(status, said) => {
                return Err(ApplyError::Program {
                    path: path.to_owned(),
                    program: self.converter().program().into(),
                    status,
                    said: said.into(),
                });
            }
        }
        let stream_change = self.read_back(path, &temporary)?;
        unchanged_since(path, file.stamp())?;
        self.tag(path, &temporary)?;
        rename(&temporary, &now).map_err(|error| failed(path, to, error))?;
        copy::flush_names(&folder, made).map_err(|error| {
            copy::remove(&now);
            failed(path, to, error)
        })?;
        Ok(Made::Copy(stream_change))
    }

    fn converter(&self) -> &Converter {
        &self.conversion.converter
    }

    fn cannot_run(&self, path: &Path, source: io::Error) -> ApplyError {
        ApplyError::Run {
            path: path.to_owned(),
            program: self.converter().program().into(),
            source,
        }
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

    /// Gives the copy the original's tags, in their canonical form, and flushes it. A program
    /// that gives what it makes the permissions of a read-only original leaves it read-only, so
    /// it is made writable for as long as that takes.
    fn tag(&self, path: &Path, copy: &Path) -> Result<(), ApplyError> {
        let tagging = |source| ApplyError::Tagging {
            path: path.to_owned(),
            source: Box::new(source),
        };
        let io = |source| {
            tagging(WriteError::Io {
                path: copy.to_owned(),
                source,
            })
        };
        let made = fs_err::metadata(copy).map_err(io)?.permissions();
        // Left alone when it may be, as some disks refuse any change of permissions.
        let read_only = made.mode() & OWNER_WRITE == 0;
        if read_only {
            fs_err::set_permissions(copy, std::fs::Permissions::from_mode(OWNER_ONLY))
                .map_err(io)?;
        }
        // Read after the change of permissions, which a stamp may tell.
        let stamp = fs_err::metadata(copy)
            .and_then(|metadata| FileStamp::of(&metadata))
            .map_err(io)?;
        write(copy, stamp, &self.tags).map_err(tagging)?;
        if read_only {
            fs_err::set_permissions(copy, made).map_err(io)?;
        }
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

/// A copy whose program is running. Dropped, it ends the program and removes the temporary file.
#[derive(Debug)]
pub(super) struct Started {
    // Dropped before `temporary`, so that nothing writes to the file once it is removed.
    program: Program,
    temporary: TempPath,
    /// The folder the copy goes into, and its path there.
    folder: PathBuf,
    now: PathBuf,
}

/// Why the converted copy of the file at `path` could not be put at `to`.
fn failed(path: &Path, to: &Path, source: io::Error) -> ApplyError {
    match source.kind() {
        ErrorKind::AlreadyExists => ApplyError::Exists {
            path: to.to_owned(),
        },
        _ => ApplyError::Convert {
            path: path.to_owned(),
            to: to.to_owned(),
            source,
        },
    }
}

/// How a program that was run ended.
enum Ran {
    /// By itself, having printed this last.
    Ended(ExitStatus, String),
    /// Because it was asked to.
    Stopped,
}

/// A program that is running, with the reading end of both its outputs. Dropped before it has
/// ended, it is ended.
#[derive(Debug)]
struct Program {
    /// `None` once it has been waited for.
    child: Option<Child>,
    printed: io::PipeReader,
}

/// Starts `command`, both its outputs going into one pipe, in order.
///
/// It runs in a process group of its own, so that ending it also ends the programs it started,
/// as a wrapper script does.
fn spawn(mut command: Command) -> io::Result<Program> {
    let (printed, writer) = io::pipe()?;
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let child = command.spawn()?;
    // `command` holds the writing end, which has to close for the reading to end.
    Ok(Program {
        child: Some(child),
        printed,
    })
}

impl Program {
    /// Waits for it to end, or ends it once `stop` says so, and keeps the last of what it
    /// printed.
    fn wait(mut self, stop: &dyn Fn() -> bool) -> io::Result<Ran> {
        let Some(child) = &mut self.child else {
            return Ok(Ran::Stopped);
        };
        let mut kept = Tail(VecDeque::with_capacity(KEPT_OUTPUT));
        let Some(status) = watch(child, &self.printed, &mut kept, stop)? else {
            return Ok(Ran::Stopped);
        };
        // Waited for, so there is nothing left to end.
        self.child = None;
        let said = String::from_utf8_lossy(kept.0.make_contiguous());
        Ok(Ran::Ended(status, said.trim().to_owned()))
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            end(child);
        }
    }
}

/// Reads what `child` prints until its output closes, then waits for it. `None` when `stop` said
/// to go no further.
///
/// It never waits longer than [`LOOK_EVERY`] at a time: a program that started another may have
/// ended and left it running with the output open.
fn watch(
    child: &mut Child,
    printed: &io::PipeReader,
    kept: &mut Tail,
    stop: &dyn Fn() -> bool,
) -> io::Result<Option<ExitStatus>> {
    let look_every = Timespec::try_from(LOOK_EVERY).map_err(io::Error::other)?;
    let mut buffer = [0; 4096];
    loop {
        if stop() {
            return Ok(None);
        }
        let mut ready = [PollFd::new(printed, PollFlags::IN)];
        match poll(&mut ready, Some(&look_every)) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => {}
            Err(error) => return Err(error.into()),
        }
        match rustix::io::read(printed, &mut buffer) {
            Ok(0) => break,
            Ok(count) => kept.write_all(buffer.get(..count).unwrap_or_default())?,
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    // So that the program is waited for only once nothing is left to read: until then its
    // process group keeps its number, and ending the group cannot reach another's.
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if stop() {
            return Ok(None);
        }
        thread::sleep(LOOK_EVERY);
    }
}

/// Ends `child` and what is left of its process group, and waits for it.
fn end(child: &mut Child) {
    if let Err(error) = kill_process_group(Pid::from_child(child), Signal::KILL) {
        tracing::debug!(%error, "cannot end the program's process group");
    }
    if let Err(error) = child.kill().and_then(|()| child.wait().map(drop)) {
        tracing::warn!(%error, "cannot end a program that was converting");
    }
}

/// The last [`KEPT_OUTPUT`] bytes written to it.
struct Tail(VecDeque<u8>);

impl io::Write for Tail {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.extend(bytes);
        self.0.drain(..self.0.len().saturating_sub(KEPT_OUTPUT));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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
