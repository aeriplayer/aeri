use std::collections::{HashMap, HashSet};

use aeri_core::{FieldName, Source, Tags};
use proptest::prelude::*;

use super::*;

fn track(title: &str) -> Arc<Track> {
    Arc::new(Track {
        tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from(title.to_owned()))]),
        ..Track::new(Source::File(format!("{title}.flac").into()))
    })
}

fn tracks(titles: &[&str]) -> Vec<Arc<Track>> {
    titles.iter().map(|title| track(title)).collect()
}

/// A sequence with one playlist holding `titles`, in the given order.
fn with(order: PlaybackOrder, titles: &[&str]) -> (Sequence, PlaylistId, Vec<EntryId>) {
    let mut sequence = Sequence::new(7);
    let list = sequence.create_playlist("list".to_owned());
    let ids = sequence
        .append(list, tracks(titles))
        .expect("the playlist exists");
    sequence.set_order(order);
    (sequence, list, ids)
}

fn at(list: PlaylistId, entry: EntryId) -> Item {
    Item::Entry(Position {
        playlist: list,
        entry,
    })
}

fn entry_of(item: &Item) -> EntryId {
    item.entry().expect("an entry").entry
}

fn title(sequence: &Sequence, item: Option<Item>) -> Option<String> {
    let position = item?.entry()?;
    sequence
        .playlist(position.playlist)?
        .get(position.entry)?
        .track
        .tags
        .title()
        .map(str::to_owned)
}

fn next(sequence: &Sequence) -> Option<Item> {
    sequence.peek_next().map(|next| next.item)
}

fn skip_next(sequence: &Sequence) -> Option<Item> {
    sequence.peek_skip_next().map(|next| next.item)
}

fn previous(sequence: &Sequence) -> Option<Item> {
    sequence.peek_previous().map(|previous| previous.item)
}

fn advanced(sequence: &mut Sequence) -> Option<Item> {
    sequence.advance().map(|next| next.item)
}

fn queued_items(sequence: &Sequence) -> Vec<Item> {
    sequence.queue().map(|place| place.item).collect()
}

/// Takes `item` as the player does when it is offered: from the front of the queue when it is
/// there, and else from the order.
fn take(sequence: &mut Sequence, item: Item) {
    let queued = sequence
        .queue()
        .next()
        .filter(|front| front.item == item)
        .map(|front| front.id);
    sequence.take(Upcoming { item, queued });
}

/// What `advance` yields `count` times, as titles.
fn play(sequence: &mut Sequence, count: usize) -> Vec<Option<String>> {
    (0..count)
        .map(|_| {
            let next = advanced(sequence);
            title(sequence, next)
        })
        .collect()
}

fn some(titles: &[&str]) -> Vec<Option<String>> {
    titles
        .iter()
        .map(|title| Some((*title).to_owned()))
        .collect()
}

fn ids_of(sequence: &Sequence, list: PlaylistId) -> Vec<EntryId> {
    sequence
        .playlist(list)
        .expect("the playlist exists")
        .entries()
        .iter()
        .map(|entry| entry.id)
        .collect()
}

fn check(sequence: &Sequence) {
    let mut lists = HashSet::new();
    let mut entries = HashSet::new();
    for list in &sequence.playlists {
        assert!(lists.insert(list.id()), "a playlist id repeats");
        for entry in list.entries() {
            assert!(entries.insert(entry.id), "an entry id repeats");
        }
    }
    let exists = |item: &Item| {
        item.entry().is_none_or(|position| {
            sequence
                .playlist(position.playlist)
                .is_some_and(|list| list.contains(position.entry))
        })
    };
    let active = sequence.active.and_then(|id| sequence.playlist(id));
    assert_eq!(sequence.active.is_some(), active.is_some());
    for place in &sequence.queue {
        assert!(exists(&place.item), "a queued entry is gone");
    }
    if let (Some(cursor), Some(active)) = (sequence.cursor, active) {
        assert!(
            active.contains(cursor),
            "the cursor is not in the active playlist"
        );
    }
    assert!(sequence.cursor.is_none() || active.is_some());
    match (&sequence.shuffle, active) {
        (Some(shuffle), Some(active)) if sequence.order == PlaybackOrder::Shuffle => {
            let mut expected: Vec<_> = active.entries().iter().map(|entry| entry.id).collect();
            expected.sort();
            let (pass, taken, following) = shuffle.parts();
            let sorted = |ids: &[EntryId]| {
                let mut ids = ids.to_vec();
                ids.sort();
                ids
            };
            assert_eq!(sorted(pass), expected, "the pass is not the playlist");
            assert_eq!(
                sorted(following),
                expected,
                "the next pass is not the playlist"
            );
            assert!(taken <= pass.len());
        }
        (None, _) if sequence.order != PlaybackOrder::Shuffle => {}
        (None, None) => {}
        _ => panic!("the shuffle state does not match the order"),
    }
    for next in [next(sequence), skip_next(sequence), previous(sequence)]
        .into_iter()
        .flatten()
    {
        assert!(exists(&next), "a query names an entry that is gone");
    }
    if sequence.stop_after_current {
        assert_eq!(next(sequence), None);
    } else if let Some(front) = sequence.queue.front() {
        assert_eq!(next(sequence).as_ref(), Some(&front.item));
    }
}

// ---- playlists and ids ----

#[test]
fn the_first_playlist_becomes_active_and_later_ones_do_not() {
    let mut sequence = Sequence::new(1);
    assert_eq!(sequence.active(), None);

    let first = sequence.create_playlist("one".to_owned());
    let second = sequence.create_playlist("two".to_owned());

    assert_eq!(sequence.active(), Some(first));
    assert_eq!(sequence.playlists().len(), 2);
    assert_ne!(first, second);
}

#[test]
fn append_returns_the_new_ids_in_order_and_keeps_the_same_track_twice() {
    let mut sequence = Sequence::new(1);
    let list = sequence.create_playlist("one".to_owned());
    let song = track("a");

    let ids = sequence
        .append(list, vec![Arc::clone(&song), Arc::clone(&song)])
        .expect("the playlist exists");

    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(ids_of(&sequence, list), ids);
}

#[test]
fn ids_are_never_reused_after_a_removal() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    sequence.remove(list, &ids).expect("they exist");

    let again = sequence
        .append(list, tracks(&["c"]))
        .expect("the playlist exists");

    assert!(!ids.contains(&again[0]));
}

#[test]
fn a_command_naming_an_unknown_playlist_is_an_error_not_a_panic() {
    let mut other = Sequence::new(1);
    let stranger = other.create_playlist("x".to_owned());
    let mut sequence = Sequence::new(1);

    assert_eq!(
        sequence.append(stranger, vec![]),
        Err(SequenceError::UnknownPlaylist(stranger))
    );
    assert_eq!(
        sequence.set_active(stranger),
        Err(SequenceError::UnknownPlaylist(stranger))
    );
    assert_eq!(
        sequence.clear(stranger),
        Err(SequenceError::UnknownPlaylist(stranger))
    );
    assert!(sequence.playlist(stranger).is_none());
}

#[test]
fn an_error_names_what_is_missing() {
    let mut other = Sequence::new(1);
    let list = other.create_playlist("x".to_owned());
    let entry = other.append(list, tracks(&["a"])).expect("exists")[0];

    assert_eq!(
        SequenceError::UnknownPlaylist(list).to_string(),
        "playlist 1 does not exist"
    );
    assert_eq!(
        SequenceError::UnknownEntry(entry).to_string(),
        "entry 1 is not in the playlist"
    );
}

#[test]
fn removing_an_unknown_entry_changes_nothing() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    let mut other = Sequence::new(1);
    let other_list = other.create_playlist("x".to_owned());
    let stranger = other
        .append(other_list, tracks(&["a", "b", "c", "d", "e"]))
        .expect("exists")[4];

    assert_eq!(
        sequence.remove(list, &[ids[0], stranger]),
        Err(SequenceError::UnknownEntry(stranger))
    );

    assert_eq!(ids_of(&sequence, list), ids);
}

#[test]
fn removing_the_same_entry_twice_in_one_call_removes_it_once() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);

    sequence.remove(list, &[ids[0], ids[0]]).expect("it exists");

    assert_eq!(ids_of(&sequence, list), [ids[1]]);
}

#[test]
fn clear_empties_the_playlist_and_the_queue_of_its_entries() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    sequence.enqueue(list, &[ids[1]], None).expect("exists");

    sequence.clear(list).expect("exists");

    assert!(sequence.playlist(list).expect("exists").is_empty());
    assert_eq!(sequence.queue().len(), 0);
    assert_eq!(next(&sequence), None);
}

#[test]
fn moving_an_entry_changes_what_follows_the_cursor() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[0]));

    sequence
        .move_before(list, ids[2], Some(ids[1]))
        .expect("both exist");

    assert_eq!(
        play(&mut sequence, 3),
        [Some("c".into()), Some("b".into()), None]
    );
}

#[test]
fn moving_with_an_unknown_id_is_an_error_and_changes_nothing() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    sequence.remove(list, &[ids[1]]).expect("exists");

    assert_eq!(
        sequence.move_before(list, ids[0], Some(ids[1])),
        Err(SequenceError::UnknownEntry(ids[1]))
    );
    assert_eq!(
        sequence.move_before(list, ids[1], None),
        Err(SequenceError::UnknownEntry(ids[1]))
    );
    assert_eq!(ids_of(&sequence, list), [ids[0]]);
}

#[test]
fn an_edit_does_not_change_a_snapshot_already_handed_out() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a"]);
    let snapshot = Arc::clone(sequence.playlist(list).expect("exists"));

    sequence.append(list, tracks(&["b"])).expect("exists");

    assert_eq!(snapshot.len(), 1);
    assert_eq!(sequence.playlist(list).expect("exists").len(), 2);
}

// ---- default order ----

#[test]
fn default_order_visits_each_entry_once_then_ends() {
    let (mut sequence, _, _) = with(PlaybackOrder::Default, &["a", "b", "c"]);

    assert_eq!(
        play(&mut sequence, 5),
        [
            Some("a".into()),
            Some("b".into()),
            Some("c".into()),
            None,
            None
        ]
    );
}

#[test]
fn nothing_plays_with_no_playlist_or_an_empty_one() {
    let mut sequence = Sequence::new(1);
    assert_eq!(advanced(&mut sequence), None);
    assert_eq!(previous(&sequence), None);

    sequence.create_playlist("empty".to_owned());

    assert_eq!(advanced(&mut sequence), None);
    assert_eq!(skip_next(&sequence), None);
}

#[test]
fn peeking_does_not_change_the_answer() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[0]));

    assert_eq!(next(&sequence), next(&sequence));
    assert_eq!(next(&sequence), Some(at(list, ids[1])));
    assert_eq!(skip_next(&sequence), Some(at(list, ids[1])));
    assert_eq!(sequence.current(), Some(at(list, ids[0])));
}

