//! What the health report finds in the tags of a snapshot.

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::path::PathBuf;
    use std::sync::Arc;

    use aeri_core::{Codec, FieldName, Source, Tags, Track};
    use aeri_player::{AlbumField, Finding, FindingKind, Snapshot, TagProblem, tag_findings};

    /// A track with these tags, as the library has it once it has read its file.
    fn track(path: &str, tags: &[(&str, &str)]) -> Arc<Track> {
        let mut track = Track::new(Source::File(PathBuf::from(path)));
        track.properties.codec = Some(Codec::Flac);
        track.tags = tags
            .iter()
            .map(|(name, value)| (FieldName::from(*name), Arc::from(*value)))
            .collect::<Tags>();
        Arc::new(track)
    }

    fn findings(tracks: Vec<Arc<Track>>) -> Vec<Finding> {
        tag_findings(&Snapshot::from_tracks(tracks))
    }

    fn finding(kind: FindingKind, paths: &[&str]) -> Finding {
        Finding {
            kind,
            paths: paths.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn each_required_field_a_track_lacks_is_a_finding() {
        let found = findings(vec![track("/m/a.flac", &[])]);

        let missing: Vec<Finding> = ["TITLE", "ARTIST", "ALBUM", "TRACKNUMBER", "DATE"]
            .into_iter()
            .map(|field| finding(FindingKind::Missing(FieldName::from(field)), &["/m/a.flac"]))
            .collect();
        assert_eq!(found, missing);
    }

    /// Every required field, so that a test sees only what it adds.
    const FULL: [(&str, &str); 5] = [
        ("TITLE", "One"),
        ("ARTIST", "Band"),
        ("ALBUM", "Record"),
        ("TRACKNUMBER", "1"),
        ("DATE", "1999"),
    ];

    /// [`FULL`] with the fields `changed` gives in place of its own.
    fn full(path: &str, changed: &[(&str, &str)]) -> Arc<Track> {
        let kept = FULL
            .into_iter()
            .filter(|(name, _)| changed.iter().all(|(other, _)| other != name));
        let tags: Vec<_> = kept.chain(changed.iter().copied()).collect();
        track(path, &tags)
    }

    #[test]
    fn a_track_with_every_required_field_has_no_finding() {
        assert_eq!(findings(vec![full("/m/a.flac", &[])]), []);
    }

    #[test]
    fn a_value_aeri_refuses_to_write_is_a_finding() {
        let found = findings(vec![full("/m/a.flac", &[("DATE", "99")])]);

        let problem = TagProblem::NotTimestamp {
            field: FieldName::from("DATE"),
            value: Arc::from("99"),
        };
        assert_eq!(
            found,
            [finding(FindingKind::Unwritable(problem), &["/m/a.flac"])]
        );
    }

    #[test]
    fn a_number_above_its_total_is_a_finding() {
        let tags = [
            ("TRACKNUMBER", "12"),
            ("TOTALTRACKS", "9"),
            ("DISCNUMBER", "3"),
            ("TOTALDISCS", "2"),
        ];

        let found = findings(vec![full("/m/a.flac", &tags)]);

        let above = |field, number, total| {
            let field = FieldName::from(field);
            finding(
                FindingKind::AboveTotal {
                    field,
                    number: NonZeroU64::new(number).expect("above zero"),
                    total: NonZeroU64::new(total).expect("above zero"),
                },
                &["/m/a.flac"],
            )
        };
        assert_eq!(
            found,
            [above("TRACKNUMBER", 12, 9), above("DISCNUMBER", 3, 2)]
        );
    }

    #[test]
    fn a_number_equal_to_its_total_is_not() {
        let tags = [("TRACKNUMBER", "09"), ("TOTALTRACKS", "9")];

        assert_eq!(findings(vec![full("/m/a.flac", &tags)]), []);
    }

    #[test]
    fn a_file_the_library_could_not_read_has_no_tags_to_report() {
        let unread = Track::new(Source::File(PathBuf::from("/m/a.flac")));

        assert_eq!(findings(vec![Arc::new(unread)]), []);
    }

    /// Two tracks of one album, one and two, each with what `changed` gives it.
    fn pair(one: &[(&str, &str)], two: &[(&str, &str)]) -> Vec<Finding> {
        let second = [("TITLE", "Two"), ("TRACKNUMBER", "2")];
        let two: Vec<_> = second
            .into_iter()
            .filter(|(name, _)| two.iter().all(|(other, _)| other != name))
            .chain(two.iter().copied())
            .collect();
        findings(vec![full("/m/1.flac", one), full("/m/2.flac", &two)])
    }

    const BOTH: [&str; 2] = ["/m/1.flac", "/m/2.flac"];

    fn values(values: &[&str]) -> Box<[Box<[Arc<str>]>]> {
        values
            .iter()
            .map(|value| Box::from([Arc::from(*value)]))
            .collect()
    }

    fn differs(field: AlbumField, found: &[&str]) -> Finding {
        let values = values(found);
        finding(
            FindingKind::Differs {
                field,
                versions: values,
            },
            &BOTH,
        )
    }

    fn one() -> NonZeroU64 {
        NonZeroU64::MIN
    }

    #[test]
    fn a_consistent_album_has_no_finding() {
        let tags = [
            ("ALBUMARTIST", "Band"),
            ("TOTALTRACKS", "2"),
            ("DISCNUMBER", "1"),
            ("TOTALDISCS", "1"),
        ];

        assert_eq!(pair(&tags, &tags), []);
    }

    #[test]
    fn an_album_name_spelled_two_ways_is_a_finding() {
        let found = pair(&[], &[("ALBUM", "récord")]);

        assert_eq!(found, [differs(AlbumField::Name, &["Record", "récord"])]);
    }

    #[test]
    fn two_album_artists_dates_or_disc_totals_are_findings() {
        let found = pair(
            &[
                ("ALBUMARTIST", "Band"),
                ("DISCNUMBER", "1"),
                ("TOTALDISCS", "1"),
            ],
            &[
                ("ALBUMARTIST", "band"),
                ("DATE", "2000"),
                ("DISCNUMBER", "1"),
                ("TOTALDISCS", "2"),
            ],
        );

        assert_eq!(
            found,
            [
                differs(AlbumField::Artist, &["Band", "band"]),
                differs(AlbumField::Date, &["1999", "2000"]),
                differs(AlbumField::DiscTotal, &["1", "2"]),
            ]
        );
    }

    #[test]
    fn two_track_totals_on_one_disc_are_a_finding() {
        let found = pair(&[("TOTALTRACKS", "2")], &[("TOTALTRACKS", "3")]);

        let field = AlbumField::TrackTotal { disc: one() };
        assert_eq!(found, [differs(field, &["2", "3"])]);
    }

    #[test]
    fn each_disc_has_its_own_track_total_and_numbers() {
        let found = pair(
            &[("DISCNUMBER", "1"), ("TOTALTRACKS", "1")],
            &[
                ("DISCNUMBER", "2"),
                ("TOTALTRACKS", "3"),
                ("TRACKNUMBER", "1"),
            ],
        );

        assert_eq!(found, []);
    }

    #[test]
    fn several_artists_without_an_album_artist_are_a_finding() {
        let found = pair(&[], &[("ARTIST", "Guest")]);

        let artists = values(&["Band", "Guest"]);
        assert_eq!(
            found,
            [finding(FindingKind::NoAlbumArtist { artists }, &BOTH)]
        );
    }

    #[test]
    fn several_artists_with_an_album_artist_are_not() {
        let various = ("ALBUMARTIST", "Various");

        assert_eq!(pair(&[various], &[various, ("ARTIST", "Guest")]), []);
    }

    #[test]
    fn one_artist_spelled_two_ways_is_one_artist() {
        assert_eq!(pair(&[], &[("ARTIST", "BAND")]), []);
    }

    #[test]
    fn two_titles_with_one_disc_and_track_number_are_a_finding() {
        let found = pair(&[("DISCNUMBER", "1")], &[("TRACKNUMBER", "01")]);

        let kind = FindingKind::SharedNumber {
            disc: one(),
            track: one(),
            titles: values(&["One", "Two"]),
        };
        assert_eq!(found, [finding(kind, &BOTH)]);
    }

    #[test]
    fn one_title_twice_with_one_number_is_not_two_titles() {
        let found = pair(&[], &[("TITLE", "ONE"), ("TRACKNUMBER", "1")]);

        assert_eq!(found, [copies(&BOTH)]);
    }

    #[test]
    fn tracks_in_two_folders_or_of_two_albums_are_not_compared() {
        let folders = findings(vec![
            full("/a/1.flac", &[]),
            full("/b/1.flac", &[("DATE", "2000")]),
        ]);
        let albums = pair(&[], &[("ALBUM", "Other"), ("DATE", "2000")]);

        let copied = copies(&["/a/1.flac", "/b/1.flac"]);
        assert_eq!((folders, albums), (vec![copied], vec![]));
    }

    #[test]
    fn a_blank_value_is_no_value() {
        let found = pair(
            &[("ALBUMARTIST", " ")],
            &[("ARTIST", "Guest"), ("TITLE", " "), ("TRACKNUMBER", "1")],
        );

        let artists = values(&["Band", "Guest"]);
        assert_eq!(
            found,
            [
                finding(
                    FindingKind::Missing(FieldName::from("TITLE")),
                    &["/m/2.flac"]
                ),
                finding(FindingKind::NoAlbumArtist { artists }, &BOTH),
            ]
        );
    }

    /// The finding for copies of [`FULL`].
    fn copies(paths: &[&str]) -> Finding {
        let one = |value: &str| Box::from([Arc::from(value)]);
        finding(
            FindingKind::Duplicates {
                artists: one("Band"),
                titles: one("One"),
                albums: one("Record"),
            },
            paths,
        )
    }

    #[test]
    fn a_flac_and_an_mp3_copy_of_an_album_are_reported_track_by_track() {
        let second = [("TITLE", "Two"), ("TRACKNUMBER", "2")];
        let found = findings(vec![
            full("/mp3/1.mp3", &[]),
            full("/mp3/2.mp3", &second),
            full("/flac/1.flac", &[]),
            full("/flac/2.flac", &second),
        ]);

        let mut two = copies(&["/flac/2.flac", "/mp3/2.mp3"]);
        if let FindingKind::Duplicates { titles, .. } = &mut two.kind {
            *titles = Box::from([Arc::from("Two")]);
        }
        assert_eq!(found, [copies(&["/flac/1.flac", "/mp3/1.mp3"]), two]);
    }

    /// The files of each group of duplicates among the tracks with these changes to [`FULL`].
    fn grouped(tracks: &[&[(&str, &str)]]) -> Vec<Vec<PathBuf>> {
        let tracks = tracks
            .iter()
            .enumerate()
            .map(|(index, changed)| full(&format!("/{index}/a.flac"), changed))
            .collect();
        findings(tracks)
            .into_iter()
            .filter(|found| matches!(found.kind, FindingKind::Duplicates { .. }))
            .map(|found| found.paths.into_vec())
            .collect()
    }

    fn both() -> Vec<Vec<PathBuf>> {
        vec![vec!["/0/a.flac".into(), "/1/a.flac".into()]]
    }

    #[test]
    fn copies_that_differ_only_in_case_or_accents_are_duplicates() {
        let other = [("ARTIST", "BÄND"), ("TITLE", "óne"), ("ALBUM", "rècord")];

        assert_eq!(grouped(&[&[], &other]), both());
    }

    #[test]
    fn a_missing_disc_number_is_disc_1() {
        assert_eq!(grouped(&[&[], &[("DISCNUMBER", "01")]]), both());
        assert_eq!(
            grouped(&[&[], &[("DISCNUMBER", "2")]]),
            Vec::<Vec<PathBuf>>::new()
        );
    }

    #[test]
    fn a_missing_track_number_matches_only_another_missing_one() {
        let none: &[(&str, &str)] = &[("TRACKNUMBER", " ")];

        assert_eq!(grouped(&[none, none]), both());
        for number in ["1", "0", "A1"] {
            let numbered = [("TRACKNUMBER", number)];
            assert_eq!(
                grouped(&[none, &numbered]),
                Vec::<Vec<PathBuf>>::new(),
                "{number}"
            );
        }
    }

    #[test]
    fn a_song_on_an_album_and_on_a_compilation_is_not_a_duplicate() {
        let compilation = [("ALBUM", "Hits")];

        assert_eq!(grouped(&[&[], &compilation]), Vec::<Vec<PathBuf>>::new());
    }

    #[test]
    fn tracks_without_a_title_artist_or_album_are_not_compared() {
        for field in ["TITLE", "ARTIST", "ALBUM"] {
            let blank = [(field, " ")];
            assert_eq!(
                grouped(&[&blank, &blank]),
                Vec::<Vec<PathBuf>>::new(),
                "{field}"
            );
        }
    }
}
