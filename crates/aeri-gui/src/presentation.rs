//! The text the status bar and the window title show.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{Change, ChangeSet, Job, JobKind, PlaybackState, Track, Transport};
use aeri_player::{Album, AlbumBy, ReplayGainReport};
use aeri_script::Format;
use gpui_kit::SharedString;

use crate::preview::one_line;
use crate::startup::chain;

/// What the window title shows for the track playing, when the layout gives no format.
pub(crate) const DEFAULT_TITLE: &str = "[{artist} — ]{title}";

/// The track the engine has loaded, if any.
pub(crate) const fn loaded_track(state: &PlaybackState) -> Option<&Arc<Track>> {
    match state {
        PlaybackState::Active { track, .. } => Some(track),
        _ => None,
    }
}

/// What the engine is doing, in a word.
pub(crate) const fn state_word(state: &PlaybackState) -> &'static str {
    match state {
        PlaybackState::Active {
            transport: Transport::Playing,
            ..
        } => "Playing",
        PlaybackState::Active {
            transport: Transport::Paused,
            ..
        } => "Paused",
        PlaybackState::Active { .. } => "Buffering",
        _ => "Stopped",
    }
}

/// `format` rendered for the loaded track, or nothing when none is loaded.
pub(crate) fn track_text(format: &Format, state: &PlaybackState) -> String {
    let mut out = String::new();
    if let Some(track) = loaded_track(state) {
        format.render_into(track, &mut out);
    }
    out
}

/// The status line: what the engine is doing, then the format for the loaded track.
pub(crate) fn status_text(format: &Format, state: &PlaybackState) -> String {
    let track = track_text(format, state);
    if track.is_empty() {
        state_word(state).to_owned()
    } else {
        format!("{}  {track}", state_word(state))
    }
}

/// The title of a window that reports `error`.
pub(crate) fn error_title(error: &str) -> String {
    format!("aeri: {error}")
}

/// What a running job is doing, in the parts that read as one line side by side, so that a view
/// short of room can shorten the folder and keep the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JobText {
    pub(crate) what: SharedString,
    /// The folder a scan reads.
    pub(crate) folder: Option<SharedString>,
    /// How far along the job is, once it knows how far it has to go.
    pub(crate) count: Option<SharedString>,
}

impl fmt::Display for JobText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        [Some(&self.what), self.folder.as_ref(), self.count.as_ref()]
            .into_iter()
            .flatten()
            .try_for_each(|part| f.write_str(part))
    }
}

pub(crate) fn job_text(job: &Job) -> JobText {
    let (what, folder) = match &job.kind {
        JobKind::Scan { root } => ("Scanning ", Some(root.display().to_string().into())),
        JobKind::Check { changes } if is_trash(changes) => ("Checking files", None),
        JobKind::Check { .. } => ("Checking tags", None),
        JobKind::Write { changes } if changes.is_conversion() => ("Converting", None),
        JobKind::Write { changes } if is_trash(changes) => ("Moving to the Trash", None),
        JobKind::Write { .. } => ("Writing tags", None),
        JobKind::ReplayGain => ("Measuring loudness", None),
        JobKind::FileCheck => ("Checking files", None),
        _ => ("Working", None),
    };
    JobText {
        what: what.into(),
        folder,
        count: job
            .total
            .map(|total| format!(": {} of {total}", job.done).into()),
    }
}

/// Whether `changes` move to the Trash, which a plan does to all of its files or to none.
fn is_trash(changes: &ChangeSet) -> bool {
    changes
        .files()
        .iter()
        .any(|file| matches!(file.change(), Change::Trash | Change::TrashFolder { .. }))
}

/// When the files were checked, and whether the check was stopped before it had looked at all
/// of them.
pub(crate) fn files_checked(ago: Duration, stopped: bool) -> String {
    let minutes = usize::try_from(ago.as_secs() / 60).unwrap_or(usize::MAX);
    let hours = minutes / 60;
    let ago = match (hours / 24, hours, minutes) {
        (0, 0, 0) => "just now".to_owned(),
        (0, 0, minutes) => format!("{} ago", counted(minutes, "minute")),
        (0, hours, _) => format!("{} ago", counted(hours, "hour")),
        (days, ..) => format!("{} ago", counted(days, "day")),
    };
    if stopped {
        format!("Check stopped before every file, {ago}")
    } else {
        format!("Files checked {ago}")
    }
}

/// The window title: the last command's error while there is one, else the format for the track
/// loaded and the name of the app, else the name alone.
pub(crate) fn window_title(format: &Format, state: &PlaybackState, error: Option<&str>) -> String {
    if let Some(error) = error {
        return error_title(error);
    }
    let track = track_text(format, state);
    if track.is_empty() {
        "aeri".to_owned()
    } else {
        format!("{track} — aeri")
    }
}