// ---- repeat ----

#[test]
fn repeat_track_plays_the_same_entry_until_the_user_skips() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatTrack, &["a", "b", "c"]);

    assert_eq!(play(&mut sequence, 3), some(&["a", "a", "a"]));
    assert_eq!(skip_next(&sequence), Some(at(list, ids[1])));
    take(&mut sequence, at(list, ids[1]));
    assert_eq!(play(&mut sequence, 2), some(&["b", "b"]));
}

#[test]
fn skipping_past_the_last_entry_under_repeat_track_finds_nothing() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatTrack, &["a", "b"]);
    take(&mut sequence, at(list, ids[1]));

    assert_eq!(skip_next(&sequence), None);
    assert_eq!(next(&sequence), Some(at(list, ids[1])));
}

#[test]
fn repeat_playlist_wraps_forwards_and_never_ends() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatPlaylist, &["a", "b", "c"]);

    assert_eq!(
        play(&mut sequence, 7),
        some(&["a", "b", "c", "a", "b", "c", "a"])
    );
    take(&mut sequence, at(list, ids[2]));
    assert_eq!(skip_next(&sequence), Some(at(list, ids[0])));
}

#[test]
fn repeat_playlist_with_one_entry_repeats_it() {
    let (mut sequence, _, _) = with(PlaybackOrder::RepeatPlaylist, &["only"]);

    assert_eq!(play(&mut sequence, 3), some(&["only", "only", "only"]));
}

// ---- the queue ----

#[test]
fn a_queued_entry_plays_before_the_order_and_the_order_then_resumes() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c", "d"]);
    take(&mut sequence, at(list, ids[0]));
    sequence.enqueue(list, &[ids[3]], None).expect("exists");
    sequence.enqueue(list, &[ids[2]], None).expect("exists");

    assert_eq!(play(&mut sequence, 4), some(&["d", "c", "b", "c"]));
}

#[test]
fn after_queued_tracks_repeat_track_repeats_the_entry_from_before_the_queue() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatTrack, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[1]));
    sequence.enqueue(list, &[ids[2]], None).expect("exists");

    assert_eq!(play(&mut sequence, 3), some(&["c", "b", "b"]));
}

#[test]
fn a_take_from_the_queue_removes_its_own_place_wherever_it_is() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    sequence
        .enqueue(list, &[ids[2], ids[1], ids[2]], None)
        .expect("exists");
    let queued: Vec<Queued> = sequence.queue().collect();

    sequence.take(Upcoming::from(queued[2].clone()));

    assert_eq!(sequence.queue().collect::<Vec<_>>(), queued[..2]);
    assert_eq!(sequence.cursor(), None);
}

#[test]
fn a_take_of_a_place_that_has_gone_plays_it_and_leaves_the_order_where_it_was() {
    let (mut sequence, _, _) = with(PlaybackOrder::Default, &["a", "b"]);
    sequence.enqueue_tracks(tracks(&["loose"]), None);
    let next = sequence.peek_next().expect("queued");
    sequence.take(next.clone());

    sequence.take(next.clone());

    assert_eq!(sequence.current(), Some(next.item));
    assert_eq!(sequence.cursor(), None);
}

#[test]
fn an_entry_can_be_queued_twice() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    sequence.enqueue(list, &[ids[1]], None).expect("exists");
    sequence.enqueue(list, &[ids[1]], None).expect("exists");

    assert_eq!(play(&mut sequence, 3), some(&["b", "b", "a"]));
}

#[test]
fn queuing_works_across_playlists_and_the_order_stays_in_the_active_one() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    let other = sequence.create_playlist("other".to_owned());
    let foreign = sequence.append(other, tracks(&["x"])).expect("exists")[0];
    take(&mut sequence, at(list, ids[0]));
    sequence.enqueue(other, &[foreign], None).expect("exists");

    assert_eq!(advanced(&mut sequence), Some(at(other, foreign)));
    assert_eq!(sequence.active(), Some(list));
    assert_eq!(play(&mut sequence, 1), some(&["b"]));
}

#[test]
fn removing_a_queued_entry_from_its_playlist_removes_it_from_the_queue() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    sequence.enqueue(list, &[ids[1]], None).expect("exists");
    sequence.enqueue(list, &[ids[2]], None).expect("exists");

    sequence.remove(list, &[ids[1]]).expect("exists");

    assert_eq!(queued_items(&sequence), [at(list, ids[2])]);
}

#[test]
fn queuing_an_unknown_entry_is_an_error() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a"]);
    sequence.remove(list, &ids).expect("exists");

    assert_eq!(
        sequence.enqueue(list, &[ids[0]], None),
        Err(SequenceError::UnknownEntry(ids[0]))
    );
    assert_eq!(sequence.queue().len(), 0);
}

#[test]
fn taking_an_entry_that_is_gone_is_ignored() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    take(&mut sequence, at(list, ids[0]));
    sequence.remove(list, &[ids[1]]).expect("exists");

    take(&mut sequence, at(list, ids[1]));

    assert_eq!(sequence.current(), Some(at(list, ids[0])));
    assert_eq!(next(&sequence), None);
}

// ---- stop after current ----

#[test]
fn stop_after_current_ends_the_natural_advance_and_then_clears() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    take(&mut sequence, at(list, ids[0]));
    sequence.set_stop_after_current(true);

    assert!(sequence.stop_after_current());
    assert_eq!(next(&sequence), None);
    assert_eq!(advanced(&mut sequence), None);
    assert!(!sequence.stop_after_current());
    assert_eq!(next(&sequence), Some(at(list, ids[1])));
}

#[test]
fn stop_after_current_beats_the_queue_but_not_a_skip() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    take(&mut sequence, at(list, ids[0]));
    sequence.enqueue(list, &[ids[1]], None).expect("exists");
    sequence.set_stop_after_current(true);

    assert_eq!(next(&sequence), None);
    assert_eq!(skip_next(&sequence), Some(at(list, ids[1])));
}

#[test]
fn stopped_clears_the_flag_and_nothing_else() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    take(&mut sequence, at(list, ids[0]));
    sequence.set_stop_after_current(true);

    sequence.stopped();

    assert!(!sequence.stop_after_current());
    assert_eq!(sequence.current(), Some(at(list, ids[0])));
}

// ---- previous ----

#[test]
fn previous_goes_to_the_entry_before_and_never_restarts_the_current_one() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[2]));

    assert_eq!(previous(&sequence), Some(at(list, ids[1])));
    take(&mut sequence, at(list, ids[1]));
    assert_eq!(previous(&sequence), Some(at(list, ids[0])));
    take(&mut sequence, at(list, ids[0]));
    assert_eq!(previous(&sequence), None);
}

#[test]
fn previous_under_repeat_track_still_goes_back_a_track() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatTrack, &["a", "b"]);
    take(&mut sequence, at(list, ids[1]));

    assert_eq!(previous(&sequence), Some(at(list, ids[0])));
    take(&mut sequence, at(list, ids[0]));
    assert_eq!(previous(&sequence), None);
}

#[test]
fn previous_under_repeat_playlist_wraps_to_the_last_entry() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatPlaylist, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[0]));

    assert_eq!(previous(&sequence), Some(at(list, ids[2])));
}

#[test]
fn previous_under_repeat_playlist_with_one_entry_finds_nothing() {
    let (mut sequence, list, ids) = with(PlaybackOrder::RepeatPlaylist, &["a"]);
    take(&mut sequence, at(list, ids[0]));

    assert_eq!(previous(&sequence), None);
}

#[test]
fn previous_from_a_queued_entry_goes_to_the_entry_it_interrupted() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[1]));
    sequence.enqueue(list, &[ids[2]], None).expect("exists");
    advanced(&mut sequence);

    assert_eq!(previous(&sequence), Some(at(list, ids[1])));
}

#[test]
fn previous_with_nothing_taken_finds_nothing() {
    let (sequence, _, _) = with(PlaybackOrder::Default, &["a", "b"]);

    assert_eq!(previous(&sequence), None);
}

// ---- removal and the cursor ----

#[test]
fn removing_the_entry_the_order_is_at_continues_with_its_successor() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c", "d"]);
    take(&mut sequence, at(list, ids[1]));

    sequence.remove(list, &[ids[1]]).expect("exists");

    assert_eq!(next(&sequence), Some(at(list, ids[2])));
    assert_eq!(previous(&sequence), Some(at(list, ids[0])));
}

#[test]
fn removing_the_first_entry_while_it_is_the_cursor_continues_with_the_new_first() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    take(&mut sequence, at(list, ids[0]));

    sequence.remove(list, &[ids[0]]).expect("exists");

    assert_eq!(next(&sequence), Some(at(list, ids[1])));
}

#[test]
fn removing_both_the_cursor_and_the_one_before_it_still_continues_with_the_successor() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c", "d"]);
    take(&mut sequence, at(list, ids[2]));

    sequence.remove(list, &[ids[2], ids[1]]).expect("exist");

    assert_eq!(next(&sequence), Some(at(list, ids[3])));
}

#[test]
fn removing_other_entries_leaves_the_cursor_alone() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    take(&mut sequence, at(list, ids[1]));

    sequence.remove(list, &[ids[0]]).expect("exists");

    assert_eq!(next(&sequence), Some(at(list, ids[2])));
}

#[test]
fn removing_from_a_playlist_that_is_not_active_leaves_the_cursor_alone() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    let other = sequence.create_playlist("other".to_owned());
    let foreign = sequence.append(other, tracks(&["x"])).expect("exists");
    take(&mut sequence, at(list, ids[0]));

    sequence.remove(other, &foreign).expect("exists");

    assert_eq!(next(&sequence), Some(at(list, ids[1])));
}

// ---- active playlist and jumping ----

#[test]
fn switching_the_active_playlist_starts_its_order_from_the_beginning() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    let other = sequence.create_playlist("other".to_owned());
    let foreign = sequence.append(other, tracks(&["x", "y"])).expect("exists");
    take(&mut sequence, at(list, ids[1]));

    sequence.set_active(other).expect("exists");

    assert_eq!(sequence.active(), Some(other));
    assert_eq!(next(&sequence), Some(at(other, foreign[0])));
    sequence.set_active(other).expect("exists again");
    assert_eq!(next(&sequence), Some(at(other, foreign[0])));
}

#[test]
fn taking_an_entry_from_another_playlist_makes_that_playlist_active() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a"]);
    let other = sequence.create_playlist("other".to_owned());
    let foreign = sequence.append(other, tracks(&["x", "y"])).expect("exists");
    assert_eq!(sequence.active(), Some(list));

    take(&mut sequence, at(other, foreign[0]));

    assert_eq!(sequence.active(), Some(other));
    assert_eq!(next(&sequence), Some(at(other, foreign[1])));
}

