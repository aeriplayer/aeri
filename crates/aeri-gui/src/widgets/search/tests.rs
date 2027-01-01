use aeri_core::Source;
use aeri_player::{Player, PlaylistId};
use aeri_script::Fallbacks;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

use super::Search;
use crate::commands::{Command, carry_out};
use crate::models::Viewed;
use crate::testing::{Library, Rig, block_on, browse_rig, click, click_before_parking, redraw};
use crate::widget::Widget as _;

fn harness(app: &mut TestAppContext) -> (Rig, Entity<Search>, &mut VisualTestContext) {
    let rig = browse_rig(app);
    let models = rig.models.clone();
    let (view, cx) = app.add_window_view(|window, cx| Search::new((), &models, window, cx));
    redraw(cx);
    (rig, view, cx)
}

fn type_text(cx: &mut VisualTestContext, view: &Entity<Search>, text: &str) {
    let input = cx.read_entity(view, |view, _| view.input.clone());
    cx.update(|window, app| {
        input.update(app, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    });
    cx.simulate_input(text);
}

fn chosen(cx: &VisualTestContext, rig: &Rig) -> usize {
    cx.read_entity(&rig.browse, |browse, _| {
        browse.chosen().map_or(0, |tracks| tracks.len())
    })
}

#[gpui_kit::test]
fn typing_a_query_chooses_what_it_matches(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);

    type_text(cx, &view, "title:love");

    assert_eq!(chosen(cx, &rig), 2);
    assert!(cx.read_entity(&view, |view, _| view.failure.is_none()));
}

#[gpui_kit::test]
fn a_query_that_does_not_parse_changes_nothing_and_says_where(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "title:love");

    view.update(cx, |view, cx| view.typed("title:\"love", cx));
    cx.run_until_parked();

    assert_eq!(
        chosen(cx, &rig),
        2,
        "the last query that parsed still holds"
    );
    cx.read_entity(&view, |view, _| {
        let failure = view.failure.as_ref().expect("it says what is wrong");
        assert!(failure.bad.starts_with('"'), "{:?}", failure.bad);
        assert!(!failure.message.is_empty());
    });
}

#[gpui_kit::test]
fn a_query_that_parses_again_clears_the_failure(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);
    view.update(cx, |view, cx| view.typed("title:\"love", cx));

    view.update(cx, |view, cx| view.typed("title:love", cx));

    assert!(cx.read_entity(&view, |view, _| view.failure.is_none()));
}

#[gpui_kit::test]
fn an_empty_box_is_no_search(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "love");
    assert_eq!(chosen(cx, &rig), 2);

    type_text(cx, &view, "   ");

    assert_eq!(chosen(cx, &rig), 0);
}

/// Presses the button that saves what is typed.
fn save(cx: &mut VisualTestContext) {
    redraw(cx);
    let at = cx
        .debug_bounds("save-autoplaylist")
        .expect("the button is drawn")
        .center();
    click(cx, at);
    cx.run_until_parked();
}

/// The query of the one autoplaylist asked for.
fn saved(rig: &Rig) -> String {
    let sent = rig.sent();
    let [Command::CreateAutoplaylist { query, .. }] = sent.as_slice() else {
        panic!("one autoplaylist, got {sent:?}");
    };
    query.source().to_owned()
}

#[gpui_kit::test]
fn saving_keeps_the_text_and_adds_the_order_shown(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "genre:pop");

    save(cx);

    assert_eq!(
        saved(&rig),
        "genre:pop sort:albumartist sort:album sort:discnumber sort:tracknumber"
    );
}

#[gpui_kit::test]
fn saving_a_query_that_orders_itself_keeps_it_as_typed(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "genre:pop sort:-title");

    save(cx);

    assert_eq!(saved(&rig), "genre:pop sort:-title");
}

#[gpui_kit::test]
fn saving_a_query_that_does_not_parse_says_why_and_makes_nothing(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    type_text(cx, &view, "title:(");

    save(cx);

    assert_eq!(rig.sent(), []);
    assert!(cx.read_entity(&view, |view, _| view.failure.is_some()));
}