/// What `status` says of the tracks whose files may have moved.
pub(crate) fn may_have_moved(tracks: usize) -> String {
    match tracks {
        1 => "1 track may have moved".to_owned(),
        tracks => format!("{tracks} tracks may have moved"),
    }
}

pub(crate) fn moved_title(tracks: usize) -> String {
    match tracks {
        1 => "Reconnect 1 moved track".to_owned(),
        tracks => format!("Reconnect {tracks} moved tracks"),
    }
}

pub(crate) fn reconnect_label(tracks: usize) -> String {
    match tracks {
        1 => "Reconnect 1 track".to_owned(),
        tracks => format!("Reconnect {tracks} tracks"),
    }
}

/// What is said when not every accepted match was still one.
pub(crate) fn left_behind(left: usize, asked: usize) -> String {
    format!("{left} of {asked} tracks were not reconnected: the files have changed since")
}

/// What a scan says it will measure.
pub(crate) fn to_be_measured(tracks: usize, albums: usize) -> String {
    if tracks == 0 {
        return NOTHING_TO_MEASURE.to_owned();
    }
    let tracks = counted(tracks, "track");
    match albums {
        0 => format!("{tracks} will be measured"),
        albums => format!("{tracks} and {} will be measured", counted(albums, "album")),
    }
}

const NOTHING_TO_MEASURE: &str = "Nothing needs measuring";

pub(crate) fn counted(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        count => format!("{count} {noun}s"),
    }
}

/// How many failed files, and how many albums, `status` names, so that its tooltip fits a window.
const NAMED: usize = 5;

/// The first [`NAMED`] of `names`, and how many more there are.
fn first_named(names: impl ExactSizeIterator<Item = String>) -> String {
    let more = names.len().saturating_sub(NAMED);
    let list = names.take(NAMED).collect::<Vec<_>>().join(", ");
    match more {
        0 => list,
        more => format!("{list} and {more} more"),
    }
}

/// What `status` says of a scan that has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scanned {
    /// One line, counting what failed and naming the first of it.
    pub(crate) summary: String,
    /// The first failed files with why, and the first albums left without values, one to a
    /// line, each list ending with how many more there are.
    pub(crate) detail: Option<String>,
}

impl Scanned {
    pub(crate) fn nothing_to_measure() -> Self {
        Self {
            summary: NOTHING_TO_MEASURE.to_owned(),
            detail: None,
        }
    }

    /// What to say of `report`, whose changes are none when `unchanged`.
    pub(crate) fn of(report: &ReplayGainReport, unchanged: bool) -> Self {
        let mut summary = if unchanged && report.measured() > 0 {
            "Nothing would change".to_owned()
        } else {
            format!("Measured {}", counted(report.measured(), "track"))
        };
        if report.stopped() {
            summary = format!("Scan stopped. {summary}");
        }
        let mut detail = Vec::new();
        let failed = report.failed();
        if !failed.is_empty() {
            let names = failed.iter().map(|file| {
                let name = file.path.file_name().unwrap_or(file.path.as_os_str());
                one_line(&name.to_string_lossy())
            });
            summary = format!("{summary}; {} failed: {}", failed.len(), first_named(names));
            detail.extend(failed.iter().take(NAMED).map(|file| {
                let why = format!("{}: {}", file.path.display(), chain(&file.error));
                one_line(&why)
            }));
            if let Some(more @ 1..) = failed.len().checked_sub(NAMED) {
                detail.push(format!("and {} failed", counted(more, "more file")));
            }
        }
        let albums = report.albums_without_values();
        if !albums.is_empty() {
            let titles = albums.iter().map(|album| one_line(&album.title));
            summary = format!("{summary}; no album values: {}", first_named(titles));
            detail.extend(albums.iter().take(NAMED).map(without_album_values));
            if let Some(more @ 1..) = albums.len().checked_sub(NAMED) {
                detail.push(format!(
                    "and {} without values",
                    counted(more, "more album")
                ));
            }
        }
        Self {
            summary,
            detail: (!detail.is_empty()).then(|| detail.join("\n")),
        }
    }
}

fn without_album_values(album: &Album) -> String {
    let by = match &album.by {
        AlbumBy::Artist(artist) => artist.to_string(),
        AlbumBy::Folder(folder) => folder.display().to_string(),
        _ => String::new(),
    };
    one_line(&format!("No album values: {} ({by})", album.title))
}

#[cfg(test)]
mod tests;