#[test]
fn jumping_plays_that_entry_and_the_order_continues_after_it() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);

    sequence.jump_to(at(list, ids[1])).expect("exists");

    assert_eq!(sequence.current(), Some(at(list, ids[1])));
    assert_eq!(next(&sequence), Some(at(list, ids[2])));
}

#[test]
fn jumping_to_the_front_of_the_queue_does_not_consume_it() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    sequence.enqueue(list, &[ids[0]], None).expect("exists");

    sequence.jump_to(at(list, ids[0])).expect("exists");

    assert_eq!(sequence.queue().len(), 1);
}

#[test]
fn jumping_to_something_that_is_not_there_is_an_error() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a"]);
    sequence.remove(list, &ids).expect("exists");

    assert_eq!(
        sequence.jump_to(at(list, ids[0])),
        Err(SequenceError::UnknownEntry(ids[0]))
    );
    assert_eq!(sequence.current(), None);
}

// ---- shuffle ----

fn shuffled(seed: u64, count: usize) -> (Sequence, PlaylistId, Vec<EntryId>) {
    let titles: Vec<String> = (0..count).map(|n| format!("t{n}")).collect();
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    let mut sequence = Sequence::new(seed);
    let list = sequence.create_playlist("list".to_owned());
    let ids = sequence.append(list, tracks(&titles)).expect("exists");
    sequence.set_order(PlaybackOrder::Shuffle);
    (sequence, list, ids)
}

fn take_entries(sequence: &mut Sequence, count: usize) -> Vec<EntryId> {
    (0..count)
        .map(|_| entry_of(&advanced(sequence).expect("shuffle never ends")))
        .collect()
}

#[test]
fn a_shuffle_pass_visits_every_entry_exactly_once_and_then_another_pass_begins() {
    let (mut sequence, _, ids) = shuffled(3, 9);

    let first = take_entries(&mut sequence, 9);
    let second = take_entries(&mut sequence, 9);

    for pass in [&first, &second] {
        let mut sorted = pass.clone();
        sorted.sort();
        let mut expected = ids.clone();
        expected.sort();
        assert_eq!(sorted, expected);
    }
}

#[test]
fn a_pass_given_back_plays_every_entry() {
    for seed in 0..50 {
        let (mut sequence, list, ids) = shuffled(seed, 4);
        take_entries(&mut sequence, 4);
        let place = sequence.cursor();
        sequence.enqueue(list, &[ids[0]], None).expect("exists");
        advanced(&mut sequence);
        let unheard = advanced(&mut sequence).and_then(|item| item.entry());
        sequence.return_to(place, unheard.as_slice());
        sequence.jump_to(Item::Track(track("q"))).expect("plays");

        let next: HashSet<_> = take_entries(&mut sequence, 4).into_iter().collect();

        assert_eq!(next.len(), 4, "seed {seed}");
        check(&sequence);
    }
}

/// Takes the whole of a pass and `ahead` entries beyond it, then gives those back, with `edit`
/// made in between. Returns what the next pass was to be.
fn given_back(
    seed: u64,
    ahead: usize,
    edit: impl FnOnce(&mut Sequence, PlaylistId, &[EntryId]),
) -> (Sequence, Vec<EntryId>, Vec<EntryId>) {
    let (mut sequence, list, _) = shuffled(seed, 5);
    let played = take_entries(&mut sequence, 5);
    let place = sequence.cursor();
    let unheard: Vec<Position> = (0..ahead)
        .map(|_| advanced(&mut sequence).and_then(|item| item.entry()))
        .map(|position| position.expect("shuffle never ends"))
        .collect();
    let next = unheard.iter().map(|position| position.entry).collect();
    edit(&mut sequence, list, &played);
    sequence.return_to(place, &unheard);
    check(&sequence);
    (sequence, played, next)
}

#[test]
fn entries_given_back_are_next_again_in_the_order_they_were_taken() {
    for seed in 0..20 {
        let (mut sequence, played, next) = given_back(seed, 3, |_, _, _| {});
        let list = sequence.active().expect("active");
        sequence.jump_to(at(list, played[4])).expect("exists");

        assert_eq!(
            previous(&sequence),
            Some(at(list, played[3])),
            "seed {seed}"
        );
        assert_eq!(take_entries(&mut sequence, 3), next, "seed {seed}");
    }
}

#[test]
fn an_entry_added_before_a_pass_is_given_back_is_still_to_play_in_the_earlier_one() {
    for seed in 0..20 {
        let mut added = None;
        let (mut sequence, _, next) = given_back(seed, 1, |sequence, list, _| {
            added = sequence
                .append(list, tracks(&["new"]))
                .expect("exists")
                .pop();
        });

        assert_eq!(
            take_entries(&mut sequence, 2),
            [added.expect("added"), next[0]],
            "seed {seed}"
        );
    }
}

#[test]
fn a_removed_entry_taken_ahead_does_not_keep_the_earlier_ones_taken() {
    for seed in 0..20 {
        let mut removed = None;
        let (mut sequence, _, next) = given_back(seed, 2, |sequence, list, _| {
            let second = sequence.shuffle.as_ref().expect("shuffles").last_taken();
            sequence.remove(list, second.as_slice()).expect("exists");
            removed = second;
        });

        assert_eq!(removed, Some(next[1]), "seed {seed}");
        assert_eq!(take_entries(&mut sequence, 1), [next[0]], "seed {seed}");
    }
}

#[test]
fn the_same_seed_gives_the_same_shuffle_and_another_seed_a_different_one() {
    let order = |seed| {
        let (mut sequence, _, _) = shuffled(seed, 12);
        take_entries(&mut sequence, 12)
    };

    assert_eq!(order(5), order(5));
    assert_ne!(order(5), order(6));
}

#[test]
fn a_new_pass_never_starts_with_the_entry_the_last_one_ended_on() {
    for seed in 0..40 {
        let (mut sequence, _, _) = shuffled(seed, 3);
        let played = take_entries(&mut sequence, 30);

        for pair in played.windows(2) {
            assert_ne!(pair[0], pair[1], "seed {seed}");
        }
    }
}

#[test]
fn a_shuffle_of_one_entry_repeats_it() {
    let (mut sequence, _, ids) = shuffled(1, 1);

    assert_eq!(take_entries(&mut sequence, 3), [ids[0], ids[0], ids[0]]);
}

#[test]
fn shuffling_counts_the_entry_playing_as_already_played() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c", "d", "e"]);
    take(&mut sequence, at(list, ids[2]));

    sequence.set_order(PlaybackOrder::Shuffle);

    let rest = take_entries(&mut sequence, 4);
    assert!(!rest.contains(&ids[2]));
    assert_eq!(rest.iter().collect::<HashSet<_>>().len(), 4);
    check(&sequence);
}

#[test]
fn an_entry_added_mid_pass_plays_in_this_pass_and_in_the_next() {
    for seed in 0..20 {
        let (mut sequence, list, _) = shuffled(seed, 6);
        take_entries(&mut sequence, 2);
        let added = sequence.append(list, tracks(&["new"])).expect("exists")[0];

        let rest = take_entries(&mut sequence, 5);
        let next_pass = take_entries(&mut sequence, 7);

        assert!(rest.contains(&added), "seed {seed}");
        assert_eq!(rest.iter().collect::<HashSet<_>>().len(), 5);
        assert!(next_pass.contains(&added), "seed {seed}");
        check(&sequence);
    }
}

#[test]
fn an_entry_removed_mid_pass_is_not_played_in_this_pass_or_the_next() {
    for seed in 0..20 {
        let (mut sequence, list, ids) = shuffled(seed, 6);
        let played = take_entries(&mut sequence, 2);
        let victim = *ids
            .iter()
            .find(|id| !played.contains(id))
            .expect("some left");

        sequence.remove(list, &[victim]).expect("exists");

        let rest = take_entries(&mut sequence, 4);
        let next_pass = take_entries(&mut sequence, 5);
        assert!(!rest.contains(&victim) && !next_pass.contains(&victim));
        check(&sequence);
    }
}

#[test]
fn removing_a_played_entry_mid_pass_keeps_the_pass_in_step() {
    let (mut sequence, list, _) = shuffled(2, 6);
    let played = take_entries(&mut sequence, 3);

    sequence.remove(list, &[played[0]]).expect("exists");

    let rest = take_entries(&mut sequence, 3);
    let mut all = played[1..].to_vec();
    all.extend(&rest);
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), 5);
    check(&sequence);
}

#[test]
fn removing_the_next_unplayed_entry_under_shuffle_does_not_skip_the_one_after_it() {
    for seed in 0..20 {
        let (mut sequence, list, _) = shuffled(seed, 6);
        take_entries(&mut sequence, 2);
        let (pass, taken, _) = sequence
            .shuffle
            .as_ref()
            .map(Shuffle::parts)
            .expect("shuffle");
        let (gone, after) = (pass[taken], pass[taken + 1]);

        sequence.remove(list, &[gone]).expect("exists");

        assert_eq!(next(&sequence), Some(at(list, after)), "seed {seed}");
    }
}

#[test]
fn removing_the_entry_playing_under_shuffle_moves_the_cursor_back_within_the_pass() {
    let (mut sequence, list, _) = shuffled(4, 6);
    let played = take_entries(&mut sequence, 3);

    sequence.remove(list, &[played[2]]).expect("exists");

    assert_eq!(sequence.cursor, Some(played[1]));
    check(&sequence);
}

#[test]
fn previous_in_shuffle_goes_back_within_the_pass_and_stops_at_its_start() {
    let (mut sequence, list, _) = shuffled(9, 6);
    let played = take_entries(&mut sequence, 3);

    assert_eq!(previous(&sequence), Some(at(list, played[1])));
    take(&mut sequence, at(list, played[1]));
    assert_eq!(previous(&sequence), Some(at(list, played[0])));
    take(&mut sequence, at(list, played[0]));
    assert_eq!(previous(&sequence), None);
    check(&sequence);
}

#[test]
fn going_back_in_shuffle_and_then_forward_replays_the_pass_in_order() {
    let (mut sequence, list, _) = shuffled(11, 6);
    let played = take_entries(&mut sequence, 3);
    take(&mut sequence, at(list, played[1]));

    assert_eq!(next(&sequence), Some(at(list, played[2])));
}

#[test]
fn jumping_to_any_entry_under_shuffle_makes_it_the_last_taken() {
    let (mut sequence, list, ids) = shuffled(5, 6);
    take_entries(&mut sequence, 4);

    sequence.jump_to(at(list, ids[3])).expect("exists");

    assert_eq!(sequence.cursor, Some(ids[3]));
    assert_eq!(
        sequence.shuffle.as_ref().and_then(Shuffle::last_taken),
        Some(ids[3])
    );
    check(&sequence);
}

