//! Everything `aeri` shows the user, written to whatever the caller passes (stdout in
//! `main`, a buffer in tests). Diagnostics go to stderr through `tracing`.

use std::backtrace::BacktraceStatus;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::io::{self, Write};
use std::iter;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{PlaybackState, Printable, StreamSpec, Tally, Track, Transport, Volume};
use aeri_player::{
    Album, AlbumBy, AlbumField, ApplyError, BackupCopy, CopyReason, Finding, FindingKind, Item,
    Normalization, PlaceError, PlaybackOrder, PlayerState, RemoteStatus, Restored, StreamChange,
    UnmeasuredError, Unplaced, place,
};
use aeri_script::Format;

/// How lines end, and whether the progress line may clear what a longer one left behind.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Style {
    newline: &'static str,
    clear_rest: &'static str,
}

impl Style {
    /// For output that is not driving a terminal: plain newlines and no control codes.
    pub(crate) const PLAIN: Self = Self {
        newline: "\n",
        clear_rest: "",
    };

    /// For a terminal in raw mode, which does not turn a newline into a carriage return and a
    /// line feed, and which can erase to the end of the line.
    pub(crate) const RAW_TERMINAL: Self = Self {
        newline: "\r\n",
        clear_rest: "\x1b[K",
    };
}

/// What the progress line says besides the transport and the clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Status {
    /// The entry playing, counted from 1, and how many the playlist has.
    pub(crate) place: Option<(usize, usize)>,
    pub(crate) order: PlaybackOrder,
    pub(crate) volume: Volume,
    pub(crate) stop_after_current: bool,
}

impl Status {
    pub(crate) fn of(state: &PlayerState) -> Self {
        Self {
            place: place(
                &state.playlists,
                state.current.as_ref().and_then(Item::entry),
            ),
            order: state.order,
            volume: state.volume,
            stop_after_current: state.stop_after_current,
        }
    }
}

fn order_name(order: PlaybackOrder) -> &'static str {
    match order {
        PlaybackOrder::Default => "default",
        PlaybackOrder::RepeatTrack => "repeat-track",
        PlaybackOrder::RepeatPlaylist => "repeat-playlist",
        PlaybackOrder::Shuffle => "shuffle",
        _ => "unknown order",
    }
}

fn volume_text(volume: Volume) -> String {
    if volume == Volume::SILENT {
        "muted".to_owned()
    } else {
        format!("{:.1} dB", volume.db())
    }
}

/// Rewrites the progress line in place.
pub(crate) fn progress(
    out: &mut impl Write,
    style: Style,
    state: &PlaybackState,
    status: &Status,
) -> io::Result<()> {
    if let PlaybackState::Active {
        transport,
        position,
        ..
    } = state
    {
        let label = match transport {
            Transport::Buffering => "buffering",
            Transport::Playing => "playing",
            Transport::Paused => "paused",
        };
        write!(out, "\r{label:<9} {}", clock(*position))?;
        settings(out, status)?;
        write!(out, "{}", style.clear_rest)?;
        out.flush()?;
    }
    Ok(())
}

/// What follows the transport and the clock on a line that says what is playing.
fn settings(out: &mut impl Write, status: &Status) -> io::Result<()> {
    if let Some((at, of)) = status.place {
        write!(out, "  {at} of {of}")?;
    }
    write!(
        out,
        "  {}  {}",
        order_name(status.order),
        volume_text(status.volume)
    )?;
    if status.stop_after_current {
        write!(out, "  stopping after this track")?;
    }
    Ok(())
}

/// What a running aeri is doing: the track it has loaded on a line of its own, then whether it
/// plays, is paused or is stopped, and how.
pub(crate) fn status(out: &mut impl Write, running: &RemoteStatus) -> io::Result<()> {
    let status = Status {
        place: running.place,
        order: running.order,
        volume: running.volume,
        stop_after_current: running.stop_after_current,
    };
    match &running.heard {
        Some(heard) => {
            writeln!(out, "{}", heard.track)?;
            let label = if heard.paused { "paused" } else { "playing" };
            write!(out, "{label:<9} {}", clock(heard.position))?;
        }
        None => write!(out, "stopped")?,
    }
    settings(out, &status)?;
    writeln!(out)
}

/// How far a loudness scan is, over the line it last wrote.
pub(crate) fn measuring(out: &mut impl Write, done: u64, total: u64) -> io::Result<()> {
    write!(out, "\rmeasuring {done} of {total}\x1b[K")?;
    out.flush()
}

/// Erases a line that was rewritten in place.
pub(crate) fn erase_line(out: &mut impl Write) -> io::Result<()> {
    write!(out, "\r\x1b[K")?;
    out.flush()
}

/// `track` as `format` shows it. A terminal gets the values escaped, since a tag or a file name can
/// hold control characters; anything else gets them as they are. The format's own text is the
/// user's, and is never escaped.
pub(crate) fn rendered(format: &Format, track: &Track, to_terminal: bool) -> String {
    if to_terminal {
        format.render_with(track, |value| Printable(value).to_string())
    } else {
        format.render(track)
    }
}

/// Writes a library folder on a line of its own: escaped for a terminal, and byte for byte for
/// anything else, which may open it.
pub(crate) fn folder(
    out: &mut impl Write,
    path: &Path,
    to_terminal: bool,
    absent: bool,
) -> io::Result<()> {
    if to_terminal {
        let mark = if absent { " (not there)" } else { "" };
        writeln!(out, "{}{mark}", Unquoted(path))
    } else {
        out.write_all(path.as_os_str().as_bytes())?;
        out.write_all(b"\n")
    }
}

/// That the last scan of a library folder did not find it.
pub(crate) fn folder_absent(folder: &Path) -> String {
    format!("{} is not there", Unquoted(folder))
}

/// What a scan of one of the library folders did.
pub(crate) fn folder_report(folder: &Path, report: &aeri_player::ScanReport) -> String {
    format!("{}: {}", Unquoted(folder), scan_report(report))
}

/// Why one of the library folders was not scanned.
pub(crate) fn folder_failed(folder: &Path, error: &dyn Error) -> String {
    let why = causes(error);
    format!("cannot scan {}: {}", Unquoted(folder), Printable(&why))
}

