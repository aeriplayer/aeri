use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::{Source, Track};
use aeri_layout::path_query;
use aeri_player::Snapshot;
use aeri_script::{Fallbacks, Key, Query};
use gpui_kit::{AppContext as _, TestAppContext};

use super::Part;
use crate::models::Viewed;
use crate::testing::{browse_rig, catalog};

fn key(source: &str) -> Key {
    Key::parse(source, &Fallbacks::default()).expect("a key")
}

fn query(source: &str) -> Query {
    Query::parse(source, &Fallbacks::default()).expect("a query")
}

fn titles(tracks: &[Arc<Track>]) -> Vec<String> {
    tracks
        .iter()
        .map(|track| track.tags.title().unwrap_or_default().to_owned())
        .collect()
}

fn album(name: &str) -> Option<Query> {
    path_query(&[key("album")], &[name.into()])
}

#[gpui_kit::test]
fn nothing_is_chosen_until_a_part_chooses(app: &TestAppContext) {
    let rig = browse_rig(app);

    assert!(app.read_entity(&rig.browse, |browse, _| browse.chosen().is_none()));
    assert_eq!(
        app.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::default()
    );
}

#[gpui_kit::test]
fn a_part_chooses_the_tracks_it_matches_in_album_order_and_the_view_shows_them(
    app: &mut TestAppContext,
) {
    let rig = browse_rig(app);
    let cher = path_query(&[key("albumartist")], &["Cher".into()]);

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), cher, cx);
    });
    app.run_until_parked();

    let chosen = app.read_entity(&rig.browse, |browse, _| browse.chosen().cloned());
    assert_eq!(
        titles(&chosen.expect("chosen")),
        ["Believe", "Love", "Hate"]
    );
    assert_eq!(
        app.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::Selection
    );
}

#[gpui_kit::test]
fn an_album_of_several_discs_is_chosen_one_disc_after_the_other(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let tracks = [("2", "2"), ("1", "2"), ("2", "1"), ("1", "1")]
        .into_iter()
        .map(|(disc, number)| {
            let mut track = Track::new(Source::File(format!("/m/{disc}-{number}.flac").into()));
            track.tags = [
                ("ALBUM", "Both"),
                ("TITLE", &format!("{disc}-{number}")),
                ("DISCNUMBER", disc),
                ("TRACKNUMBER", number),
            ]
            .into_iter()
            .map(|(name, value)| (name.into(), Arc::from(value)))
            .collect();
            Arc::new(track)
        })
        .collect();
    rig.library.update(app, |library, cx| {
        *library = Arc::new(Snapshot::from_tracks(tracks));
        cx.notify();
    });

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Both"), cx);
    });
    app.run_until_parked();

    let chosen = app.read_entity(&rig.browse, |browse, _| browse.chosen().cloned());
    assert_eq!(
        titles(&chosen.expect("chosen")),
        ["1-1", "1-2", "2-1", "2-2"]
    );
}

#[gpui_kit::test]
fn choosing_nothing_again_returns_the_view_to_the_playlist(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(query("love")), cx);
    });
    app.run_until_parked();

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::search_part(), None, cx);
    });

    assert!(app.read_entity(&rig.browse, |browse, _| browse.chosen().is_none()));
    assert_eq!(
        app.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::default()
    );
}

#[gpui_kit::test]
fn a_view_the_user_moved_to_a_playlist_is_left_there(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(query("love")), cx);
    });
    app.run_until_parked();
    let elsewhere = Viewed::Playlist(rig.session.read_with(app, |state, _| state.active));
    rig.viewed.update(app, |viewed, _| *viewed = elsewhere);

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::search_part(), None, cx);
    });

    assert_eq!(app.read_entity(&rig.viewed, |viewed, _| *viewed), elsewhere);
}