#[test]
fn jumping_to_an_unplayed_entry_under_shuffle_keeps_the_others_in_order() {
    let (mut sequence, list, _) = shuffled(8, 6);
    take_entries(&mut sequence, 1);
    let upcoming = sequence
        .shuffle
        .as_ref()
        .map(|s| s.parts().0[1..].to_vec())
        .expect("shuffle");

    sequence.jump_to(at(list, upcoming[2])).expect("exists");

    let rest = take_entries(&mut sequence, 4);
    let expected: Vec<_> = upcoming
        .iter()
        .copied()
        .filter(|id| *id != upcoming[2])
        .collect();
    assert_eq!(rest, expected);
}

#[test]
fn leaving_shuffle_drops_its_state_and_the_default_order_resumes_from_the_cursor() {
    let (mut sequence, list, ids) = shuffled(2, 4);
    sequence.jump_to(at(list, ids[1])).expect("exists");

    sequence.set_order(PlaybackOrder::Default);

    assert!(sequence.shuffle.is_none());
    assert_eq!(next(&sequence), Some(at(list, ids[2])));
    check(&sequence);
}

#[test]
fn switching_the_active_playlist_under_shuffle_shuffles_the_new_one() {
    let (mut sequence, _, _) = shuffled(2, 4);
    let other = sequence.create_playlist("other".to_owned());
    let foreign = sequence
        .append(other, tracks(&["x", "y", "z"]))
        .expect("exists");

    sequence.set_active(other).expect("exists");

    let pass = take_entries(&mut sequence, 3);
    assert_eq!(
        pass.iter().collect::<HashSet<_>>(),
        foreign.iter().collect::<HashSet<_>>()
    );
    check(&sequence);
}

#[test]
fn creating_the_first_playlist_under_shuffle_starts_an_empty_shuffle() {
    let mut sequence = Sequence::new(1);
    sequence.set_order(PlaybackOrder::Shuffle);
    let list = sequence.create_playlist("list".to_owned());

    assert_eq!(next(&sequence), None);
    let ids = sequence.append(list, tracks(&["a", "b"])).expect("exists");
    assert_eq!(take_entries(&mut sequence, 2).len(), 2);
    assert_eq!(ids.len(), 2);
    check(&sequence);
}

#[test]
fn setting_the_same_order_again_changes_nothing() {
    let (mut sequence, _, _) = shuffled(3, 5);
    let before = take_entries(&mut sequence, 2);
    let upcoming = next(&sequence);

    sequence.set_order(PlaybackOrder::Shuffle);

    assert_eq!(next(&sequence), upcoming);
    assert_eq!(before.len(), 2);
}

#[test]
fn the_default_order_is_default() {
    assert_eq!(PlaybackOrder::default(), PlaybackOrder::Default);
}

// ---- properties ----

#[derive(Debug, Clone)]
enum Op {
    Create,
    Append {
        list: usize,
        count: usize,
    },
    Insert {
        list: usize,
        before: usize,
        count: usize,
    },
    Remove {
        list: usize,
        picks: Vec<usize>,
    },
    Clear {
        list: usize,
    },
    Move {
        list: usize,
        entry: usize,
        before: Option<usize>,
    },
    SetActive(usize),
    Enqueue {
        list: usize,
        entry: usize,
    },
    SetOrder(usize),
    Stop(bool),
    Advance,
    Jump {
        list: usize,
        entry: usize,
    },
    Previous,
    SkipNext,
    /// Takes these places out of the queue.
    Unqueue(Vec<usize>),
    /// Takes one place, as playing it now does.
    PlayQueued(usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => Just(Op::Create),
        6 => (any::<usize>(), 1_usize..4).prop_map(|(list, count)| Op::Append { list, count }),
        4 => (any::<usize>(), any::<usize>(), 1_usize..4)
            .prop_map(|(list, before, count)| Op::Insert { list, before, count }),
        3 => (any::<usize>(), prop::collection::vec(any::<usize>(), 1..3))
            .prop_map(|(list, picks)| Op::Remove { list, picks }),
        1 => any::<usize>().prop_map(|list| Op::Clear { list }),
        2 => (any::<usize>(), any::<usize>(), prop::option::of(any::<usize>()))
            .prop_map(|(list, entry, before)| Op::Move { list, entry, before }),
        2 => any::<usize>().prop_map(Op::SetActive),
        3 => (any::<usize>(), any::<usize>()).prop_map(|(list, entry)| Op::Enqueue { list, entry }),
        3 => (0_usize..4).prop_map(Op::SetOrder),
        1 => any::<bool>().prop_map(Op::Stop),
        8 => Just(Op::Advance),
        2 => (any::<usize>(), any::<usize>()).prop_map(|(list, entry)| Op::Jump { list, entry }),
        2 => Just(Op::Previous),
        2 => Just(Op::SkipNext),
        2 => prop::collection::vec(any::<usize>(), 1..3).prop_map(Op::Unqueue),
        2 => any::<usize>().prop_map(Op::PlayQueued),
    ]
}

fn pick_list(sequence: &Sequence, index: usize) -> Option<PlaylistId> {
    let lists = sequence.playlists();
    (!lists.is_empty()).then(|| lists[index % lists.len()].id())
}

fn pick_entry(sequence: &Sequence, list: PlaylistId, index: usize) -> Option<EntryId> {
    let entries = sequence.playlist(list)?.entries();
    (!entries.is_empty()).then(|| entries[index % entries.len()].id)
}

fn insert(sequence: &mut Sequence, list: usize, before: usize, count: usize) {
    if let Some(list) = pick_list(sequence, list) {
        let before = pick_entry(sequence, list, before);
        let titles = vec!["t"; count];
        sequence
            .insert_before(list, before, tracks(&titles))
            .expect("exists");
    }
}

/// Removes some places, and checks that exactly they have gone and nothing else moved.
fn unqueue(sequence: &mut Sequence, picks: &[usize]) {
    let mut queued: Vec<Queued> = sequence.queue().collect();
    if queued.is_empty() {
        return;
    }
    let gone: HashSet<QueueId> = picks
        .iter()
        .map(|pick| queued[pick % queued.len()].id)
        .collect();
    let (cursor, current) = (sequence.cursor(), sequence.current());

    sequence.remove_queued(&gone);

    queued.retain(|place| !gone.contains(&place.id));
    assert_eq!(sequence.queue().collect::<Vec<_>>(), queued);
    assert_eq!((sequence.cursor(), sequence.current()), (cursor, current));
}

/// Plays a queued place, and checks that the others stay and the order does too.
fn play_queued(sequence: &mut Sequence, pick: usize) {
    let mut queued: Vec<Queued> = sequence.queue().collect();
    if queued.is_empty() {
        return;
    }
    let played = queued.remove(pick % queued.len());
    let cursor = sequence.cursor();

    sequence.take(Upcoming::from(played.clone()));

    assert_eq!(sequence.queue().collect::<Vec<_>>(), queued);
    assert_eq!(sequence.cursor(), cursor);
    assert_eq!(sequence.current(), Some(played.item));
}

fn apply(sequence: &mut Sequence, op: &Op) {
    match op {
        Op::Create => {
            sequence.create_playlist("p".to_owned());
        }
        Op::Append { list, count } => {
            if let Some(list) = pick_list(sequence, *list) {
                let titles = vec!["t"; *count];
                sequence.append(list, tracks(&titles)).expect("exists");
            }
        }
        Op::Insert {
            list,
            before,
            count,
        } => insert(sequence, *list, *before, *count),
        Op::Remove { list, picks } => {
            if let Some(list) = pick_list(sequence, *list) {
                let ids: Vec<_> = picks
                    .iter()
                    .filter_map(|pick| pick_entry(sequence, list, *pick))
                    .collect();
                sequence.remove(list, &ids).expect("they exist");
            }
        }
        Op::Clear { list } => {
            if let Some(list) = pick_list(sequence, *list) {
                sequence.clear(list).expect("exists");
            }
        }
        Op::Move {
            list,
            entry,
            before,
        } => {
            if let Some(list) = pick_list(sequence, *list)
                && let Some(entry) = pick_entry(sequence, list, *entry)
            {
                let before = before.and_then(|before| pick_entry(sequence, list, before));
                sequence.move_before(list, entry, before).expect("exist");
            }
        }
        Op::SetActive(list) => {
            if let Some(list) = pick_list(sequence, *list) {
                sequence.set_active(list).expect("exists");
            }
        }
        Op::Enqueue { list, entry } => {
            if let Some(list) = pick_list(sequence, *list)
                && let Some(entry) = pick_entry(sequence, list, *entry)
            {
                sequence.enqueue(list, &[entry], None).expect("exists");
            }
        }
        Op::SetOrder(index) => sequence.set_order(
            [
                PlaybackOrder::Default,
                PlaybackOrder::RepeatTrack,
                PlaybackOrder::RepeatPlaylist,
                PlaybackOrder::Shuffle,
            ][*index % 4],
        ),
        Op::Stop(stop) => sequence.set_stop_after_current(*stop),
        Op::Unqueue(picks) => unqueue(sequence, picks),
        Op::PlayQueued(pick) => play_queued(sequence, *pick),
        Op::Advance => {
            let mut queued: Vec<Queued> = sequence.queue().collect();
            let cursor = sequence.cursor();
            let stopping = sequence.stop_after_current();
            let taken = sequence.advance();
            if !stopping && !queued.is_empty() {
                let front = Upcoming::from(queued.remove(0));
                assert_eq!(taken, Some(front), "a queued entry plays before any other");
                assert_eq!(sequence.queue().collect::<Vec<_>>(), queued);
                assert_eq!(sequence.cursor(), cursor, "the order stays where it was");
            }
            if stopping {
                assert_eq!(taken, None);
                assert!(!sequence.stop_after_current());
            }
        }
        Op::Jump { list, entry } => {
            if let Some(list) = pick_list(sequence, *list)
                && let Some(entry) = pick_entry(sequence, list, *entry)
            {
                sequence.jump_to(at(list, entry)).expect("exists");
                assert_eq!(sequence.current(), Some(at(list, entry)));
            }
        }
        Op::Previous => {
            if let Some(previous) = sequence.peek_previous() {
                sequence.take(previous);
            }
        }
        Op::SkipNext => {
            if let Some(next) = sequence.peek_skip_next() {
                sequence.take(next);
            }
        }
    }
}

/// A move of some places of the queue, each named by a pick among those queued.
#[derive(Debug, Clone)]
struct QueueMove {
    places: Vec<usize>,
    before: Target,
}

#[derive(Debug, Clone, Copy)]
enum Target {
    End,
    Place(usize),
    Gone,
}

fn queue_move() -> impl Strategy<Value = QueueMove> {
    let before = prop_oneof![
        1 => Just(Target::End),
        4 => any::<usize>().prop_map(Target::Place),
        1 => Just(Target::Gone),
    ];
    (prop::collection::vec(any::<usize>(), 0..4), before)
        .prop_map(|(places, before)| QueueMove { places, before })
}