pub(crate) fn not_scanned(failed: usize, folders: usize) -> String {
    format!("cannot scan {failed} of {folders} folders")
}

pub(crate) fn no_folders() -> &'static str {
    "the library has no folders; `aeri scan DIR` adds one"
}

/// What removing a library folder did.
pub(crate) fn removed_folder(folder: &Path) -> String {
    format!("removed {} from the library", Unquoted(folder))
}

/// Names the track that has started playing, on a line of its own.
pub(crate) fn now_playing(out: &mut impl Write, style: Style, name: &str) -> io::Result<()> {
    write!(out, "{name}{}", style.newline)
}

/// An error whose text is escaped already, so that its line breaks are its own.
#[derive(Debug)]
pub(crate) struct Escaped(pub(crate) String);

impl fmt::Display for Escaped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Escaped {}

/// Why a command failed and its causes, laid out as `anyhow` does, each escaped: the text of an
/// error can hold a file name.
pub(crate) fn failure(error: &anyhow::Error) -> String {
    let what = error.downcast_ref::<Escaped>().map_or_else(
        || Printable(&error.to_string()).to_string(),
        ToString::to_string,
    );
    let mut said = format!("Error: {what}");
    let causes: Vec<String> = error.chain().skip(1).map(ToString::to_string).collect();
    // Writing to a String cannot fail.
    match causes.as_slice() {
        [] => {}
        [only] => {
            write!(said, "\n\nCaused by:\n    {}", Printable(only)).ok();
        }
        several => {
            said.push_str("\n\nCaused by:");
            for (number, cause) in several.iter().enumerate() {
                write!(said, "\n{number:>5}: {}", Printable(cause)).ok();
            }
        }
    }
    if error.backtrace().status() == BacktraceStatus::Captured {
        write!(said, "\n\nStack backtrace:\n{}", error.backtrace()).ok();
    }
    said
}

/// What `autoplaylist` made.
pub(crate) fn autoplaylist(count: usize, name: &str) -> String {
    format!("made the autoplaylist {name:?}: {}", tracks(count))
}

/// What a scan found.
pub(crate) fn scan_report(report: &aeri_player::ScanReport) -> String {
    format!(
        "{} added, {} changed, {} unchanged, {} moved, {} missing, {} unreadable",
        report.added,
        report.changed,
        report.unchanged,
        report.moved,
        report.missing,
        report.unreadable
    )
}

/// What a reconnect did.
pub(crate) fn reconnected(old: &Path, new: &Path) -> String {
    format!("reconnected {} to {}", Unquoted(old), Unquoted(new))
}

pub(crate) fn nothing_moved() -> &'static str {
    "no track that a playlist or the queue holds may have moved"
}

/// A track of a doubtful match and the files it may be, each line ended.
pub(crate) fn may_have_moved(track: &Path, candidates: &[&Path]) -> String {
    if let [only] = candidates {
        return format!("{} may now be {}\n", Quoted(track), Quoted(only));
    }
    let mut said = format!("{} may be one of:\n", Quoted(track));
    for candidate in candidates {
        writeln!(said, "  {}", Quoted(candidate)).ok();
    }
    said
}

/// What follows the list of doubtful matches.
pub(crate) fn may_have_moved_in_all(count: usize) -> String {
    format!(
        "{} may have moved; nothing was changed. --write reconnects each track that has one \
         candidate",
        tracks(count)
    )
}

pub(crate) fn several_candidates(track: &Path) -> String {
    left_alone(track, "several files may be it")
}

pub(crate) fn file_wanted_twice(track: &Path) -> String {
    left_alone(track, "another track may be the same file")
}

/// A track whose match went between the list and the reconnect.
pub(crate) fn no_longer_a_match(track: &Path) -> String {
    format!(
        "left alone {}: its match changed; run `reconnect` again",
        Quoted(track)
    )
}

fn left_alone(track: &Path, why: &str) -> String {
    format!(
        "left alone {}: {why}; name one with `reconnect OLD NEW`",
        Quoted(track)
    )
}

/// What an import made.
pub(crate) fn imported(count: usize, playlist: &str) -> String {
    format!("imported {} into the playlist {playlist:?}", tracks(count))
}

/// What an export wrote.
pub(crate) fn exported(count: usize, file: &str) -> String {
    format!("wrote {} to {}", tracks(count), Printable(file))
}

/// How many files a dry run found to change.
/// The command that lists the copies of `database`, the default one when none was named.
pub(crate) fn restore_command(database: Option<&Path>) -> String {
    database.map_or_else(
        || "aeri restore".to_owned(),
        |database| {
            let path = shell_word(&database.display().to_string());
            format!("aeri --database {path} restore")
        },
    )
}