#[gpui_kit::test]
fn a_late_search_leaves_a_playlist_opened_meanwhile(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(query("love")), cx);
    });
    let elsewhere = Viewed::Playlist(rig.session.read_with(app, |state, _| state.active));
    rig.viewed.update(app, |viewed, _| *viewed = elsewhere);

    app.run_until_parked();

    assert_eq!(app.read_entity(&rig.viewed, |viewed, _| *viewed), elsewhere);
    assert_eq!(chosen_len(app, &rig.browse), 2);
}

#[gpui_kit::test]
fn a_library_that_changes_under_a_late_search_leaves_the_playlist_too(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
    });
    let elsewhere = Viewed::Playlist(rig.session.read_with(app, |state, _| state.active));
    rig.viewed.update(app, |viewed, _| *viewed = elsewhere);

    keep(app, &rig.library, 1);
    app.run_until_parked();

    assert_eq!(app.read_entity(&rig.viewed, |viewed, _| *viewed), elsewhere);
    assert_eq!(chosen_len(app, &rig.browse), 1);
}

#[gpui_kit::test]
fn the_tree_a_filter_and_the_search_must_all_hold(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let filter = Part::Filter(rig.browse.entity_id());

    rig.browse.update(app, |browse, cx| {
        browse.set(
            crate::testing::tree_part(),
            path_query(&[key("albumartist")], &["Cher".into()]),
            cx,
        );
        browse.set(filter, Some(Query::equals(&key("genre"), "Pop")), cx);
        browse.set(crate::testing::search_part(), Some(query("title:love")), cx);
    });
    app.run_until_parked();

    let chosen = app.read_entity(&rig.browse, |browse, _| browse.chosen().cloned());
    assert_eq!(titles(&chosen.expect("chosen")), ["Love"]);
}

#[gpui_kit::test]
fn the_newest_answer_wins(app: &mut TestAppContext) {
    let rig = browse_rig(app);

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
        browse.set(crate::testing::tree_part(), album("Abandon"), cx);
    });
    app.run_until_parked();

    let chosen = app.read_entity(&rig.browse, |browse, _| browse.chosen().cloned());
    assert_eq!(titles(&chosen.expect("chosen")), ["Love"]);
    assert_eq!(chosen_len(app, &rig.browse), 1);
}

fn chosen_len(app: &TestAppContext, browse: &gpui_kit::Entity<super::Browse>) -> usize {
    app.read_entity(browse, |browse, _| {
        browse.chosen().map_or(0, |tracks| tracks.len())
    })
}

#[gpui_kit::test]
fn a_scope_leaves_out_the_part_asked_about(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let filter = Part::Filter(rig.browse.entity_id());
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
        browse.set(filter, Some(Query::equals(&key("genre"), "Rock")), cx);
    });

    let scope = |app: &TestAppContext, part| {
        app.read_entity(&rig.browse, |browse, _| browse.scope_without(part))
    };
    let tracks = catalog();

    let without_filter = scope(app, filter).query.expect("the tree is left");
    assert_eq!(
        tracks.iter().filter(|t| without_filter.matches(t)).count(),
        2
    );
    let without_both = scope(app, crate::testing::search_part())
        .query
        .expect("both are left");
    assert_eq!(tracks.iter().filter(|t| without_both.matches(t)).count(), 0);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), None, cx);
        browse.set(filter, None, cx);
    });
    assert!(scope(app, crate::testing::search_part()).query.is_none());
}

#[gpui_kit::test]
fn a_changed_library_chooses_again(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::search_part(), Some(query("title:love")), cx);
    });
    app.run_until_parked();
    assert_eq!(chosen_len(app, &rig.browse), 2);

    let mut more = catalog();
    more.truncate(2);
    rig.library.update(app, |library, cx| {
        *library = Arc::new(Snapshot::from_tracks(more));
        cx.notify();
    });
    app.run_until_parked();

    assert_eq!(chosen_len(app, &rig.browse), 1);
}

/// Publishes a library of the first `len` tracks of the catalog, without letting the search run.
fn keep(app: &mut TestAppContext, library: &gpui_kit::Entity<Arc<Snapshot>>, len: usize) {
    let mut tracks = catalog();
    tracks.truncate(len);
    library.update(app, |library, cx| {
        *library = Arc::new(Snapshot::from_tracks(tracks));
        cx.notify();
    });
}