/// The moved places end up side by side, in the order they had, where `before` was: after
/// everything that stays and was ahead of it.
fn moved_in_model(
    model: &[Queued],
    moving: &HashSet<QueueId>,
    before: Option<QueueId>,
) -> Vec<Queued> {
    let (block, mut staying): (Vec<Queued>, Vec<Queued>) = model
        .iter()
        .cloned()
        .partition(|place| moving.contains(&place.id));
    let at = before.map_or(staying.len(), |before| {
        let Some(at) = model.iter().position(|place| place.id == before) else {
            return 0;
        };
        model[..at]
            .iter()
            .filter(|place| !moving.contains(&place.id))
            .count()
    });
    staying.splice(at..at, block);
    staying
}

proptest! {
    #[test]
    fn moving_places_of_the_queue_matches_a_plain_list(
        queued in prop::collection::vec(0_usize..2, 1..7),
        moves in prop::collection::vec(queue_move(), 1..12),
    ) {
        let mut sequence = Sequence::new(1);
        // Equal tracks, told apart only by their places.
        let equal = tracks(&["a", "b"]);
        sequence.enqueue_tracks(queued.iter().map(|&at| Arc::clone(&equal[at])).collect(), None);
        sequence.enqueue_tracks(vec![Arc::clone(&equal[0])], None);
        let gone = sequence.queue().last().expect("one was queued").id;
        sequence.remove_queued(&HashSet::from([gone]));
        let mut model: Vec<Queued> = sequence.queue().collect();

        for QueueMove { places, before } in moves {
            let pick = |at: usize| model[at % model.len()].id;
            let moving: HashSet<QueueId> = places.into_iter().map(pick).collect();
            let before = match before {
                Target::End => None,
                Target::Place(at) => Some(pick(at)),
                Target::Gone => Some(gone),
            };
            let mut named = moving.clone();
            named.insert(gone);

            sequence.move_queued(&named, before);

            model = moved_in_model(&model, &moving, before);
            prop_assert_eq!(sequence.queue().collect::<Vec<_>>(), model.clone());
        }
    }
}

/// One edit of a playlist, as the model of a plain list sees it.
#[derive(Debug, Clone)]
enum ListEdit {
    /// Before the entry at this index of all ever added, which may since have gone.
    Insert(Option<usize>, usize),
    Remove(usize),
}

fn list_edit() -> impl Strategy<Value = ListEdit> {
    prop_oneof![
        3 => (prop::option::of(any::<usize>()), 0_usize..4)
            .prop_map(|(before, count)| ListEdit::Insert(before, count)),
        1 => any::<usize>().prop_map(ListEdit::Remove),
    ]
}

/// Where a place kept at `entry` ends up, following what was removed as the player does.
fn moved_back(removed: &[(EntryId, Option<EntryId>)], entry: EntryId) -> Option<EntryId> {
    removed.iter().try_fold(
        entry,
        |place, &(gone, before)| {
            if place == gone { before } else { Some(place) }
        },
    )
}

proptest! {
    #[test]
    fn removing_entries_together_is_removing_each_in_turn(
        seed in any::<u64>(),
        order in 0_usize..4,
        ops in prop::collection::vec(op(), 0..80),
        list in any::<usize>(),
        picks in prop::collection::vec(any::<usize>(), 0..12),
    ) {
        let played = || {
            let mut sequence = Sequence::new(seed);
            let list = sequence.create_playlist("p".to_owned());
            sequence.append(list, tracks(&["t"; 6])).expect("exists");
            apply(&mut sequence, &Op::SetOrder(order));
            for op in &ops {
                apply(&mut sequence, op);
            }
            sequence.take_removed();
            sequence
        };
        let (mut together, mut in_turn) = (played(), played());
        let Some(list) = pick_list(&together, list) else {
            return Ok(());
        };
        let entries = ids_of(&together, list);
        let gone: Vec<EntryId> = picks
            .iter()
            .filter_map(|&pick| pick_entry(&together, list, pick))
            .collect();

        together.remove(list, &gone).expect("they exist");
        let mut seen = HashSet::new();
        for &entry in gone.iter().filter(|&&entry| seen.insert(entry)) {
            in_turn.remove(list, &[entry]).expect("it exists");
        }

        check(&together);
        prop_assert_eq!(ids_of(&together, list), ids_of(&in_turn, list));
        prop_assert_eq!(&together.queue, &in_turn.queue);
        prop_assert_eq!(&together.current, &in_turn.current);
        prop_assert_eq!(together.cursor, in_turn.cursor);
        // Every pass, and how far into this one playback is.
        prop_assert_eq!(format!("{:?}", together.shuffle), format!("{:?}", in_turn.shuffle));
        let (together, in_turn) = (together.take_removed(), in_turn.take_removed());
        for entry in entries {
            prop_assert_eq!(moved_back(&together, entry), moved_back(&in_turn, entry));
        }
    }
}

proptest! {
    #[test]
    fn inserting_puts_entries_before_one_that_is_there_and_else_at_the_end(
        edits in prop::collection::vec(list_edit(), 0..40),
    ) {
        let (mut sequence, list, _) = with(PlaybackOrder::Default, &[]);
        let mut model: Vec<EntryId> = Vec::new();
        let mut ever: Vec<EntryId> = Vec::new();
        for edit in edits {
            match edit {
                ListEdit::Insert(before, count) => {
                    let before = before
                        .filter(|_| !ever.is_empty())
                        .map(|pick| ever[pick % ever.len()]);
                    let at = before
                        .and_then(|before| model.iter().position(|id| *id == before))
                        .unwrap_or(model.len());
                    let added = sequence
                        .insert_before(list, before, tracks(&vec!["t"; count]))
                        .expect("exists");
                    prop_assert_eq!(added.len(), count);
                    model.splice(at..at, added.iter().copied());
                    ever.extend(added);
                }
                ListEdit::Remove(pick) => {
                    if !model.is_empty() {
                        let gone = model.remove(pick % model.len());
                        sequence.remove(list, &[gone]).expect("it is there");
                    }
                }
            }
            let entries: Vec<EntryId> = sequence
                .playlist(list)
                .expect("exists")
                .entries()
                .iter()
                .map(|entry| entry.id)
                .collect();
            prop_assert_eq!(&entries, &model);
            check(&sequence);
        }
    }

    #[test]
    fn the_invariants_hold_after_every_edit_and_advance(
        seed in any::<u64>(),
        ops in prop::collection::vec(op(), 0..80),
    ) {
        let mut sequence = Sequence::new(seed);
        for op in &ops {
            apply(&mut sequence, op);
            check(&sequence);
        }
    }

    #[test]
    fn default_order_visits_each_entry_once_in_order_and_ends(count in 1_usize..40) {
        let titles = vec!["t"; count];
        let (mut sequence, list, ids) = with(PlaybackOrder::Default, &titles);

        let visited: Vec<_> = (0..count).map(|_| advanced(&mut sequence)).collect();

        let expected: Vec<_> = ids.iter().map(|id| Some(at(list, *id))).collect();
        prop_assert_eq!(visited, expected);
        prop_assert_eq!(advanced(&mut sequence), None);
        prop_assert_eq!(advanced(&mut sequence), None);
    }

    #[test]
    fn repeat_playlist_never_ends_on_a_non_empty_playlist(count in 1_usize..20, steps in 1_usize..100) {
        let titles = vec!["t"; count];
        let (mut sequence, _, ids) = with(PlaybackOrder::RepeatPlaylist, &titles);

        for step in 0..steps {
            let next = advanced(&mut sequence);
            prop_assert_eq!(next.as_ref().map(entry_of), Some(ids[step % count]));
        }
    }

    #[test]
    fn every_shuffle_pass_is_a_permutation_with_no_repeat_across_the_boundary(
        seed in any::<u64>(),
        count in 1_usize..25,
    ) {
        let (mut sequence, _, ids) = shuffled(seed, count);
        let mut sorted_ids = ids;
        sorted_ids.sort();

        let mut previous_last = None;
        for _ in 0..3 {
            let pass = take_entries(&mut sequence, count);
            let mut sorted = pass.clone();
            sorted.sort();
            prop_assert_eq!(&sorted, &sorted_ids);
            if count > 1 {
                prop_assert_ne!(previous_last, pass.first().copied());
            }
            previous_last = pass.last().copied();
        }
    }

    #[test]
    fn a_shuffle_pass_visits_each_entry_once_whatever_is_added_or_removed_mid_pass(
        seed in any::<u64>(),
        count in 2_usize..12,
        edits in prop::collection::vec((any::<bool>(), any::<usize>()), 0..30),
    ) {
        let (mut sequence, list, ids) = shuffled(seed, count);
        let mut unplayed: HashSet<EntryId> = ids.iter().copied().collect();

        for (add, pick) in edits {
            if unplayed.is_empty() {
                unplayed = ids_of(&sequence, list).into_iter().collect();
            }
            let next = entry_of(
                &sequence
                    .advance()
                    .expect("shuffle never ends on a non-empty playlist")
                    .item,
            );
            prop_assert!(unplayed.remove(&next), "played an entry that was not due in this pass");

            if add {
                let added = sequence.append(list, tracks(&["new"])).expect("exists")[0];
                unplayed.insert(added);
            } else if let Some(victim) = pick_entry(&sequence, list, pick)
                && sequence.playlist(list).expect("exists").len() > 1
            {
                unplayed.remove(&victim);
                sequence.remove(list, &[victim]).expect("exists");
            }
            check(&sequence);
        }
    }
}

// ---- from_parts ----

fn stored_list(id: u64, titles: &[&str], first_entry: u64) -> (Playlist, Vec<EntryId>) {
    let mut list = Playlist::new(
        PlaylistId::from_stored(id).expect("non-zero"),
        "stored".to_owned(),
    );
    let mut ids = Vec::new();
    for (offset, title) in titles.iter().enumerate() {
        let entry = EntryId::from_stored(first_entry + offset as u64).expect("non-zero");
        let at = list.len();
        list.insert(
            at,
            Entry {
                id: entry,
                track: track(title),
            },
        );
        ids.push(entry);
    }
    (list, ids)
}

#[test]
fn a_sequence_made_from_parts_carries_on_after_its_current_entry() {
    let (list, ids) = stored_list(3, &["a", "b", "c"], 10);
    let list_id = list.id();

    let sequence = Sequence::from_parts(
        1,
        Parts {
            playlists: vec![list],
            active: Some(list_id),
            current: Some(at(list_id, ids[1])),
            cursor: Some(ids[1]),
            ..Parts::default()
        },
    );

    assert_eq!(sequence.current(), Some(at(list_id, ids[1])));
    assert_eq!(next(&sequence), Some(at(list_id, ids[2])));
    assert_eq!(previous(&sequence), Some(at(list_id, ids[0])));
    check(&sequence);
}