/// `text` as one word of a POSIX shell.
fn shell_word(text: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-".contains(c);
    if text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

pub(crate) fn no_copies(database: &Path) -> String {
    format!("there are no copies of {}", Unquoted(database))
}

/// One copy in the list: its name, how old it is, why it was made and what it holds.
pub(crate) fn copy(copy: &BackupCopy) -> String {
    let age = copy.age.map_or_else(|| "age unknown".to_owned(), age);
    let reason = match copy.reason {
        CopyReason::Daily => "daily",
        CopyReason::Migration => "before a migration",
        CopyReason::Restore => "before a restore",
    };
    let contents = copy.contents.map_or_else(
        || "cannot be read".to_owned(),
        |contents| {
            format!(
                "{}, {}",
                counted(contents.tracks, "track"),
                counted(contents.playlists, "playlist")
            )
        },
    );
    format!("{}  {age}  {reason}  {contents}", copy.name)
}

/// An age in the largest whole unit it has.
fn age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "just now".to_owned(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    format!("{} old", counted(count, unit))
}

fn counted(count: u32, unit: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// What a restore did, ending with the name that undoes it.
pub(crate) fn restored(restored: &Restored) -> String {
    let done = format!("restored {}", Unquoted(&restored.copy));
    match restored.kept.as_deref().and_then(Path::file_name) {
        Some(name) => format!(
            "{done}; the database it replaced is kept as {}",
            Unquoted(Path::new(name))
        ),
        None => done,
    }
}

/// What a change set does to its files, as the lines about it say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Doing {
    /// Writes, renames, moves or copies them.
    Writing,
    /// Moves them to the Trash.
    Trashing,
}

impl Doing {
    /// [`would_change`], or that the files would move to the Trash.
    pub(crate) fn would(self, tally: Tally) -> String {
        match (self, tally.files + tally.folders) {
            (Self::Writing, _) => would_change(tally),
            (Self::Trashing, 0) => "0 files would move to the Trash".to_owned(),
            (Self::Trashing, items) => {
                let them = if items == 1 { "it" } else { "them" };
                let items = files_and_folders(tally);
                format!(
                    "{items} would move to the Trash; nothing was moved. Use --write to move {them}"
                )
            }
        }
    }

    /// [`wrote`], or how many files moved to the Trash.
    pub(crate) fn did(self, tally: Tally, copied: usize) -> String {
        match self {
            Self::Writing => wrote(tally, copied),
            Self::Trashing => format!("moved {} to the Trash", files_and_folders(tally)),
        }
    }

    /// [`refused`], for either.
    pub(crate) fn refused(self, refused_part: Tally, all: Tally) -> String {
        match self {
            Self::Writing => refused(refused_part, all),
            Self::Trashing => format!(
                "{} cannot be moved to the Trash; nothing was moved",
                parts_of(refused_part, all)
            ),
        }
    }

    /// How a line starts that says why a file is refused.
    const fn cannot(self) -> &'static str {
        match self {
            Self::Writing => "cannot be written",
            Self::Trashing => "cannot be moved to the Trash",
        }
    }

    /// How a line starts that says where it stopped.
    const fn stopped_at(self) -> &'static str {
        match self {
            Self::Writing => "the write stopped at",
            Self::Trashing => "moving to the Trash stopped at",
        }
    }
}

/// What `--write` would do.
pub(crate) fn would_change(tally: Tally) -> String {
    let (changes, them) = match tally {
        Tally {
            files: 0,
            folders: 0,
        } => return "0 files would change".to_owned(),
        Tally { files, folders: 0 } => (
            format!("{} would change", counted_files(files)),
            if files == 1 { "write it" } else { "write them" },
        ),
        Tally { files: 0, folders } => (
            format!("{} would be renamed", counted_folders(folders)),
            if folders == 1 {
                "rename it"
            } else {
                "rename them"
            },
        ),
        Tally { files, folders } => (
            format!(
                "{} would change and {} would be renamed",
                counted_files(files),
                counted_folders(folders)
            ),
            "do both",
        ),
    };
    format!("{changes}; nothing was written. Use --write to {them}")
}

/// What the check found for one file, one line each; nothing for a file with nothing to say.
pub(crate) fn checked(
    doing: Doing,
    path: &Path,
    other_links: u64,
    result: &Result<Box<[Normalization]>, ApplyError>,
) -> String {
    let normalizations = result.iter().flatten().map(ToString::to_string);
    let links = match other_links {
        0 => None,
        1 => Some("1 other link keeps the old tags".to_owned()),
        links => Some(format!("{links} other links keep the old tags")),
    };
    let errors = result
        .as_ref()
        .err()
        .into_iter()
        .flat_map(reasons)
        .map(|reason| format!("{}: {reason}", doing.cannot()));
    let mut said = String::new();
    for text in normalizations.chain(links).chain(errors) {
        // Writing to a String cannot fail.
        writeln!(said, "{}: {}", Quoted(path), Printable(&text)).ok();
    }
    said
}

/// Why nothing was written.
pub(crate) fn refused(unwritable: Tally, all: Tally) -> String {
    let files = (unwritable.files > 0).then(|| {
        let all = counted_files(all.files);
        format!("{} of {all} cannot be written", unwritable.files)
    });
    let folders = (unwritable.folders > 0).then(|| {
        let all = counted_folders(all.folders);
        format!("{} of {all} cannot be renamed", unwritable.folders)
    });
    let why: Vec<_> = files.into_iter().chain(folders).collect();
    format!("{}; nothing was written", why.join(" and "))
}

/// A file that `--skip-unwritable` leaves as it is. Why is in the lines of the check.
pub(crate) fn left_out(path: &Path) -> String {
    format!("left out {}", Quoted(path))
}

/// A file with no destination, or that cannot be converted, and why.
pub(crate) fn unplaced(unplaced: &Unplaced) -> String {
    let what = if unplaced.reason == PlaceError::UnknownLength {
        "cannot convert"
    } else {
        "no destination for"
    };
    format!("{what} {}: {}", Quoted(&unplaced.path), unplaced.reason)
}

/// Why nothing was written when some files have no destination, or cannot be converted.
pub(crate) fn nothing_moved_without(unplaced: &[Unplaced]) -> String {
    let files = counted_files(unplaced.len());
    if unplaced
        .iter()
        .all(|unplaced| unplaced.reason == PlaceError::UnknownLength)
    {
        format!("cannot convert {files}; nothing was written")
    } else {
        format!("no destination for {files}; nothing was written")
    }
}

/// A file of a conversion that was not converted, or not copied, and why.
pub(crate) fn unconverted(path: &Path, error: &ApplyError, copy: bool) -> String {
    let what = if copy { "copied" } else { "converted" };
    format!(
        "not {what}: {}: {}",
        Quoted(path),
        Printable(&causes(error))
    )
}

/// Why a conversion ends in failure once the rest of it is done.
pub(crate) fn not_converted(conversions: usize, copies: usize) -> String {
    let parts: Vec<String> = [(conversions, "converted"), (copies, "copied")]
        .into_iter()
        .filter(|&(files, _)| files > 0)
        .map(|(files, what)| format!("{} could not be {what}", counted_files(files)))
        .collect();
    parts.join(" and ")
}

