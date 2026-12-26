use proptest::prelude::*;

use super::*;

fn side(name: &str, title: &str, new: bool) -> Side {
    Side {
        name: Some(name.into()),
        length_ns: Some(1),
        tags: [vec![title.to_owned()], Vec::new(), Vec::new()],
        new,
    }
}

#[test]
fn one_track_and_one_new_file_of_its_audio_match_whatever_their_names_and_tags() {
    assert_eq!(
        pairs(&[side("a", "one", false)], &[side("b", "two", true)]),
        [(0, 0)]
    );
}

#[test]
fn a_file_the_library_had_already_must_have_the_tracks_tags() {
    let track = [side("a", "one", false)];

    assert_eq!(pairs(&track, &[side("a", "two", false)]), []);
    assert_eq!(pairs(&track, &[side("b", "one", false)]), [(0, 0)]);
}

#[test]
fn lengths_that_are_both_known_must_be_equal() {
    let track = [side("a", "one", false)];
    let file = |length_ns| {
        [Side {
            length_ns,
            ..side("a", "one", true)
        }]
    };

    assert_eq!(pairs(&track, &file(Some(2))), []);
    assert_eq!(pairs(&track, &file(None)), [(0, 0)]);
}

#[test]
fn several_of_one_audio_are_paired_by_name_and_then_by_tags() {
    let tracks = [
        side("01", "one", false),
        side("02", "two", false),
        side("03", "three", false),
    ];
    let files = [
        side("c", "three", true),
        side("02", "changed", true),
        side("a", "one", true),
    ];

    let mut matched = pairs(&tracks, &files);
    matched.sort_unstable();

    assert_eq!(matched, [(0, 2), (1, 1), (2, 0)]);
}

#[test]
fn several_of_one_audio_under_new_names_are_paired_by_their_tags() {
    let tracks = [side("01", "one", false), side("02", "two", false)];
    let files = [side("b", "two", true), side("a", "one", true)];

    let mut matched = pairs(&tracks, &files);
    matched.sort_unstable();

    assert_eq!(matched, [(0, 1), (1, 0)]);
}

#[test]
fn several_of_one_audio_and_the_same_tags_are_paired_by_their_names() {
    let tracks = [side("01", "one", false), side("02", "one", false)];
    let files = [side("02", "one", true), side("01", "one", true)];

    let mut matched = pairs(&tracks, &files);
    matched.sort_unstable();

    assert_eq!(matched, [(0, 1), (1, 0)]);
}

#[test]
fn a_match_that_is_not_one_to_one_is_not_made() {
    let two = [side("a", "one", false), side("a", "one", false)];
    let one = [side("b", "other", true)];

    assert_eq!(pairs(&two, &one), []);
    assert_eq!(
        pairs(&one, &[side("x", "y", true), side("z", "w", true)]),
        []
    );
}

proptest! {
    #[test]
    fn no_track_and_no_file_is_matched_twice(
        tracks in prop::collection::vec((0..3_u8, 0..3_u8), 0..6),
        files in prop::collection::vec((0..3_u8, 0..3_u8, any::<bool>()), 0..6),
    ) {
        let tracks: Vec<Side> = tracks
            .iter()
            .map(|(name, title)| side(&name.to_string(), &title.to_string(), false))
            .collect();
        let files: Vec<Side> = files
            .iter()
            .map(|(name, title, new)| side(&name.to_string(), &title.to_string(), *new))
            .collect();

        let matched = pairs(&tracks, &files);

        let used: HashSet<usize> = matched.iter().map(|pair| pair.0).collect();
        let taken: HashSet<usize> = matched.iter().map(|pair| pair.1).collect();
        prop_assert_eq!((used.len(), taken.len()), (matched.len(), matched.len()));
        for (track, file) in matched {
            prop_assert!(files[file].new || files[file].tags == tracks[track].tags);
        }
    }
}