#[test]
fn a_current_entry_in_a_playlist_that_is_not_active_leaves_the_order_at_the_start() {
    let (first, _) = stored_list(1, &["a", "b"], 1);
    let (second, second_ids) = stored_list(2, &["x", "y"], 5);
    let (first_id, second_id) = (first.id(), second.id());

    let sequence = Sequence::from_parts(
        1,
        Parts {
            playlists: vec![first, second],
            active: Some(first_id),
            current: Some(at(second_id, second_ids[0])),
            ..Parts::default()
        },
    );

    assert_eq!(title(&sequence, next(&sequence)).as_deref(), Some("a"));
}

#[test]
fn what_does_not_hold_together_is_dropped_and_ids_continue_above_the_highest() {
    let (list, ids) = stored_list(7, &["a", "b"], 40);
    let list_id = list.id();
    let stranger = at(PlaylistId::from_stored(99).expect("non-zero"), ids[0]);

    let mut sequence = Sequence::from_parts(
        1,
        Parts {
            playlists: vec![list],
            queue: vec![at(list_id, ids[1]), stranger.clone()],
            active: PlaylistId::from_stored(55),
            current: Some(stranger),
            ..Parts::default()
        },
    );

    assert_eq!(sequence.active(), Some(list_id));
    assert_eq!(sequence.current(), None);
    assert_eq!(queued_items(&sequence), [at(list_id, ids[1])]);
    assert_eq!(next(&sequence), Some(at(list_id, ids[1])));
    assert_eq!(sequence.create_playlist("new".to_owned()).get(), 8);
    let added = sequence.append(list_id, tracks(&["c"])).expect("exists");
    assert_eq!(added[0].get(), 42);
}

#[test]
fn a_sequence_made_from_parts_in_shuffle_order_has_a_pass_that_counts_the_current_entry_as_played()
{
    let (list, ids) = stored_list(1, &["a", "b", "c"], 1);
    let list_id = list.id();

    let mut sequence = Sequence::from_parts(
        5,
        Parts {
            playlists: vec![list],
            active: Some(list_id),
            order: PlaybackOrder::Shuffle,
            current: Some(at(list_id, ids[1])),
            ..Parts::default()
        },
    );

    let rest: Vec<_> = (0..2).filter_map(|_| advanced(&mut sequence)).collect();
    assert_eq!(rest.len(), 2);
    assert!(rest.iter().all(|item| entry_of(item) != ids[1]));
    check(&sequence);
}

fn files_of(sequence: &Sequence, list: PlaylistId) -> Vec<String> {
    sequence
        .playlist(list)
        .expect("the playlist exists")
        .entries()
        .iter()
        .map(|entry| entry.track.tags.title().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn a_refresh_keeps_the_ids_of_the_files_that_remain_and_removes_and_adds_the_rest() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);

    let change = sequence
        .refresh(list, tracks(&["c", "d", "a"]))
        .expect("the playlist exists");

    assert_eq!(files_of(&sequence, list), ["c", "d", "a"]);
    assert_eq!(change.removed, [ids[1]]);
    assert_eq!(change.tracks.len(), 1);
    let now: Vec<EntryId> = sequence
        .playlist(list)
        .expect("exists")
        .entries()
        .iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!([now[0], now[2]], [ids[2], ids[0]]);
    assert_eq!(change.added, [now[1]]);
    assert_eq!(change.order, Some(now));
}

#[test]
fn a_refresh_that_only_removes_and_appends_reports_no_new_order() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a", "b", "c"]);

    let change = sequence
        .refresh(list, tracks(&["a", "c", "d"]))
        .expect("the playlist exists");

    assert_eq!(change.order, None);
    assert_eq!(files_of(&sequence, list), ["a", "c", "d"]);
}

#[test]
fn a_refresh_that_changes_nothing_reports_nothing() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a", "b"]);

    let change = sequence
        .refresh(list, tracks(&["a", "b"]))
        .expect("the playlist exists");

    assert_eq!(change.removed.len(), 0);
    assert_eq!(change.added.len(), 0);
    assert_eq!(change.order, None);
}

#[test]
fn a_refresh_takes_the_newer_track_for_an_entry_it_keeps() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a"]);
    let newer = Arc::new(Track {
        tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from("renamed"))]),
        ..Track::new(Source::File("a.flac".into()))
    });

    sequence
        .refresh(list, vec![Arc::clone(&newer)])
        .expect("the playlist exists");

    let kept = &sequence.playlist(list).expect("exists").entries()[0].track;
    assert!(Arc::ptr_eq(kept, &newer));
}

#[test]
fn a_refresh_gives_a_file_listed_twice_one_entry() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a", "a"]);

    sequence
        .refresh(list, tracks(&["a"]))
        .expect("the playlist exists");

    assert_eq!(files_of(&sequence, list), ["a"]);
}

#[test]
fn a_refresh_of_a_playlist_that_does_not_exist_is_refused() {
    let elsewhere = Sequence::new(1).create_playlist("elsewhere".to_owned());

    assert_eq!(
        Sequence::new(2).refresh(elsewhere, Vec::new()).err(),
        Some(SequenceError::UnknownPlaylist(elsewhere))
    );
}

#[test]
fn a_refresh_that_removes_the_entry_the_order_is_at_lets_it_carry_on_with_the_next() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    assert_eq!(advanced(&mut sequence), Some(at(list, ids[0])));
    assert_eq!(advanced(&mut sequence), Some(at(list, ids[1])));

    sequence
        .refresh(list, tracks(&["a", "c"]))
        .expect("the playlist exists");

    assert_eq!(advanced(&mut sequence), Some(at(list, ids[2])));
}

proptest! {
    #[test]
    fn a_refresh_leaves_exactly_the_wanted_files_in_order_and_keeps_every_id_it_can(
        before in prop::collection::vec(0_u8..8, 0..12),
        wanted in prop::collection::vec(0_u8..8, 0..12),
    ) {
        let name = |n: &u8| format!("t{n}");
        let before_names: Vec<String> = before.iter().map(name).collect();
        let (mut sequence, list, ids) = with(
            PlaybackOrder::Default,
            &before_names.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let mut unique = Vec::new();
        for n in &wanted {
            if !unique.contains(n) {
                unique.push(*n);
            }
        }
        let wanted_names: Vec<String> = unique.iter().map(name).collect();

        let change = sequence
            .refresh(list, tracks(&wanted_names.iter().map(String::as_str).collect::<Vec<_>>()))
            .expect("the playlist exists");

        prop_assert_eq!(&files_of(&sequence, list), &wanted_names);
        let after: Vec<EntryId> = sequence
            .playlist(list)
            .expect("exists")
            .entries()
            .iter()
            .map(|entry| entry.id)
            .collect();
        for (position, file) in wanted_names.iter().enumerate() {
            if let Some(index) = before_names.iter().position(|old| old == file) {
                prop_assert_eq!(after[position], ids[index], "{} keeps its id", file);
            }
        }
        prop_assert_eq!(change.removed.len() + (after.len() - change.added.len()), before.len());
        check(&sequence);
    }
}

// ---- tabs: renaming, deleting and moving playlists ----

fn names(sequence: &Sequence) -> Vec<&str> {
    sequence
        .playlists()
        .iter()
        .map(|list| list.name())
        .collect()
}

#[test]
fn renaming_a_playlist_changes_only_its_name() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);

    sequence
        .rename_playlist(list, "renamed".to_owned())
        .expect("it exists");

    assert_eq!(names(&sequence), ["renamed"]);
    assert_eq!(ids_of(&sequence, list), ids);
    check(&sequence);
}

#[test]
fn deleting_the_active_playlist_clears_the_queue_of_its_entries_and_leaves_none_active() {
    for order in [PlaybackOrder::Default, PlaybackOrder::Shuffle] {
        let (mut sequence, list, ids) = with(order, &["a", "b", "c"]);
        let other = sequence.create_playlist("other".to_owned());
        let kept = sequence
            .append(other, tracks(&["x"]))
            .expect("it exists")
            .remove(0);
        sequence.enqueue(list, &[ids[1]], None).expect("it exists");
        sequence.enqueue(other, &[kept], None).expect("it exists");
        advanced(&mut sequence);

        sequence.delete_playlist(list).expect("it exists");

        assert_eq!(names(&sequence), ["other"], "{order:?}");
        assert_eq!(sequence.active(), None, "{order:?}");
        assert_eq!(queued_items(&sequence), [at(other, kept)]);
        check(&sequence);
    }
}

#[test]
fn deleting_another_playlist_leaves_the_active_one_and_its_place_in_it() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b", "c"]);
    let other = sequence.create_playlist("other".to_owned());
    advanced(&mut sequence);

    sequence.delete_playlist(other).expect("it exists");

    assert_eq!(sequence.active(), Some(list));
    assert_eq!(next(&sequence), Some(at(list, ids[1])));
    check(&sequence);
}

#[test]
fn the_current_entry_of_a_deleted_playlist_stays_current_and_nothing_follows_from_there() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a", "b"]);
    advanced(&mut sequence);

    sequence.delete_playlist(list).expect("it exists");

    assert_eq!(sequence.current(), Some(at(list, ids[0])));
    assert_eq!(next(&sequence), None);
    check(&sequence);
}

#[test]
fn moving_a_playlist_places_it_before_another_or_at_the_end() {
    let mut sequence = Sequence::new(7);
    let a = sequence.create_playlist("a".to_owned());
    let b = sequence.create_playlist("b".to_owned());
    let c = sequence.create_playlist("c".to_owned());

    sequence
        .move_playlist_before(c, Some(a))
        .expect("they exist");
    assert_eq!(names(&sequence), ["c", "a", "b"]);

    sequence.move_playlist_before(c, None).expect("it exists");
    assert_eq!(names(&sequence), ["a", "b", "c"]);

    sequence
        .move_playlist_before(a, Some(c))
        .expect("they exist");
    assert_eq!(names(&sequence), ["b", "a", "c"]);

    sequence
        .move_playlist_before(b, Some(b))
        .expect("they exist");
    assert_eq!(names(&sequence), ["b", "a", "c"]);
    check(&sequence);
}

#[test]
fn a_tab_edit_naming_an_unknown_playlist_is_an_error_and_changes_nothing() {
    let mut sequence = Sequence::new(7);
    let a = sequence.create_playlist("a".to_owned());
    sequence.delete_playlist(a).expect("it exists");
    let b = sequence.create_playlist("b".to_owned());

    assert_eq!(
        sequence.rename_playlist(a, "x".to_owned()),
        Err(SequenceError::UnknownPlaylist(a))
    );
    assert_eq!(
        sequence.delete_playlist(a),
        Err(SequenceError::UnknownPlaylist(a))
    );
    assert_eq!(
        sequence.move_playlist_before(b, Some(a)),
        Err(SequenceError::UnknownPlaylist(a))
    );
    assert_eq!(names(&sequence), ["b"]);
}

// ---- moving a selection and sorting ----