/// A converted copy whose sample rate or channels are not the original's.
pub(crate) fn stream_change(path: &Path, change: StreamChange) -> String {
    let StreamChange { from, to, .. } = change;
    let shape = |spec: StreamSpec| {
        let channels = match spec.channels.get() {
            1 => "1 channel".to_owned(),
            count => format!("{count} channels"),
        };
        format!("{} Hz, {channels}", spec.sample_rate.get())
    };
    format!(
        "the copy of {} has {}; the original has {}",
        Quoted(path),
        shape(to),
        shape(from)
    )
}

/// A file a `ReplayGain` scan has no values for, and why.
pub(crate) fn unmeasured(path: &Path, error: &UnmeasuredError) -> String {
    let causes: Vec<String> = anyhow::Chain::new(error).map(ToString::to_string).collect();
    format!(
        "not measured: {}: {}",
        Quoted(path),
        Printable(&causes.join(": "))
    )
}

/// An album a `ReplayGain` scan gives no album values, not all its tracks being measured.
pub(crate) fn without_album_values(album: &Album) -> String {
    let by = match &album.by {
        AlbumBy::Artist(artist) => format!("by {artist:?}"),
        AlbumBy::Folder(folder) => format!("in {}", Quoted(folder)),
        _ => String::new(),
    };
    format!(
        "no album values: {:?} {by}: not every track of it could be measured",
        album.title
    )
}

/// How many files were written, and how many folders renamed. `copied` of the files are ones a
/// conversion took unchanged; when there are any, they are told from the converted.
pub(crate) fn wrote(tally: Tally, copied: usize) -> String {
    if copied > 0 {
        let converted = tally.files.saturating_sub(copied);
        let files = counted_files(tally.files);
        return format!("wrote {files}: {converted} converted, {copied} copied");
    }
    let renamed = || format!("renamed {}", counted_folders(tally.folders));
    match tally {
        Tally { folders: 0, files } => format!("wrote {}", counted_files(files)),
        Tally { files: 0, .. } => renamed(),
        Tally { files, .. } => format!("wrote {} and {}", counted_files(files), renamed()),
    }
}

/// Where a write stopped, why, one reason to a line, and which files it left as they were.
pub(crate) fn stopped(
    doing: Doing,
    path: &Path,
    error: &ApplyError,
    not_attempted: &[PathBuf],
) -> String {
    let start = format!("{} {}", doing.stopped_at(), Quoted(path));
    let stops = reasons(error)
        .into_iter()
        .map(|reason| format!("{start}: {}", Printable(&reason)));
    let rest = not_attempted
        .iter()
        .map(|path| format!("not attempted: {}", Quoted(path)));
    stops.chain(rest).collect::<Vec<_>>().join("\n")
}

/// Why the library does not have what a write did.
pub(crate) fn unrecorded(error: &ApplyError) -> String {
    Printable(&causes(error)).to_string()
}

/// That a conversion was stopped, and which files it left without a copy.
pub(crate) fn interrupted(not_attempted: &[PathBuf]) -> String {
    let rest = not_attempted
        .iter()
        .map(|path| format!("not attempted: {}", Quoted(path)));
    iter::once("the conversion was stopped".to_owned())
        .chain(rest)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Why a file cannot be written, one reason to a line: every problem of its tags, or else
/// the error and its causes.
fn reasons(error: &ApplyError) -> Vec<String> {
    match error {
        ApplyError::Tags(tags) => tags.problems.iter().map(ToString::to_string).collect(),
        error => vec![causes(error)],
    }
}

/// An error and its causes on one line.
pub(crate) fn causes(error: &dyn Error) -> String {
    iter::successors(Some(error), |&error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

/// What is wrong on one line, then each file it is wrong in on a line of its own. It quotes tags,
/// which come from files, so they are escaped.
pub(crate) fn finding(finding: &Finding) -> String {
    let mut text = match &finding.kind {
        FindingKind::Missing(field) => format!("missing {field}"),
        FindingKind::Unwritable(problem) => problem.to_string(),
        FindingKind::AboveTotal {
            field,
            number,
            total,
        } => format!("{field} {number} is above its total of {total}"),
        FindingKind::Differs { field, versions } => {
            let found = quoted(versions);
            match field {
                AlbumField::Name => format!("one album, its name spelled in several ways: {found}"),
                AlbumField::Artist => format!("one album, more than one ALBUMARTIST: {found}"),
                AlbumField::Date => format!("one album, more than one DATE: {found}"),
                AlbumField::TrackTotal { disc } => {
                    format!("one album, more than one TOTALTRACKS on disc {disc}: {found}")
                }
                AlbumField::DiscTotal => format!("one album, more than one TOTALDISCS: {found}"),
            }
        }
        FindingKind::NoAlbumArtist { artists } => {
            format!(
                "one album, several artists and no ALBUMARTIST: {}",
                quoted(artists)
            )
        }
        FindingKind::SharedNumber {
            disc,
            track,
            titles,
        } => format!(
            "one album, several titles as track {track} of disc {disc}: {}",
            quoted(titles)
        ),
        FindingKind::Duplicates {
            artists,
            titles,
            albums,
        } => format!(
            "one track more than once: {} by {} on {}",
            values(titles),
            values(artists),
            values(albums)
        ),
        // A reason can quote what a parser said of a file.
        FindingKind::File(problem) => Printable(&problem.to_string()).to_string(),
    };
    text.push('\n');
    for path in &finding.paths {
        // Writing to a `String` cannot fail.
        writeln!(text, "  {}", Quoted(path)).ok();
    }
    text
}

/// Each version quoted and escaped, with `+` between the values of one that has several.
fn quoted(versions: &[Box<[Arc<str>]>]) -> String {
    let versions: Vec<String> = versions.iter().map(|version| values(version)).collect();
    versions.join(", ")
}

/// One version's values, each quoted and escaped, with `+` between them.
fn values(values: &[Arc<str>]) -> String {
    let values: Vec<String> = values.iter().map(|value| format!("{value:?}")).collect();
    values.join(" + ")
}

pub(crate) fn findings_in_all(count: usize) -> String {
    match count {
        0 => "nothing to report".to_owned(),
        1 => "1 finding".to_owned(),
        _ => format!("{count} findings"),
    }
}

/// A line saying what was left out of a folder or a playlist, and why. It can quote a playlist's
/// text, so control characters are escaped.
pub(crate) fn skipped(what: &str) -> String {
    format!("left out: {}", Printable(what))
}

/// A path quoted and escaped. Clippy refuses `{:?}` on a path, but its `display()` would not
/// escape it.
struct Quoted<'a>(&'a Path);

impl fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.0, f)
    }
}

