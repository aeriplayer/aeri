//! Whether one track carries on from another on their album, which keeps crossfade out from
//! between them.

use std::sync::Arc;

use aeri_core::Track;
use aeri_engine::Transition;

/// How `after` is to follow `before`: gaplessly when it is the next track of the same album,
/// and by the engine's crossfade, if it is on, otherwise.
///
/// The same album is the same `ALBUM` and `ALBUMARTIST`, ignoring case and accents, and the
/// next track is the next number on the same disc, or number 1 of the next disc. A file
/// without a disc number is on disc 1.
pub(crate) fn transition(before: &Track, after: &Track) -> Transition {
    if follows_on(before, after).unwrap_or(false) {
        Transition::Gapless
    } else {
        Transition::Crossfade
    }
}

/// `None` when either track lacks what it takes to tell.
fn follows_on(before: &Track, after: &Track) -> Option<bool> {
    if album(before)? != album(after)? {
        return Some(false);
    }
    let (disc, track) = place(before)?;
    let (next_disc, next_track) = place(after)?;
    Some(
        (next_disc == disc && Some(next_track) == track.checked_add(1))
            || (Some(next_disc) == disc.checked_add(1) && next_track == 1),
    )
}

/// The folded `ALBUM` and `ALBUMARTIST`.
fn album(track: &Track) -> Option<(&str, &[Arc<str>])> {
    let name = track.tags.folded("ALBUM").first()?;
    (!name.is_empty()).then(|| (&**name, track.tags.folded("ALBUMARTIST")))
}

/// The disc and track numbers, each written alone or before a total, as in `3/12`.
fn place(track: &Track) -> Option<(u32, u32)> {
    let number = |value: &str| {
        let number = value.split_once('/').map_or(value, |(number, _)| number);
        number.trim().parse::<u32>().ok()
    };
    let disc = track.tags.first("DISCNUMBER").map_or(Some(1), number)?;
    Some((disc, number(track.tags.first("TRACKNUMBER")?)?))
}

#[cfg(test)]
mod tests {
    use aeri_core::{FieldName, Source, Tags};
    use proptest::prelude::*;

    use super::*;

    fn track(fields: &[(&str, &str)]) -> Track {
        Track {
            tags: fields
                .iter()
                .map(|&(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
                .collect::<Tags>(),
            ..Track::new(Source::File("a.flac".into()))
        }
    }

    fn numbered(disc: Option<u32>, number: u32) -> Track {
        let (disc, number) = (disc.map(|disc| disc.to_string()), number.to_string());
        let mut fields = vec![
            ("ALBUM", "Ænima"),
            ("ALBUMARTIST", "Tool"),
            ("TRACKNUMBER", number.as_str()),
        ];
        fields.extend(disc.as_deref().map(|disc| ("DISCNUMBER", disc)));
        track(&fields)
    }

    fn gapless(before: &Track, after: &Track) -> bool {
        transition(before, after) == Transition::Gapless
    }

    #[test]
    fn the_next_track_of_an_album_follows_gaplessly() {
        assert!(gapless(&numbered(Some(1), 3), &numbered(Some(1), 4)));
    }

    #[test]
    fn the_first_track_of_the_next_disc_follows_gaplessly() {
        assert!(gapless(&numbered(Some(1), 12), &numbered(Some(2), 1)));
        assert!(!gapless(&numbered(Some(1), 12), &numbered(Some(2), 2)));
        assert!(!gapless(&numbered(Some(1), 12), &numbered(Some(3), 1)));
    }

    #[test]
    fn a_missing_disc_number_is_disc_one() {
        assert!(gapless(&numbered(None, 3), &numbered(Some(1), 4)));
        assert!(gapless(&numbered(Some(1), 3), &numbered(None, 4)));
        assert!(gapless(&numbered(None, 12), &numbered(Some(2), 1)));
    }

    #[test]
    fn a_number_written_with_its_total_is_read() {
        let album = |number| track(&[("ALBUM", "a"), ("TRACKNUMBER", number)]);
        assert!(gapless(&album("03/12"), &album("4/12")));
    }

    #[test]
    fn without_an_album_or_a_track_number_tracks_crossfade() {
        for (before, after) in [
            (&[("TRACKNUMBER", "1")][..], &[("TRACKNUMBER", "2")][..]),
            (
                &[("ALBUM", ""), ("TRACKNUMBER", "1")],
                &[("ALBUM", ""), ("TRACKNUMBER", "2")],
            ),
            (&[("ALBUM", "a")], &[("ALBUM", "a"), ("TRACKNUMBER", "1")]),
            (&[("ALBUM", "a"), ("TRACKNUMBER", "1")], &[("ALBUM", "a")]),
            (
                &[("ALBUM", "a"), ("TRACKNUMBER", "A1")],
                &[("ALBUM", "a"), ("TRACKNUMBER", "A2")],
            ),
        ] {
            assert!(
                !gapless(&track(before), &track(after)),
                "{before:?} {after:?}"
            );
        }
    }

    #[test]
    fn another_album_or_album_artist_crossfades() {
        let first = numbered(None, 1);
        for after in [
            &[
                ("ALBUM", "Lateralus"),
                ("ALBUMARTIST", "Tool"),
                ("TRACKNUMBER", "2"),
            ][..],
            &[
                ("ALBUM", "Ænima"),
                ("ALBUMARTIST", "Isis"),
                ("TRACKNUMBER", "2"),
            ],
            &[("ALBUM", "Ænima"), ("TRACKNUMBER", "2")],
        ] {
            assert!(!gapless(&first, &track(after)), "{after:?}");
        }
    }

    #[test]
    fn spelling_in_another_case_or_without_accents_is_the_same_album() {
        let before = track(&[
            ("ALBUM", "Ágætis"),
            ("ALBUMARTIST", "Sigur Rós"),
            ("TRACKNUMBER", "1"),
        ]);
        let after = track(&[
            ("ALBUM", "AGAETIS"),
            ("ALBUMARTIST", "sigur ros"),
            ("TRACKNUMBER", "2"),
        ]);
        assert!(gapless(&before, &after));
    }

    proptest! {
        #[test]
        fn only_the_next_number_or_the_next_disc_follows_gaplessly(
            disc in proptest::option::of(1..4_u32),
            number in 1..5_u32,
            next_disc in proptest::option::of(1..4_u32),
            next_number in 1..5_u32,
        ) {
            let (on, next_on) = (disc.unwrap_or(1), next_disc.unwrap_or(1));
            let expected = (next_on == on && next_number == number + 1)
                || (next_on == on + 1 && next_number == 1);

            prop_assert_eq!(
                gapless(&numbered(disc, number), &numbered(next_disc, next_number)),
                expected
            );
        }

        #[test]
        fn a_track_never_follows_gaplessly_in_reverse_order(
            disc in 1..4_u32,
            number in 2..30_u32,
        ) {
            prop_assert!(!gapless(&numbered(Some(disc), number), &numbered(Some(disc), number - 1)));
        }

        #[test]
        fn no_tags_make_the_rule_panic(values in proptest::collection::vec("\\PC{0,12}", 3)) {
            let fields = [
                ("ALBUM", values[0].as_str()),
                ("DISCNUMBER", values[1].as_str()),
                ("TRACKNUMBER", values[2].as_str()),
            ];
            let _ = transition(&track(&fields), &track(&fields));
        }
    }
}