fn five() -> (Sequence, PlaylistId, Vec<EntryId>) {
    with(PlaybackOrder::Default, &["a", "b", "c", "d", "e"])
}

fn titles_of(sequence: &Sequence, list: PlaylistId) -> Vec<String> {
    sequence
        .playlist(list)
        .expect("the playlist exists")
        .entries()
        .iter()
        .filter_map(|entry| entry.track.tags.title().map(str::to_owned))
        .collect()
}

#[test]
fn a_selection_moves_together_in_its_own_order_to_just_before_the_target() {
    let (mut sequence, list, ids) = five();

    let order = sequence
        .move_entries_before(list, &[ids[4], ids[1]], Some(ids[3]))
        .expect("they exist");

    assert_eq!(titles_of(&sequence, list), ["a", "c", "b", "e", "d"]);
    assert_eq!(order, ids_of(&sequence, list));
    check(&sequence);
}

#[test]
fn a_selection_moved_to_none_goes_to_the_end() {
    let (mut sequence, list, ids) = five();

    sequence
        .move_entries_before(list, &[ids[0], ids[2]], None)
        .expect("they exist");

    assert_eq!(titles_of(&sequence, list), ["b", "d", "e", "a", "c"]);
}

#[test]
fn a_selection_dropped_among_itself_gathers_before_the_next_entry_that_stays() {
    let (mut sequence, list, ids) = five();

    sequence
        .move_entries_before(list, &[ids[1], ids[3]], Some(ids[3]))
        .expect("they exist");

    assert_eq!(titles_of(&sequence, list), ["a", "c", "b", "d", "e"]);
}

#[test]
fn a_selection_naming_something_gone_changes_nothing() {
    let (mut sequence, list, ids) = five();
    sequence.remove(list, &[ids[3]]).expect("it exists");

    assert_eq!(
        sequence.move_entries_before(list, &[ids[0], ids[3]], None),
        Err(SequenceError::UnknownEntry(ids[3]))
    );
    assert_eq!(
        sequence.move_entries_before(list, &[ids[0]], Some(ids[3])),
        Err(SequenceError::UnknownEntry(ids[3]))
    );
    assert_eq!(titles_of(&sequence, list), ["a", "b", "c", "e"]);
}

#[test]
fn a_move_names_the_first_unknown_entry_given_before_an_unknown_target() {
    let (mut sequence, list, ids) = five();
    sequence
        .remove(list, &[ids[1], ids[2], ids[3]])
        .expect("they exist");

    assert_eq!(
        sequence.move_entries_before(list, &[ids[0], ids[3], ids[1]], Some(ids[2])),
        Err(SequenceError::UnknownEntry(ids[3]))
    );
}

#[test]
fn moving_entries_other_than_the_current_one_leaves_what_follows_it_alone() {
    let (mut sequence, list, ids) = five();
    advanced(&mut sequence);
    advanced(&mut sequence);

    sequence
        .move_entries_before(list, &[ids[3]], None)
        .expect("it exists");

    assert_eq!(next(&sequence), Some(at(list, ids[2])));
    check(&sequence);
}

#[test]
fn a_sort_orders_the_playlist_stably_and_by_each_key_in_turn() {
    let mut sequence = Sequence::new(7);
    let list = sequence.create_playlist("list".to_owned());
    sequence
        .append(
            list,
            ["b", "a", "c", "a"]
                .iter()
                .enumerate()
                .map(|(n, title)| {
                    Arc::new(Track {
                        tags: Tags::from_iter([
                            (FieldName::from("TITLE"), Arc::<str>::from(*title)),
                            (FieldName::from("N"), Arc::<str>::from(n.to_string())),
                        ]),
                        ..Track::new(Source::File(format!("{n}.flac").into()))
                    })
                })
                .collect(),
        )
        .expect("it exists");
    let key = |name: &str| {
        aeri_script::Key::parse(name, &aeri_script::Fallbacks::default()).expect("a key")
    };
    let numbers = |sequence: &Sequence| -> Vec<String> {
        sequence
            .playlist(list)
            .expect("it exists")
            .entries()
            .iter()
            .filter_map(|entry| entry.track.tags.first("N").map(str::to_owned))
            .collect()
    };

    sequence
        .sort(
            list,
            &[SortKey::new(
                key("title"),
                aeri_script::Direction::Ascending,
            )],
        )
        .expect("it exists");
    assert_eq!(numbers(&sequence), ["1", "3", "0", "2"]);

    sequence
        .sort(
            list,
            &[
                SortKey::new(key("title"), aeri_script::Direction::Ascending),
                SortKey::new(key("n"), aeri_script::Direction::Descending),
            ],
        )
        .expect("it exists");
    assert_eq!(numbers(&sequence), ["3", "1", "0", "2"]);

    sequence.sort(list, &[]).expect("it exists");
    assert_eq!(
        numbers(&sequence),
        ["3", "1", "0", "2"],
        "no keys, no change"
    );
    check(&sequence);
}

#[test]
fn sorting_an_unknown_playlist_is_an_error() {
    let mut sequence = Sequence::new(7);
    let list = sequence.create_playlist("list".to_owned());
    sequence.delete_playlist(list).expect("it exists");

    assert_eq!(
        sequence.sort(list, &[]),
        Err(SequenceError::UnknownPlaylist(list))
    );
}

proptest! {
    #[test]
    fn moving_a_selection_keeps_every_entry_once_and_the_relative_orders(
        size in 0usize..12,
        picks in prop::collection::vec(0usize..12, 0..8),
        target in prop::option::of(0usize..12),
    ) {
        let current: Vec<EntryId> = {
            let mut ids = Ids::new();
            (0..size).map(|_| ids.next_entry()).collect()
        };
        let moving: HashSet<EntryId> = picks.iter().filter_map(|&p| current.get(p)).copied().collect();
        let before = target.and_then(|t| current.get(t)).copied();

        let order = order_after_move(&current, &moving, before);

        let mut sorted = order.clone();
        sorted.sort_unstable();
        let mut expected = current.clone();
        expected.sort_unstable();
        prop_assert_eq!(sorted, expected);
        let in_order = |wanted: bool| -> Vec<EntryId> {
            current.iter().copied().filter(|id| moving.contains(id) == wanted).collect()
        };
        let seen = |wanted: bool| -> Vec<EntryId> {
            order.iter().copied().filter(|id| moving.contains(id) == wanted).collect()
        };
        prop_assert_eq!(seen(true), in_order(true));
        prop_assert_eq!(seen(false), in_order(false));
        if !moving.is_empty() {
            let first = order.iter().position(|id| moving.contains(id)).expect("some move");
            prop_assert!(order[first..first + moving.len()].iter().all(|id| moving.contains(id)));
            if let Some(before) = before.filter(|b| !moving.contains(b)) {
                let at = order.iter().position(|id| *id == before).expect("it is there");
                prop_assert_eq!(at, first + moving.len());
            }
        }
    }
}

// ---- following the library ----

/// The track for `file`.flac, titled `title`.
fn titled(file: &str, title: &str) -> Arc<Track> {
    Arc::new(Track {
        source: Source::File(format!("{file}.flac").into()),
        ..(*track(title)).clone()
    })
}

/// A library that has `titles`, each a file and the title it has now.
fn library<'a>(titles: &'a [(&str, &str)]) -> impl Fn(&Path) -> Option<Arc<Track>> + 'a {
    move |path| {
        titles
            .iter()
            .find(|(file, _)| path == Path::new(&format!("{file}.flac")))
            .map(|(file, title)| titled(file, title))
    }
}

#[test]
fn an_entry_takes_the_new_track_and_keeps_its_id() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["a"]);

    assert!(sequence.follow(library(&[("a", "new")])));

    assert_eq!(titles_of(&sequence, list), ["new"]);
    assert_eq!(ids_of(&sequence, list), ids);
}

#[test]
fn every_entry_of_a_file_takes_its_new_track() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a", "b", "a"]);

    assert!(sequence.follow(library(&[("a", "new")])));

    assert_eq!(titles_of(&sequence, list), ["new", "b", "new"]);
}

#[test]
fn an_equal_track_behind_another_pointer_changes_nothing() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a", "b"]);
    let before = Arc::clone(sequence.playlist(list).expect("exists"));

    assert!(!sequence.follow(library(&[("a", "a"), ("b", "b")])));

    assert!(Arc::ptr_eq(
        &before,
        sequence.playlist(list).expect("exists")
    ));
}

#[test]
fn an_entry_whose_file_the_library_does_not_have_keeps_its_track() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a"]);
    let before = Arc::clone(sequence.playlist(list).expect("exists"));

    assert!(!sequence.follow(|_| None));

    assert!(Arc::ptr_eq(
        &before,
        sequence.playlist(list).expect("exists")
    ));
}

#[test]
fn a_playlist_with_nothing_newer_is_not_copied() {
    let (mut sequence, affected, _) = with(PlaybackOrder::Default, &["a"]);
    let other = sequence.create_playlist("other".to_owned());
    sequence.append(other, tracks(&["b"])).expect("exists");
    let before = Arc::clone(sequence.playlist(other).expect("exists"));

    assert!(sequence.follow(library(&[("a", "new"), ("b", "b")])));

    assert_eq!(titles_of(&sequence, affected), ["new"]);
    assert!(Arc::ptr_eq(
        &before,
        sequence.playlist(other).expect("exists")
    ));
}

#[test]
fn an_autoplaylist_is_left_to_its_query() {
    let (mut sequence, list, _) = with(PlaybackOrder::Default, &["a"]);
    sequence
        .set_fill(list, Some(Fill::Stale("a".to_owned())))
        .expect("exists");

    assert!(!sequence.follow(library(&[("a", "new")])));

    assert_eq!(titles_of(&sequence, list), ["a"]);
}