#[gpui_kit::test]
fn a_changed_library_leaves_the_playlist_on_screen(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
    });
    app.run_until_parked();
    let playlist = Viewed::Playlist(rig.session.read_with(app, |state, _| state.active));
    rig.viewed.update(app, |viewed, _| *viewed = playlist);

    keep(app, &rig.library, 1);
    app.run_until_parked();

    assert_eq!(app.read_entity(&rig.viewed, |viewed, _| *viewed), playlist);
    assert_eq!(chosen_len(app, &rig.browse), 1);

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
    });
    app.run_until_parked();

    assert_eq!(
        app.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::Selection
    );
}

#[gpui_kit::test]
fn a_choice_is_shown_when_the_library_changes_while_it_is_being_found(app: &mut TestAppContext) {
    let rig = browse_rig(app);

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
    });
    keep(app, &rig.library, 1);
    app.run_until_parked();

    assert_eq!(chosen_len(app, &rig.browse), 1);
    assert_eq!(
        app.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::Selection
    );
}

#[gpui_kit::test]
fn chosen_files_are_the_selection_and_narrow_what_the_other_parts_choose(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let files: BTreeSet<PathBuf> = ["/m/Believe/2-Love.flac", "/m/Abandon/1-Love.flac"]
        .into_iter()
        .map(PathBuf::from)
        .collect();

    rig.browse.update(app, |browse, cx| {
        browse.choose_files(crate::testing::search_part(), Some(Arc::new(files)), cx);
    });
    app.run_until_parked();
    let chosen = app.read_entity(&rig.browse, |browse, _| browse.chosen().cloned());
    assert_eq!(titles(&chosen.expect("chosen")), ["Love", "Love"]);
    assert_eq!(
        app.read_entity(&rig.viewed, |viewed, _| *viewed),
        Viewed::Selection
    );

    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
    });
    app.run_until_parked();
    let chosen = app.read_entity(&rig.browse, |browse, _| browse.chosen().cloned());
    assert_eq!(titles(&chosen.expect("chosen")), ["Love"]);
}

#[gpui_kit::test]
fn every_search_box_shares_one_part_and_only_the_one_that_chose_takes_it_back(
    app: &mut TestAppContext,
) {
    let rig = browse_rig(app);
    let first = Part::Search(gpui_kit::EntityId::from(10));
    let second = Part::Search(gpui_kit::EntityId::from(11));
    rig.browse.update(app, |browse, cx| {
        browse.set(first, Some(query("nothing")), cx);
        browse.set(second, Some(query("love")), cx);
    });
    app.run_until_parked();
    assert_eq!(chosen_len(app, &rig.browse), 2);

    rig.browse.update(app, |browse, cx| {
        browse.forget(&[gpui_kit::EntityId::from(10)], cx);
    });
    app.run_until_parked();
    assert_eq!(chosen_len(app, &rig.browse), 2);

    rig.browse.update(app, |browse, cx| {
        browse.forget(&[gpui_kit::EntityId::from(11)], cx);
    });
    assert!(app.read_entity(&rig.browse, |browse, _| browse.chosen().is_none()));
}

#[gpui_kit::test]
fn what_is_left_after_a_view_goes_is_a_new_choice(app: &mut TestAppContext) {
    let rig = browse_rig(app);
    let filter = Part::Filter(gpui_kit::EntityId::from(10));
    rig.browse.update(app, |browse, cx| {
        browse.set(crate::testing::tree_part(), album("Believe"), cx);
        browse.set(filter, Some(Query::equals(&key("genre"), "Pop")), cx);
    });
    app.run_until_parked();
    let before = app.read_entity(&rig.browse, |browse, _| browse.choice());

    rig.browse.update(app, |browse, cx| {
        browse.forget(&[gpui_kit::EntityId::from(10)], cx);
    });
    app.run_until_parked();

    assert!(app.read_entity(&rig.browse, |browse, _| browse.choice()) > before);
}
