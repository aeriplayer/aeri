//! Drops carried out by a real player over files on disk.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aeri_core::PlaybackState;
use gpui_kit::{AppContext as _, TestAppContext};

use super::Onto;
use crate::commands::{Command, Commands, carry_out};
use crate::testing::{Library, block_on, drop_files_at, redraw, rig};
use crate::widget::Widget as _;
use crate::widgets::tabs::PlaylistTabs;

const FIXTURE: &str = "cover-embedded.flac";

fn library() -> Library {
    Library::new(&[
        ("a.flac", FIXTURE),
        ("b.flac", FIXTURE),
        ("Album/2.flac", FIXTURE),
        ("Album/1.flac", FIXTURE),
    ])
}

fn write(library: &Library, name: &str, text: &str) -> PathBuf {
    let path = library.path(name);
    fs_err::write(&path, text).expect("written");
    path
}

/// Each playlist's name and the files it holds.
fn playlists(library: &Library) -> Vec<(String, Vec<PathBuf>)> {
    library
        .player
        .subscribe()
        .borrow()
        .playlists
        .iter()
        .map(|list| {
            let files = list
                .entries()
                .iter()
                .filter_map(|entry| entry.track.source.file().map(std::path::Path::to_path_buf))
                .collect();
            (list.name().to_owned(), files)
        })
        .collect()
}

fn files(library: &Library, names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(|name| library.path(name)).collect()
}

#[test]
fn each_folder_and_playlist_file_makes_a_playlist_and_the_loose_files_one() {
    let library = library();
    let list = write(&library, "mix.m3u8", "b.flac\n");
    let paths = vec![
        library.path("a.flac"),
        library.path("Album"),
        list,
        library.path("b.flac"),
    ];

    block_on(carry_out(
        &library.player,
        Command::AddFiles {
            paths,
            onto: Onto::NewPlaylists,
        },
    ))
    .expect("all of it is added");

    assert_eq!(
        playlists(&library),
        [
            (
                "New playlist".to_owned(),
                files(&library, &["a.flac", "b.flac"])
            ),
            (
                "Album".to_owned(),
                files(&library, &["Album/1.flac", "Album/2.flac"])
            ),
            ("mix".to_owned(), files(&library, &["b.flac"])),
        ]
    );
}

#[test]
fn what_is_dropped_on_a_row_goes_before_it_in_the_order_dropped() {
    let library = library();
    library.hold(&["a.flac", "b.flac"]);
    let held = Arc::clone(&library.player.subscribe().borrow().playlists[0]);
    let (playlist, second) = (held.id(), held.entries()[1].id);

    block_on(carry_out(
        &library.player,
        Command::AddFiles {
            paths: vec![library.path("Album"), library.path("a.flac")],
            onto: Onto::Playlist {
                playlist,
                before: Some(second),
            },
        },
    ))
    .expect("all of it is added");

    let expected = ["a.flac", "Album/1.flac", "Album/2.flac", "a.flac", "b.flac"];
    assert_eq!(
        playlists(&library),
        [("mine".to_owned(), files(&library, &expected))]
    );
}

#[test]
fn a_drop_of_nothing_that_can_be_played_makes_no_loose_playlist() {
    let library = library();
    let text = write(&library, "notes.txt", "words");

    let failed = block_on(carry_out(
        &library.player,
        Command::AddFiles {
            paths: vec![text],
            onto: Onto::NewPlaylists,
        },
    ))
    .expect_err("it is left out");

    assert_eq!(playlists(&library), []);
    assert!(failed.to_string().contains("notes.txt"), "{failed}");
}

#[gpui_kit::test]
fn a_file_that_is_left_out_is_named_and_the_rest_are_added(app: &mut TestAppContext) {
    // The answers come from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    let library = library();
    library.hold(&["a.flac"]);
    let text = write(&library, "notes.txt", "words");
    let list = write(&library, "web.m3u", "https://example.com/a.mp3\nb.flac\n");
    let (added, missing) = (library.path("b.flac"), library.path("gone.flac"));
    let state = library.player.subscribe();
    let mut rig = rig(app, state.borrow().clone(), PlaybackState::Stopped);
    rig.models.commands =
        app.update(|_| Commands::to(library.player, rig.models.error.clone(), rig.made.clone()));
    let models = &rig.models;
    let (_, cx) = app.add_window_view(|window, cx| PlaylistTabs::new((), models, window, cx));
    redraw(cx);
    let said = Rc::new(Cell::new(false));
    let saying = Rc::clone(&said);
    cx.update(|_, cx| {
        cx.observe(&models.error, move |_, _| saying.set(true))
            .detach();
    });
    let tab = cx.debug_bounds("tab-0").expect("drawn").center();

    drop_files_at(cx, tab, vec![text, missing, list, added]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !said.get() {
        assert!(Instant::now() < deadline, "the drop never ended");
        cx.run_until_parked();
        std::thread::yield_now();
    }

    assert_eq!(state.borrow().playlists[0].len(), 3);
    let error = cx
        .read_entity(&models.error, |error, _| error.clone())
        .expect("something was left out");
    for named in ["notes.txt", "gone.flac", "web.m3u", "example.com"] {
        assert!(error.contains(named), "{named} in {error}");
    }
}