proptest! {
    #[test]
    fn following_the_library_changes_tracks_and_nothing_else(
        lists in prop::collection::vec((prop::collection::vec(0_u8..5, 0..8), any::<bool>()), 0..4),
        queued in prop::collection::vec((any::<usize>(), any::<usize>()), 0..6),
        newest in prop::collection::btree_map(0_u8..5, 0_u8..3, 0..5),
    ) {
        // A file's title is its number; `newest` retitles some and leaves others as they were.
        let file = |n: u8| format!("t{n}");
        let retitled = |n: u8, title: u8| titled(&file(n), &format!("t{title}"));
        let mut sequence = Sequence::new(7);
        for (files, automatic) in &lists {
            let list = sequence.create_playlist("p".to_owned());
            let added = files.iter().map(|&n| retitled(n, n)).collect();
            sequence.append(list, added).expect("exists");
            if *automatic {
                sequence.set_fill(list, Some(Fill::Stale(String::new()))).expect("exists");
            }
        }
        for (list, entry) in queued {
            if let Some(list) = pick_list(&sequence, list)
                && let Some(entry) = pick_entry(&sequence, list, entry)
            {
                sequence.enqueue(list, &[entry], None).expect("exists");
            }
        }
        advanced(&mut sequence);
        let shape = |sequence: &Sequence| {
            let ids: Vec<_> = sequence
                .playlists()
                .iter()
                .map(|list| (list.id(), ids_of(sequence, list.id())))
                .collect();
            let queue: Vec<_> = queued_items(sequence);
            (ids, queue, sequence.active(), sequence.current(), next(sequence))
        };
        let titles = |sequence: &Sequence| -> Vec<Vec<String>> {
            sequence
                .playlists()
                .iter()
                .map(|list| titles_of(sequence, list.id()))
                .collect()
        };
        let before = shape(&sequence);
        let expected: Vec<Vec<String>> = lists
            .iter()
            .map(|(files, automatic)| {
                files
                    .iter()
                    .map(|n| match newest.get(n) {
                        Some(&title) if !automatic => format!("t{title}"),
                        _ => file(*n),
                    })
                    .collect()
            })
            .collect();
        let differs = titles(&sequence) != expected;

        let changed = sequence.follow(|path| {
            newest
                .iter()
                .find(|&(&n, _)| path == Path::new(&format!("{}.flac", file(n))))
                .map(|(&n, &title)| retitled(n, title))
        });

        prop_assert_eq!(changed, differs);
        prop_assert_eq!(titles(&sequence), expected);
        prop_assert_eq!(shape(&sequence), before);
        check(&sequence);
    }
}

/// An autoplaylist of `old`, `other` and `new`, with `cursor` the current entry; then the file
/// of `old` moves to `new`. Returns the ids and the sequence.
fn moved_onto_a_duplicate(cursor: usize) -> (Sequence, PlaylistId, Vec<EntryId>) {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["old", "other", "new"]);
    sequence
        .set_fill(list, Some(Fill::Stale("new".to_owned())))
        .expect("the playlist exists");
    sequence
        .jump_to(at(list, ids[cursor]))
        .expect("the entry exists");
    let new = track("new");
    let dropped =
        sequence.relocate(|held| (held.tags.title() == Some("old")).then(|| Arc::clone(&new)));
    assert_eq!(
        dropped,
        [Dropped {
            playlist: list,
            entry: ids[2],
            kept: ids[0],
        }]
    );
    (sequence, list, ids)
}

#[test]
fn the_order_carries_on_from_the_entry_that_stays_for_a_dropped_one() {
    let (sequence, list, ids) = moved_onto_a_duplicate(2);

    assert_eq!(sequence.current(), Some(at(list, ids[0])));
    assert_eq!(next(&sequence), Some(at(list, ids[1])));
}

#[test]
fn dropping_an_entry_the_order_is_not_at_leaves_it_where_it_was() {
    let (sequence, list, ids) = moved_onto_a_duplicate(1);

    assert_eq!(sequence.current(), Some(at(list, ids[1])));
    assert_eq!(next(&sequence), None);
}

#[test]
fn a_drop_in_a_playlist_the_order_is_not_in_leaves_the_order_alone() {
    let (mut sequence, list, ids) = with(PlaybackOrder::Default, &["old", "new"]);
    sequence
        .set_fill(list, Some(Fill::Stale("new".to_owned())))
        .expect("the playlist exists");
    let other = sequence.create_playlist("other".to_owned());
    let added = sequence
        .append(other, tracks(&["a", "b"]))
        .expect("the playlist exists");
    sequence
        .jump_to(at(other, added[0]))
        .expect("the entry exists");
    let new = track("new");

    sequence.relocate(|held| (held.tags.title() == Some("old")).then(|| Arc::clone(&new)));

    assert_eq!(ids_of(&sequence, list), [ids[0]]);
    assert_eq!(next(&sequence), Some(at(other, added[1])));
}

/// An autoplaylist of the files `new0…` and `old0…`, in the order `titles` names them.
fn autoplaylist(seed: u64, titles: &[String]) -> (Sequence, PlaylistId, Vec<EntryId>) {
    let mut sequence = Sequence::new(seed);
    let list = sequence.create_playlist("list".to_owned());
    let ids = sequence
        .append(list, titles.iter().map(|title| track(title)).collect())
        .expect("the playlist exists");
    sequence
        .set_fill(list, Some(Fill::Stale("new".to_owned())))
        .expect("the playlist exists");
    (sequence, list, ids)
}

/// Moves the file `old<n>` onto `new<n>` for each of `files`, in one call.
fn move_onto_duplicates(sequence: &mut Sequence, files: &[usize]) -> Vec<Dropped> {
    let new: HashMap<String, Arc<Track>> = files
        .iter()
        .map(|n| (format!("old{n}"), track(&format!("new{n}"))))
        .collect();
    sequence.relocate(|held| new.get(held.tags.title()?).map(Arc::clone))
}

#[test]
fn a_following_pass_headed_by_an_earlier_drop_is_still_entered_at_the_kept_entry() {
    let titles = ["new0", "new1", "old0", "old1", "new2", "new3"].map(str::to_owned);
    // The pass ends on the second entry to be dropped, and the following one starts with
    // the first, then the entry that stays for the second.
    let (mut sequence, list, ids, following) = (0..)
        .find_map(|seed| {
            let (mut sequence, list, ids) = autoplaylist(seed, &titles);
            sequence.set_order(PlaybackOrder::Shuffle);
            take_entries(&mut sequence, ids.len());
            let (_, _, following) = sequence.shuffle.as_ref()?.parts();
            let following = following.to_vec();
            (sequence.cursor() == Some(ids[3]) && following.starts_with(&[ids[2], ids[1]]))
                .then_some((sequence, list, ids, following))
        })
        .expect("some seed draws it");

    move_onto_duplicates(&mut sequence, &[0, 1]);

    let stayed: Vec<EntryId> = following
        .into_iter()
        .filter(|&entry| entry != ids[2] && entry != ids[3])
        .collect();
    let (pass, taken, _) = sequence.shuffle.as_ref().expect("shuffled").parts();
    assert_eq!((pass, taken), (stayed.as_slice(), 1));
    assert_eq!(sequence.current(), Some(at(list, ids[1])));
}

/// Where a place kept at `entry` ends up after `removed`, applied in the order reported.
fn resolved(removed: &[(EntryId, Option<EntryId>)], entry: EntryId) -> Option<EntryId> {
    removed.iter().try_fold(
        entry,
        |place, &(gone, before)| {
            if place == gone { before } else { Some(place) }
        },
    )
}

proptest! {
    #[test]
    fn files_moved_together_drop_as_files_moved_one_at_a_time(
        (seed, titles, order, taken, back, queued) in (1..6_usize).prop_flat_map(|files| {
            let titles: Vec<String> = (0..files)
                .flat_map(|n| [format!("new{n}"), format!("old{n}")])
                .collect();
            (
                any::<u64>(),
                Just(titles).prop_shuffle(),
                prop_oneof![
                    Just(PlaybackOrder::Default),
                    Just(PlaybackOrder::RepeatPlaylist),
                    Just(PlaybackOrder::Shuffle),
                ],
                0..files * 6,
                0..3_usize,
                prop::collection::vec(0..files * 4, 0..6),
            )
        })
    ) {
        let (mut together, list, ids) = autoplaylist(seed, &titles);
        // A second autoplaylist of the same files, which the order is not in.
        let other = together.create_playlist("other".to_owned());
        let others = together
            .append(other, titles.iter().map(|title| track(title)).collect())
            .expect("the playlist exists");
        together
            .set_fill(other, Some(Fill::Stale("new".to_owned())))
            .expect("the playlist exists");
        together.set_order(order);
        // Past the end of an order that ends, this takes nothing.
        for _ in 0..taken {
            advanced(&mut together);
        }
        for _ in 0..back {
            if let Some(previous) = previous(&together) {
                take(&mut together, previous);
            }
        }
        for n in queued {
            let (from, entry) = if n < ids.len() {
                (list, ids[n])
            } else {
                (other, others[n - ids.len()])
            };
            together.enqueue(from, &[entry], None).expect("the entry exists");
        }
        together.take_removed();
        let mut singly = together.clone();

        // The younger entry of each pair is dropped, the oldest drop first.
        let mut files: Vec<(usize, usize)> = (0..titles.len() / 2)
            .map(|n| {
                let at = |title: String| titles.iter().position(|held| *held == title);
                (at(format!("old{n}")).max(at(format!("new{n}"))).expect("held"), n)
            })
            .collect();
        files.sort_unstable();
        let mut expected = Vec::new();
        for &(_, n) in &files {
            expected.extend(move_onto_duplicates(&mut singly, &[n]));
        }
        let all: Vec<usize> = files.iter().map(|&(_, n)| n).collect();
        let dropped = move_onto_duplicates(&mut together, &all);
        expected.sort_by_key(|drop| (drop.playlist, drop.entry));

        prop_assert_eq!(&dropped, &expected);
        for list in [list, other] {
            prop_assert_eq!(ids_of(&together, list), ids_of(&singly, list));
        }
        prop_assert_eq!(queued_items(&together), queued_items(&singly));
        prop_assert_eq!(together.current(), singly.current());
        prop_assert_eq!(together.cursor(), singly.cursor());
        prop_assert_eq!(format!("{:?}", together.shuffle), format!("{:?}", singly.shuffle));
        prop_assert_eq!(together.rng.get_seed(), singly.rng.get_seed());
        let (removed, expected) = (together.take_removed(), singly.take_removed());
        for drop in dropped.iter().filter(|drop| drop.playlist == list) {
            prop_assert_eq!(resolved(&removed, drop.entry), resolved(&expected, drop.entry));
        }
        check(&together);
    }
}

/// The track `title` again, its tags read anew.
fn retagged(track: &Track) -> Arc<Track> {
    Arc::new(Track {
        tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from("new"))]),
        ..track.clone()
    })
}

#[test]
fn retracking_a_queued_file_says_that_it_changed() {
    let mut sequence = Sequence::new(7);
    sequence.enqueue_tracks(tracks(&["a"]), None);

    assert!(sequence.retrack(|track| Some(retagged(track))));
}

#[test]
fn a_queued_file_read_again_unchanged_is_not_a_change() {
    let mut sequence = Sequence::new(7);
    sequence.enqueue_tracks(tracks(&["a"]), None);

    assert!(!sequence.retrack(|track| Some(Arc::new(track.clone()))));
}

#[test]
fn a_removed_entry_of_a_shuffled_playlist_gives_the_one_taken_before_it() {
    let (mut sequence, list, _) = with(PlaybackOrder::Shuffle, &["a", "b", "c"]);
    let first = entry_of(&advanced(&mut sequence).expect("an entry"));
    let second = entry_of(&advanced(&mut sequence).expect("an entry"));
    sequence.take_removed();

    sequence.remove(list, &[second]).expect("removed");

    assert_eq!(sequence.take_removed(), [(second, Some(first))]);
}
