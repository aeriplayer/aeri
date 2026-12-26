//! The text the status bar and the window title show.

use std::sync::Arc;

use aeri_core::{Job, JobKind, PlaybackState, Track, Transport};
use aeri_script::Format;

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

/// What a running job is doing, and how far along it is once it knows how far it has to go.
pub(crate) fn job_text(job: &Job) -> String {
    let what = match &job.kind {
        JobKind::Scan { root } => format!("Scanning {}", root.display()),
        JobKind::Check { .. } => "Checking tags".to_owned(),
        JobKind::Write { .. } => "Writing tags".to_owned(),
        JobKind::ReplayGain => "Measuring loudness".to_owned(),
        _ => "Working".to_owned(),
    };
    match job.total {
        Some(total) => format!("{what}: {} of {total}", job.done),
        None => what,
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

#[cfg(test)]
mod tests;