/// A path escaped but not quoted.
struct Unquoted<'a>(&'a Path);

impl fmt::Display for Unquoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printable(&self.0.display().to_string()).fmt(f)
    }
}

fn counted_files(count: usize) -> String {
    if count == 1 {
        "1 file".to_owned()
    } else {
        format!("{count} files")
    }
}

/// The files and folders of `tally`, naming only what there is.
fn files_and_folders(tally: Tally) -> String {
    match tally {
        Tally { files, folders: 0 } => counted_files(files),
        Tally { files: 0, folders } => counted_folders(folders),
        Tally { files, folders } => {
            format!("{} and {}", counted_files(files), counted_folders(folders))
        }
    }
}

/// How many of all the files, and of all the folders, `part` is.
fn parts_of(part: Tally, all: Tally) -> String {
    let files = (part.files > 0).then(|| {
        let all = counted_files(all.files);
        format!("{} of {all}", part.files)
    });
    let folders = (part.folders > 0).then(|| {
        let all = counted_folders(all.folders);
        format!("{} of {all}", part.folders)
    });
    let parts: Vec<_> = files.into_iter().chain(folders).collect();
    parts.join(" and ")
}

fn counted_folders(count: usize) -> String {
    if count == 1 {
        "1 folder".to_owned()
    } else {
        format!("{count} folders")
    }
}

fn tracks(count: usize) -> String {
    if count == 1 {
        "1 track".to_owned()
    } else {
        format!("{count} tracks")
    }
}

/// Ends the progress line.
pub(crate) fn finish(out: &mut impl Write, style: Style) -> io::Result<()> {
    write!(out, "{}", style.newline)?;
    out.flush()
}

