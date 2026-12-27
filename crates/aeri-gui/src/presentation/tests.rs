use aeri_core::{PlaybackState, Transport};
use aeri_script::{Fallbacks, Format};

use super::{
    DEFAULT_TITLE, loaded_track, may_have_moved, moved_title, reconnect_label, state_word,
    status_text, track_text, window_title,
};
use crate::testing::playing;

fn format(source: &str) -> Format {
    Format::parse(source, &Fallbacks::default()).expect("a format")
}

#[test]
fn nothing_is_loaded_when_stopped() {
    assert!(loaded_track(&PlaybackState::Stopped).is_none());
    assert!(loaded_track(&playing(1, 60)).is_some());
    assert_eq!(state_word(&PlaybackState::Stopped), "Stopped");
    assert_eq!(state_word(&playing(1, 60)), "Playing");
}

#[test]
fn a_paused_track_says_paused_and_a_buffering_one_says_buffering() {
    let with = |transport| match playing(1, 60) {
        PlaybackState::Active {
            track,
            position,
            output,
            ..
        } => PlaybackState::Active {
            track,
            transport,
            position,
            output,
        },
        _ => unreachable!("playing is active"),
    };

    assert_eq!(state_word(&with(Transport::Paused)), "Paused");
    assert_eq!(state_word(&with(Transport::Buffering)), "Buffering");
}

#[test]
fn the_format_is_rendered_for_the_loaded_track_only() {
    assert_eq!(
        track_text(&format("{filename}"), &PlaybackState::Stopped),
        ""
    );
    assert_eq!(
        track_text(&format("{filename}"), &playing(1, 60)),
        "playing"
    );
}

#[test]
fn the_status_names_what_the_engine_is_doing_and_the_track() {
    let status = format("{filename} | {length}");

    assert_eq!(status_text(&status, &PlaybackState::Stopped), "Stopped");
    assert_eq!(
        status_text(&status, &playing(1, 125)),
        "Playing  playing | 2:05"
    );
}

#[test]
fn a_track_with_nothing_to_show_leaves_the_word_alone() {
    let status = format("{title}");

    assert_eq!(status_text(&status, &playing(1, 60)), "Playing");
}

#[test]
fn the_title_is_the_track_then_the_app_and_just_the_app_when_stopped() {
    let title = format("{filename}");

    assert_eq!(window_title(&title, &PlaybackState::Stopped, None), "aeri");
    assert_eq!(
        window_title(&title, &playing(1, 60), None),
        "playing — aeri"
    );
}

#[test]
fn an_error_takes_the_title_until_the_next_command_succeeds() {
    let title = format("{filename}");

    assert_eq!(
        window_title(&title, &playing(1, 60), Some("no such file")),
        "aeri: no such file"
    );
}

#[test]
fn the_default_title_format_parses() {
    assert!(Format::parse(DEFAULT_TITLE, &Fallbacks::default()).is_ok());
}

#[test]
fn moved_tracks_are_counted_in_the_singular_and_the_plural() {
    assert_eq!(may_have_moved(1), "1 track may have moved");
    assert_eq!(may_have_moved(2), "2 tracks may have moved");
    assert_eq!(moved_title(1), "Reconnect 1 moved track");
    assert_eq!(moved_title(2), "Reconnect 2 moved tracks");
    assert_eq!(reconnect_label(1), "Reconnect 1 track");
    assert_eq!(reconnect_label(0), "Reconnect 0 tracks");
}

#[test]
fn a_check_says_how_long_ago_it_was_and_whether_it_was_stopped() {
    for (seconds, said) in [
        (59, "Files checked just now"),
        (60, "Files checked 1 minute ago"),
        (59 * 60, "Files checked 59 minutes ago"),
        (2 * 3600, "Files checked 2 hours ago"),
        (25 * 3600, "Files checked 1 day ago"),
    ] {
        assert_eq!(
            super::files_checked(std::time::Duration::from_secs(seconds), false),
            said
        );
    }
    assert_eq!(
        super::files_checked(std::time::Duration::ZERO, true),
        "Check stopped before every file, just now"
    );
}
