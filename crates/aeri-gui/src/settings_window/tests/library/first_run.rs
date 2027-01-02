//! The offer to add a folder, in the library tree and the playlist view over a real player.

use std::path::Path;

use aeri_script::Fallbacks;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, WindowOptions, div,
};

use super::{Aeri, Held, Music, answer};
use crate::testing::{Rooted, button, click_id, names, opened, redraw, tap, tree};
use crate::widget::Widget;
use crate::widgets::library_tree::LibraryTree;
use crate::widgets::playlist::PlaylistView;

/// The two views side by side, as the default layout has them.
struct Views {
    tree: Entity<LibraryTree>,
    playlist: Entity<PlaylistView>,
}

impl Render for Views {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .child(div().w_1_3().h_full().child(self.tree.clone()))
            .child(div().w_2_3().h_full().child(self.playlist.clone()))
    }
}

fn settings<W: Widget>() -> W::Settings {
    let table = W::DEFAULTS.parse().expect("TOML");
    W::settings(&table, &Fallbacks::default()).expect("they read")
}

impl<'a> Aeri<'a> {
    fn open_views(&self) -> &'a mut VisualTestContext {
        let models = self.models.clone();
        let window = opened(self.app, WindowOptions::default(), move |window, cx| {
            let tree =
                cx.new(|cx| LibraryTree::new(settings::<LibraryTree>(), &models, window, cx));
            let playlist =
                cx.new(|cx| PlaylistView::new(settings::<PlaylistView>(), &models, window, cx));
            let views = cx.new(|_| Views { tree, playlist });
            cx.new(|cx| Rooted::new(views.into(), window, cx))
        });
        let cx = VisualTestContext::from_window(window, self.app).into_mut();
        cx.update(|window, _| window.activate_window());
        redraw(cx);
        cx
    }
}

/// A folder with one track that has an artist and an album, so that the tree has a node for it.
fn tagged_music() -> Music {
    let music = Music::new(&[]);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../aeri-library/tests/fixtures/flac-repeated-artist.flac");
    fs_err::copy(fixture, music.root.join("a.flac")).expect("copied");
    music
}

const TREE: &str = "tree-add-folder";
const PLAYLIST: &str = "playlist-add-folder";

/// Whether each view, the tree first, offers to add a folder.
fn offers(cx: &mut VisualTestContext) -> [bool; 2] {
    redraw(cx);
    [TREE, PLAYLIST].map(|id| button(cx, id).is_some())
}

fn rows(cx: &mut VisualTestContext) -> Vec<String> {
    redraw(cx);
    let tree = tree(cx);
    names(&tree, "TreeItem")
}

#[gpui_kit::test]
fn a_new_database_offers_a_folder_in_both_views(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let cx = aeri.open_views();

    assert_eq!(offers(cx), [true, true]);
    for id in [TREE, PLAYLIST] {
        assert_eq!(button(cx, id).as_deref(), Some("Add folder…"));
    }
}

#[gpui_kit::test]
fn adding_from_either_view_scans_the_folder_and_fills_the_tree(app: &TestAppContext) {
    for id in [TREE, PLAYLIST] {
        let aeri = Aeri::new(app);
        let music = tagged_music();
        let held = Held::new(&music.root);
        let cx = aeri.open_views();

        click_id(cx, id);
        answer(cx, &[&music.root]);

        // The offer goes as soon as there is a folder, before its files are read.
        aeri.until("the offer goes", || offers(cx) == [false, false]);
        assert_eq!(rows(cx), [""; 0]);
        held.release();
        aeri.until("the tree fills", || !rows(cx).is_empty());
        cx.update(|window, _| window.remove_window());
    }
}

#[gpui_kit::test]
fn each_offer_is_reached_and_pressed_by_keys(app: &TestAppContext) {
    // The tree's button is the first thing to take the focus, and the playlist view's is the
    // last but one, before its rows.
    for keys in [&["tab"][..], &["shift-tab", "shift-tab"]] {
        let aeri = Aeri::new(app);
        let music = tagged_music();
        let cx = aeri.open_views();

        for key in keys {
            tap(cx, key);
        }
        tap(cx, "enter");
        answer(cx, &[&music.root]);

        aeri.until_folders(&[(&music.root, 1)]);
        cx.update(|window, _| window.remove_window());
    }
}

#[gpui_kit::test]
fn removing_the_last_folder_offers_again_without_covering_a_playlist(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = tagged_music();
    let cx = aeri.open_views();
    click_id(cx, TREE);
    answer(cx, &[&music.root]);
    aeri.until("the tree fills", || !rows(cx).is_empty());
    // A playlist that holds the track keeps it in the library once its folder is removed.
    aeri.app.update(|cx| {
        aeri.models.commands.send(
            crate::commands::Command::SendToNewPlaylist {
                name: "kept".to_owned(),
                tracks: aeri.models.library.read(cx).tracks().into(),
                play: None,
            },
            cx,
        );
    });
    aeri.until("the playlist is made", || {
        aeri.app.update(|cx| {
            let state = aeri.models.session.read(cx);
            state.playlists.iter().any(|list| list.len() == 1)
        })
    });

    aeri.app.update(|cx| {
        aeri.models.folders.update(cx, |folders, cx| {
            folders.remove(music.root.clone(), cx);
        });
    });

    aeri.until("the tree offers again", || offers(cx)[0]);
    assert_eq!(offers(cx), [true, false]);
    assert_ne!(rows(cx), [""; 0], "the held track is still listed");
}

#[gpui_kit::test]
fn removing_the_last_folder_brings_the_offer_back_to_both_views(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = tagged_music();
    let cx = aeri.open_views();
    click_id(cx, PLAYLIST);
    answer(cx, &[&music.root]);
    aeri.until_folders(&[(&music.root, 1)]);

    aeri.app.update(|cx| {
        aeri.models.folders.update(cx, |folders, cx| {
            folders.remove(music.root.clone(), cx);
        });
    });

    aeri.until("both offer again", || offers(cx) == [true, true]);
}

#[gpui_kit::test]
fn a_folder_with_no_tracks_offers_nothing(app: &TestAppContext) {
    let aeri = Aeri::new(app);
    let music = Music::new(&[]);
    let cx = aeri.open_views();

    click_id(cx, TREE);
    answer(cx, &[&music.root]);

    aeri.until_folders(&[(&music.root, 0)]);
    assert_eq!(offers(cx), [false, false]);
}