/// `m:ss`, or `h:mm:ss` from an hour.
fn clock(position: Duration) -> String {
    let seconds = position.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU64, NonZeroUsize};
    use std::sync::Arc;

    use aeri_core::{FieldName, Source};
    use aeri_player::{
        FakeSink, LibraryError, Player, Sequence, TagEdits, TagProblem, TagSelection, WriteError,
    };

    use aeri_player::Position;

    use super::*;

    #[test]
    fn an_age_is_given_in_the_largest_whole_unit_it_has() {
        for (seconds, wanted) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1 minute old"),
            (3599, "59 minutes old"),
            (3600, "1 hour old"),
            (86_399, "23 hours old"),
            (86_400, "1 day old"),
            (172_800, "2 days old"),
        ] {
            assert_eq!(age(Duration::from_secs(seconds)), wanted, "{seconds}");
        }
    }

    #[test]
    fn a_copy_is_listed_with_why_it_was_made() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let database = directory.path().join("library.db");
        let copies = directory.path().join("library.db.backups");
        fs_err::create_dir(&copies).expect("made");
        for (name, wanted) in [
            ("20000101T000000.000Z-v5-daily.db", "daily"),
            ("20000101T000000.000Z-v5-migration.db", "before a migration"),
            ("20000101T000000.000Z-v5-restore.db", "before a restore"),
        ] {
            fs_err::write(copies.join(name), "junk").expect("written");
            let listed = aeri_player::copies(&database).expect("listed");

            let line = copy(&listed[0]);

            assert!(
                line.starts_with(name)
                    && line.ends_with(&format!("days old  {wanted}  cannot be read")),
                "{line}"
            );
            fs_err::remove_file(copies.join(name)).expect("removed");
        }
    }

    #[test]
    fn the_restore_command_names_the_database_only_when_one_was_named() {
        assert_eq!(restore_command(None), "aeri restore");
        assert_eq!(
            restore_command(Some(Path::new("/x/lib.db"))),
            "aeri --database /x/lib.db restore"
        );
        assert_eq!(
            restore_command(Some(Path::new("/a b/it's.db"))),
            r"aeri --database '/a b/it'\''s.db' restore"
        );
    }

    fn song(path: &str) -> Arc<Track> {
        Arc::new(Track::new(Source::File(PathBuf::from(path))))
    }

    fn active(transport: Transport, seconds: u64) -> PlaybackState {
        PlaybackState::Active {
            track: song("a.flac"),
            transport,
            position: Duration::from_secs(seconds),
            output: None,
        }
    }

    fn bare() -> Status {
        Status {
            place: None,
            order: PlaybackOrder::Default,
            volume: Volume::UNITY,
            stop_after_current: false,
        }
    }

    fn shown(write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut out = Vec::new();
        write(&mut out).expect("writing to memory cannot fail");
        String::from_utf8(out).expect("output is UTF-8")
    }

    #[test]
    fn progress_rewrites_one_line_with_the_transport_the_clock_the_order_and_the_volume() {
        assert_eq!(
            shown(|out| progress(out, Style::PLAIN, &active(Transport::Playing, 61), &bare())),
            "\rplaying   1:01  default  0.0 dB"
        );
        assert_eq!(
            shown(|out| progress(out, Style::PLAIN, &active(Transport::Buffering, 0), &bare())),
            "\rbuffering 0:00  default  0.0 dB"
        );
        assert_eq!(
            shown(|out| progress(out, Style::PLAIN, &active(Transport::Paused, 5), &bare())),
            "\rpaused    0:05  default  0.0 dB"
        );
    }

    #[test]
    fn progress_says_which_entry_of_how_many_when_it_knows() {
        let status = Status {
            place: Some((2, 5)),
            order: PlaybackOrder::Shuffle,
            volume: Volume::from_db(-6.0),
            stop_after_current: false,
        };

        assert_eq!(
            shown(|out| progress(out, Style::PLAIN, &active(Transport::Playing, 1), &status)),
            "\rplaying   0:01  2 of 5  shuffle  -6.0 dB"
        );
    }

    #[test]
    fn progress_says_when_it_will_stop_and_when_the_volume_is_off() {
        let status = Status {
            volume: Volume::SILENT,
            stop_after_current: true,
            ..bare()
        };

        assert_eq!(
            shown(|out| progress(out, Style::PLAIN, &active(Transport::Playing, 1), &status)),
            "\rplaying   0:01  default  muted  stopping after this track"
        );
    }

    #[test]
    fn a_terminal_style_erases_what_a_longer_line_left_behind() {
        assert_eq!(
            shown(|out| progress(
                out,
                Style::RAW_TERMINAL,
                &active(Transport::Playing, 1),
                &bare()
            )),
            "\rplaying   0:01  default  0.0 dB\x1b[K"
        );
    }

    #[test]
    fn every_order_has_its_flag_name() {
        for (order, name) in [
            (PlaybackOrder::Default, "default"),
            (PlaybackOrder::RepeatTrack, "repeat-track"),
            (PlaybackOrder::RepeatPlaylist, "repeat-playlist"),
            (PlaybackOrder::Shuffle, "shuffle"),
        ] {
            assert_eq!(order_name(order), name);
        }
    }

    #[test]
    fn progress_shows_nothing_when_stopped() {
        assert_eq!(
            shown(|out| progress(out, Style::PLAIN, &PlaybackState::Stopped, &bare())),
            ""
        );
    }

    #[test]
    fn the_track_that_started_is_named_on_its_own_line() {
        assert_eq!(
            shown(|out| now_playing(out, Style::PLAIN, "Artist — Title")),
            "Artist — Title\n"
        );
    }

    #[test]
    fn a_track_is_rendered_with_its_values_escaped_only_for_a_terminal() {
        let mut track = Track::new(Source::File("/m/a\n\x1b[31mred.flac".into()));
        track.tags =
            iter::once((FieldName::from("ALBUM"), Arc::<str>::from("b\t\u{9b}2J"))).collect();
        let format = Format::parse("{title}\t{album}", &aeri_script::Fallbacks::defaults())
            .expect("the format parses");

        assert_eq!(
            rendered(&format, &track, true),
            "a\\n\\u{1b}[31mred\tb\\t\\u{9b}2J"
        );
        assert_eq!(
            rendered(&format, &track, false),
            "a\n\x1b[31mred\tb\t\u{9b}2J"
        );
    }

    #[test]
    fn a_raw_terminal_gets_a_carriage_return_with_every_new_line() {
        assert_eq!(
            shown(|out| now_playing(out, Style::RAW_TERMINAL, "a")),
            "a\r\n"
        );
        assert_eq!(shown(|out| finish(out, Style::RAW_TERMINAL)), "\r\n");
    }

    #[test]
    fn finish_ends_the_line() {
        assert_eq!(shown(|out| finish(out, Style::PLAIN)), "\n");
    }

    #[test]
    fn a_failure_is_laid_out_as_anyhow_does_with_each_cause_escaped() {
        let of = |causes: &[&'static str]| {
            let (first, rest) = causes.split_first().expect("one at least");
            rest.iter()
                .fold(anyhow::Error::msg(*first), |error, cause| {
                    error.context(*cause)
                })
        };
        // CI asks for backtraces.
        let without_backtrace = |text: String| {
            text.split_once("\n\nStack backtrace:")
                .map_or_else(|| text.clone(), |(said, _)| said.to_owned())
        };

        for causes in [&["a"][..], &["a", "b"], &["a", "b", "c"]] {
            let error = of(causes);
            assert_eq!(
                without_backtrace(failure(&error)),
                without_backtrace(format!("Error: {error:?}"))
            );
        }
        assert_eq!(
            without_backtrace(failure(&of(&["a\n\x1b", "b\n", "c\r"]))),
            "Error: c\\r\n\nCaused by:\n    0: b\\n\n    1: a\\n\\u{1b}"
        );
    }

    #[test]
    fn a_failure_that_is_escaped_already_keeps_its_line_breaks() {
        let said = failure(&anyhow::Error::new(Escaped("a\\n\nb".to_owned())));

        assert!(said.starts_with("Error: a\\n\nb"), "{said}");
    }

    #[test]
    fn an_autoplaylist_is_said_with_its_name_and_size() {
        assert_eq!(
            autoplaylist(1, "Mine"),
            "made the autoplaylist \"Mine\": 1 track"
        );
        assert_eq!(
            autoplaylist(0, "x"),
            "made the autoplaylist \"x\": 0 tracks"
        );
    }

    #[test]
    fn what_a_command_did_is_said_in_one_line() {
        assert_eq!(
            imported(1, "Mix"),
            "imported 1 track into the playlist \"Mix\""
        );
        assert_eq!(
            imported(0, "Mix"),
            "imported 0 tracks into the playlist \"Mix\""
        );
        assert_eq!(
            exported(12, "/x/out.m3u8"),
            "wrote 12 tracks to /x/out.m3u8"
        );
    }

    #[test]
    fn a_check_says_one_line_for_each_thing_about_a_file() {
        let path = Path::new("/m/a.mp3");
        let passed = Ok(Box::from([Normalization::ReencodedUtf8]));

        assert_eq!(
            checked(Doing::Writing, path, 0, &passed),
            "\"/m/a.mp3\": text re-encoded as UTF-8\n"
        );
        assert_eq!(
            checked(Doing::Writing, path, 1, &passed),
            "\"/m/a.mp3\": text re-encoded as UTF-8\n\"/m/a.mp3\": 1 other link keeps the old tags\n"
        );
        assert_eq!(
            checked(Doing::Writing, path, 2, &Ok(Box::default())),
            "\"/m/a.mp3\": 2 other links keep the old tags\n"
        );
        assert_eq!(checked(Doing::Writing, path, 0, &Ok(Box::default())), "");
    }

    /// An error with a cause, both holding control characters.
    fn hostile() -> ApplyError {
        ApplyError::Write(WriteError::Io {
            path: PathBuf::from("a\x1b\n"),
            source: io::Error::other("gone\x1b[2J"),
        })
    }

    const HOSTILE: &str = "cannot read or write a\\u{1b}\\n; check that it is there, that aeri may, \
                           and that the disk has room: gone\\u{1b}[2J";

    #[test]
    fn a_file_that_cannot_be_written_is_said_with_every_cause_and_no_control_character() {
        assert_eq!(
            checked(Doing::Writing, Path::new("a\x1b\n"), 0, &Err(hostile())),
            format!("\"a\\u{{1b}}\\n\": cannot be written: {HOSTILE}\n")
        );
    }

    #[test]
    fn a_trash_the_library_did_not_record_is_said_with_what_to_do_and_why() {
        let error = ApplyError::TrashNotStored {
            source: Box::new(LibraryError::Stopped),
        };

        assert_eq!(
            unrecorded(&error),
            format!("{error}: {}", LibraryError::Stopped)
        );
    }

    #[test]
    fn a_write_that_stopped_names_the_file_its_error_and_the_files_not_attempted() {
        let rest = [PathBuf::from("b\n"), PathBuf::from("c")];

        assert_eq!(
            stopped(Doing::Writing, Path::new("a"), &hostile(), &rest),
            format!(
                "the write stopped at \"a\": {HOSTILE}\nnot attempted: \"b\\n\"\nnot attempted: \"c\""
            )
        );
        assert_eq!(
            stopped(Doing::Writing, Path::new("a"), &hostile(), &[]),
            format!("the write stopped at \"a\": {HOSTILE}")
        );
    }

    /// The check's refusal of `edits` to a copy of a fixture. Only the library can make one.
    async fn refusal(edits: &TagEdits) -> ApplyError {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let music = directory.path().join("music");
        fs_err::create_dir(&music).expect("the music directory");
        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.mp3"),
            music.join("a.mp3"),
        )
        .expect("the fixture is copied");
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        let player = Player::with_fake_sink(sink, 1, &directory.path().join("library.db"))
            .expect("the player opens");
        player.scan(music).await.expect("scanned");
        let snapshot = player.library().borrow().clone();
        let paths = snapshot
            .tracks()
            .iter()
            .filter_map(|track| track.source.file().map(Path::to_owned));
        let changes = TagSelection::new(&snapshot, paths)
            .expect("the track is in the library")
            .plan(edits);
        let report = player.check(Arc::new(changes)).await.expect("checked");
        report
            .files
            .into_iter()
            .next()
            .and_then(|file| file.result.err())
            .expect("the file is refused")
    }

    #[tokio::test]
    async fn a_write_that_stopped_on_bad_tags_has_a_line_for_each_problem() {
        let mut edits = TagEdits::default();
        edits.set("DATE".into(), vec!["soon".into()]);
        edits.set("TRACKNUMBER".into(), vec!["x\x1b\n".into()]);

        let said = stopped(
            Doing::Writing,
            Path::new("a"),
            &refusal(&edits).await,
            &[PathBuf::from("b")],
        );

        let lines: Vec<_> = said.lines().collect();
        assert_eq!(lines.len(), 3, "{said}");
        assert!(
            lines[0].starts_with("the write stopped at \"a\": DATE: "),
            "{said}"
        );
        assert!(
            lines[1].starts_with("the write stopped at \"a\": TRACKNUMBER: \"x\\u{1b}\\n\" "),
            "{said}"
        );
        assert_eq!(lines[2], "not attempted: \"b\"");
    }

    #[test]
    fn counts_of_files_read_as_english() {
        let tally = |files, folders| Tally { files, folders };
        let said = |files, folders| would_change(tally(files, folders));
        let dry = "nothing was written. Use --write to";
        assert_eq!(said(0, 0), "0 files would change");
        assert_eq!(said(1, 0), format!("1 file would change; {dry} write it"));
        assert_eq!(
            said(2, 0),
            format!("2 files would change; {dry} write them")
        );
        assert_eq!(
            said(0, 1),
            format!("1 folder would be renamed; {dry} rename it")
        );
        assert_eq!(
            said(0, 2),
            format!("2 folders would be renamed; {dry} rename them")
        );
        assert_eq!(
            said(2, 1),
            format!("2 files would change and 1 folder would be renamed; {dry} do both")
        );
        assert_eq!(wrote(tally(0, 0), 0), "wrote 0 files");
        assert_eq!(wrote(tally(1, 0), 0), "wrote 1 file");
        assert_eq!(wrote(tally(2, 0), 0), "wrote 2 files");
        assert_eq!(wrote(tally(0, 1), 0), "renamed 1 folder");
        assert_eq!(wrote(tally(1, 2), 0), "wrote 1 file and renamed 2 folders");
        assert_eq!(
            wrote(tally(3, 0), 1),
            "wrote 3 files: 2 converted, 1 copied"
        );
        assert_eq!(not_converted(1, 0), "1 file could not be converted");
        assert_eq!(not_converted(0, 2), "2 files could not be copied");
        assert_eq!(
            not_converted(2, 1),
            "2 files could not be converted and 1 file could not be copied"
        );
        assert_eq!(
            refused(tally(1, 0), tally(3, 0)),
            "1 of 3 files cannot be written; nothing was written"
        );
        assert_eq!(
            refused(tally(1, 0), tally(1, 1)),
            "1 of 1 file cannot be written; nothing was written"
        );
        assert_eq!(
            refused(tally(0, 1), tally(2, 1)),
            "1 of 1 folder cannot be renamed; nothing was written"
        );
        assert_eq!(
            refused(tally(2, 1), tally(3, 2)),
            "2 of 3 files cannot be written and 1 of 2 folders cannot be renamed; nothing was written"
        );
    }

    #[test]
    fn a_match_that_went_before_it_was_accepted_is_named_with_what_to_do() {
        assert_eq!(
            no_longer_a_match(Path::new("/music/a.flac")),
            "left alone \"/music/a.flac\": its match changed; run `reconnect` again"
        );
    }

    #[test]
    fn a_scan_report_names_every_count() {
        let report = aeri_player::ScanReport::default();

        assert_eq!(
            scan_report(&report),
            "0 added, 0 changed, 0 unchanged, 0 moved, 0 missing, 0 unreadable"
        );
    }

    #[test]
    fn short_positions_read_as_minutes_and_seconds() {
        assert_eq!(clock(Duration::ZERO), "0:00");
        assert_eq!(clock(Duration::from_millis(61_900)), "1:01");
        assert_eq!(clock(Duration::from_secs(3_599)), "59:59");
    }

    #[test]
    fn positions_from_an_hour_read_with_hours() {
        assert_eq!(clock(Duration::from_secs(3_600)), "1:00:00");
        assert_eq!(clock(Duration::from_secs(3_600 * 10 + 65)), "10:01:05");
    }

    #[test]
    fn the_place_is_the_entry_counted_from_one_and_the_length_of_its_playlist() {
        let mut sequence = Sequence::new(1);
        let list = sequence.create_playlist("list".to_owned());
        let other = sequence.create_playlist("other".to_owned());
        let ids = sequence
            .append(list, vec![song("a.flac"), song("b.flac"), song("c.flac")])
            .expect("exists");
        let foreign = sequence
            .append(other, vec![song("x.flac")])
            .expect("exists")[0];
        let at = |playlist, entry| Some(Position { playlist, entry });

        assert_eq!(place(sequence.playlists(), at(list, ids[0])), Some((1, 3)));
        assert_eq!(place(sequence.playlists(), at(list, ids[2])), Some((3, 3)));
        assert_eq!(
            place(sequence.playlists(), at(other, foreign)),
            Some((1, 1))
        );
        assert_eq!(place(sequence.playlists(), None), None);
        sequence.remove(list, &[ids[1]]).expect("exists");
        assert_eq!(place(sequence.playlists(), at(list, ids[1])), None);
        assert_eq!(place(sequence.playlists(), at(other, ids[0])), None);
    }

    #[test]
    fn a_finding_says_what_is_wrong_then_each_file_escaped() {
        let one = NonZeroU64::MIN;
        let two = NonZeroU64::MIN.saturating_add(1);
        let versions = || -> Box<[Box<[Arc<str>]>]> {
            Box::from([
                Box::from([Arc::from("A\n")]),
                Box::from([Arc::from("B"), Arc::from("C")]),
            ])
        };
        let found = r#""A\n", "B" + "C""#;
        let differs = |field| FindingKind::Differs {
            field,
            versions: versions(),
        };
        let cases = [
            (
                FindingKind::Missing("DATE".into()),
                "missing DATE".to_owned(),
            ),
            (
                FindingKind::Unwritable(TagProblem::Nul {
                    field: "TITLE".into(),
                }),
                "TITLE: a value holds a NUL character; delete the character".to_owned(),
            ),
            (
                FindingKind::AboveTotal {
                    field: "DISCNUMBER".into(),
                    number: two,
                    total: one,
                },
                "DISCNUMBER 2 is above its total of 1".to_owned(),
            ),
            (
                differs(AlbumField::Name),
                format!("one album, its name spelled in several ways: {found}"),
            ),
            (
                differs(AlbumField::Artist),
                format!("one album, more than one ALBUMARTIST: {found}"),
            ),
            (
                differs(AlbumField::Date),
                format!("one album, more than one DATE: {found}"),
            ),
            (
                differs(AlbumField::TrackTotal { disc: two }),
                format!("one album, more than one TOTALTRACKS on disc 2: {found}"),
            ),
            (
                differs(AlbumField::DiscTotal),
                format!("one album, more than one TOTALDISCS: {found}"),
            ),
            (
                FindingKind::NoAlbumArtist {
                    artists: versions(),
                },
                format!("one album, several artists and no ALBUMARTIST: {found}"),
            ),
            (
                FindingKind::SharedNumber {
                    disc: one,
                    track: two,
                    titles: versions(),
                },
                format!("one album, several titles as track 2 of disc 1: {found}"),
            ),
            (
                FindingKind::Duplicates {
                    artists: Box::from([Arc::from("B"), Arc::from("C")]),
                    titles: Box::from([Arc::from("A\n")]),
                    albums: Box::from([Arc::from("D")]),
                },
                r#"one track more than once: "A\n" by "B" + "C" on "D""#.to_owned(),
            ),
        ];

        for (kind, line) in cases {
            let text = finding(&Finding {
                kind,
                paths: Box::from([PathBuf::from("/m/a\n.flac"), PathBuf::from("/m/b.flac")]),
            });

            assert_eq!(
                text,
                format!("{line}\n  \"/m/a\\n.flac\"\n  \"/m/b.flac\"\n")
            );
        }
    }

    #[test]
    fn the_findings_are_counted() {
        assert_eq!(
            [0, 1, 2].map(findings_in_all),
            ["nothing to report", "1 finding", "2 findings"]
        );
    }

    #[test]
    fn moving_to_the_trash_counts_the_files_it_speaks_of() {
        let tally = |files| Tally { files, folders: 0 };

        assert_eq!(
            Doing::Trashing.would(tally(0)),
            "0 files would move to the Trash"
        );
        assert_eq!(
            Doing::Trashing.would(tally(1)),
            "1 file would move to the Trash; nothing was moved. Use --write to move it"
        );
        assert_eq!(
            Doing::Trashing.would(tally(2)),
            "2 files would move to the Trash; nothing was moved. Use --write to move them"
        );
        assert_eq!(
            Doing::Trashing.did(tally(2), 0),
            "moved 2 files to the Trash"
        );
        assert_eq!(
            Doing::Trashing.refused(tally(1), tally(3)),
            "1 of 3 files cannot be moved to the Trash; nothing was moved"
        );
    }

    #[test]
    fn moving_to_the_trash_counts_a_whole_folder_as_one() {
        let folder = Tally {
            files: 0,
            folders: 1,
        };
        let both = Tally {
            files: 2,
            folders: 1,
        };

        assert_eq!(
            Doing::Trashing.would(folder),
            "1 folder would move to the Trash; nothing was moved. Use --write to move it"
        );
        assert_eq!(
            Doing::Trashing.would(both),
            "2 files and 1 folder would move to the Trash; nothing was moved. Use --write to move them"
        );
        assert_eq!(
            Doing::Trashing.did(both, 0),
            "moved 2 files and 1 folder to the Trash"
        );
        assert_eq!(
            Doing::Trashing.refused(folder, both),
            "1 of 1 folder cannot be moved to the Trash; nothing was moved"
        );
    }
}