#[gpui_kit::test]
fn there_is_nothing_to_save_while_nothing_is_typed(app: &mut TestAppContext) {
    let (rig, _, cx) = harness(app);

    save(cx);

    assert_eq!(rig.sent(), []);
}

#[gpui_kit::test]
fn a_playlist_saved_while_the_search_is_running_stays_on_screen(app: &mut TestAppContext) {
    let (rig, view, cx) = harness(app);
    let button = cx
        .debug_bounds("save-autoplaylist")
        .expect("the button is drawn")
        .center();
    let made = rig.session.read_with(cx, |state, _| state.active);
    let input = cx.read_entity(&view, |view, _| view.input.clone());

    cx.update(|window, app| {
        input.update(app, |input, cx| input.set_value("love", window, cx));
        view.update(app, |view, cx| view.typed("love", cx));
        click_before_parking(window, app, button);
        assert!(rig.browse.read(app).chosen().is_none(), "still searching");
        // The player answers before the search ends.
        rig.made.update(app, |it, cx| {
            *it = made;
            cx.notify();
        });
    });
    cx.run_until_parked();

    assert!(saved(&rig).starts_with("love sort:"));
    assert_eq!(chosen(cx, &rig), 2);
    assert_eq!(
        cx.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::Playlist(made)
    );
}

/// The files of the playlist `id`, in its order.
fn held(player: &Player, id: PlaylistId) -> Vec<Source> {
    let state = player.subscribe().borrow().clone();
    let playlist = state
        .playlists
        .iter()
        .find(|playlist| playlist.id() == id)
        .expect("made");
    playlist
        .entries()
        .iter()
        .map(|entry| entry.track.source.clone())
        .collect()
}

#[gpui_kit::test]
fn the_playlist_saved_has_the_tracks_and_the_order_the_search_showed(app: &mut TestAppContext) {
    let fixture = "cover-embedded.flac";
    let library = Library::new(&[
        ("a.flac", fixture),
        ("b.flac", fixture),
        ("c.flac", fixture),
    ]);
    for (name, album, genre) in [
        ("a.flac", "Second", "Pop"),
        ("b.flac", "First", "Rock"),
        ("c.flac", "First", "Pop"),
    ] {
        let changes = library.edit(&[name], &[("ALBUM", album), ("GENRE", genre)]);
        library.apply(&changes);
    }
    let (rig, view, cx) = harness(app);
    let snapshot = library.player.library().borrow().clone();
    rig.library.update(cx, |library, cx| {
        *library = snapshot;
        cx.notify();
    });
    type_text(cx, &view, "genre:pop");
    let shown: Vec<Source> = cx.read_entity(&rig.browse, |browse, _| {
        let chosen = browse.chosen().expect("searched");
        chosen.iter().map(|track| track.source.clone()).collect()
    });

    save(cx);
    let command = rig.sent().pop().expect("sent");
    let made = block_on(carry_out(&library.player, command))
        .expect("carried out")
        .expect("a playlist");

    assert_eq!(shown.len(), 2);
    assert_eq!(held(&library.player, made), shown);
}

#[test]
fn search_takes_no_settings() {
    let table: toml::Table = "size = 1".parse().expect("TOML");

    assert!(Search::settings(&table, &Fallbacks::default()).is_err());
}

#[gpui_kit::test]
fn the_box_and_what_is_wrong_with_the_query_have_roles_and_names(app: &mut TestAppContext) {
    let (_, view, cx) = harness(app);
    view.update(cx, |view, cx| view.typed("title:\"love", cx));
    redraw(cx);

    let tree = crate::testing::tree(cx);

    assert_eq!(
        crate::testing::names(&tree, "TextInput"),
        ["Search the library"]
    );
    assert_eq!(
        crate::testing::names(&tree, "Alert"),
        ["Search error at `\"`: a string is never closed"]
    );
}
