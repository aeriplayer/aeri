//! Editing the tags of a selection, from what its fields hold to the change set.

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use aeri_core::{Change, FieldName, Source, Tags, Track};
    use aeri_library::WritableTags;
    use aeri_player::{
        ChangeSet, FieldState, FileStamp, Snapshot, TagEdits, TagSelection, UnplannableError,
    };
    use proptest::prelude::*;

    const USUAL: [&str; 14] = [
        "TITLE",
        "ARTIST",
        "ALBUM",
        "ALBUMARTIST",
        "DATE",
        "GENRE",
        "TRACKNUMBER",
        "TOTALTRACKS",
        "DISCNUMBER",
        "TOTALDISCS",
        "DISCSUBTITLE",
        "COMPOSER",
        "PERFORMER",
        "COMMENT",
    ];

    fn stamp(size: u64) -> FileStamp {
        FileStamp {
            size,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(size),
        }
    }

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|&(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
            .collect()
    }

    fn values(values: &[&str]) -> Vec<Arc<str>> {
        values.iter().map(|&value| Arc::from(value)).collect()
    }

    fn same(of: &[&str]) -> FieldState {
        FieldState::Same(values(of).into())
    }

    fn track(path: &Path, tags: Tags) -> Arc<Track> {
        let mut track = Track::new(Source::File(path.to_owned()));
        track.tags = tags;
        Arc::new(track)
    }

    fn snapshot(files: &[(&str, Tags)]) -> Snapshot {
        Snapshot::from_stamped_tracks(
            files
                .iter()
                .zip(1..)
                .map(|((path, tags), size)| {
                    (track(Path::new(path), tags.clone()), Some(stamp(size)))
                })
                .collect(),
        )
    }

    fn paths(paths: &[&str]) -> Vec<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    /// Every file of `files`, chosen in order.
    fn selection(files: &[(&str, Tags)]) -> TagSelection {
        let chosen = files.iter().map(|(path, _)| PathBuf::from(path));
        TagSelection::new(&snapshot(files), chosen).expect("the snapshot has every file")
    }

    fn state<'a>(selection: &'a TagSelection, name: &str) -> &'a FieldState {
        selection
            .fields()
            .iter()
            .find(|(field, _)| field.as_str() == name)
            .map(|(_, state)| state)
            .expect("the field is listed")
    }

    fn names<'a>(fields: impl Iterator<Item = &'a FieldName>) -> Vec<&'a str> {
        fields.map(FieldName::as_str).collect()
    }

    /// Each planned file's path and new tags.
    fn planned(set: &ChangeSet) -> Vec<(&Path, &Tags)> {
        set.files()
            .iter()
            .map(|file| match file.change() {
                Change::Tags(change) => (file.path(), change.after()),
                Change::Move { .. }
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::FolderName { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => {
                    panic!("tag edits move nothing: {file:?}")
                }
            })
            .collect()
    }

    #[test]
    fn a_field_is_same_when_the_files_agree_and_mixed_otherwise() {
        let selection = selection(&[
            ("a", tags(&[("ALBUM", "A"), ("TITLE", "one")])),
            (
                "b",
                tags(&[("ALBUM", "A"), ("TITLE", "two"), ("MOOD", "calm")]),
            ),
        ]);

        assert_eq!(state(&selection, "ALBUM"), &same(&["A"]));
        assert_eq!(state(&selection, "TITLE"), &FieldState::Mixed);
        assert_eq!(state(&selection, "MOOD"), &FieldState::Mixed);
        assert_eq!(state(&selection, "GENRE"), &same(&[]));
    }

    #[test]
    fn the_same_values_in_another_order_are_mixed() {
        let selection = selection(&[
            ("a", tags(&[("ARTIST", "A"), ("ARTIST", "B")])),
            ("b", tags(&[("ARTIST", "B"), ("ARTIST", "A")])),
        ]);

        assert_eq!(state(&selection, "ARTIST"), &FieldState::Mixed);
    }

    #[test]
    fn the_usual_fields_come_first_and_the_others_follow_by_name() {
        let selection = selection(&[("a", tags(&[("ZZZ", "z"), ("MOOD", "m"), ("ALBUM", "l")]))]);

        let listed = names(selection.fields().iter().map(|(name, _)| name));

        let expected: Vec<&str> = USUAL.into_iter().chain(["MOOD", "ZZZ"]).collect();
        assert_eq!(listed, expected);
    }

    #[test]
    fn with_no_files_every_usual_field_is_empty() {
        let selection = selection(&[]);

        assert_eq!(selection.len(), 0);
        assert!(selection.is_empty());
        assert_eq!(selection.fields().len(), USUAL.len());
        assert!(
            selection
                .fields()
                .iter()
                .all(|(_, state)| *state == same(&[]))
        );

        let mut edits = TagEdits::default();
        edits.set("TITLE".into(), values(&["x"]));
        assert!(selection.plan(&edits).is_empty());
    }

    #[test]
    fn a_file_chosen_twice_is_one_file() {
        let selection = TagSelection::new(&snapshot(&[("a", Tags::default())]), paths(&["a", "a"]))
            .expect("known");
        let mut edits = TagEdits::default();
        edits.set("TITLE".into(), values(&["x"]));

        assert_eq!(selection.len(), 1);
        assert!(!selection.is_empty());
        assert_eq!(selection.plan(&edits).files().len(), 1);
    }

    #[test]
    fn files_that_cannot_be_planned_are_listed_once_in_the_order_given() {
        let snapshot = Snapshot::from_stamped_tracks(vec![
            (track(Path::new("good"), Tags::default()), Some(stamp(1))),
            (track(Path::new("unread"), Tags::default()), None),
        ]);

        let error = TagSelection::new(&snapshot, paths(&["good", "unknown", "unread", "unknown"]))
            .expect_err("two cannot be planned");

        assert_eq!(*error.paths, paths(&["unknown", "unread"]));
        assert_eq!(
            error.to_string(),
            "the library has not read \"unknown\" and 1 more; \
             if the file is still there, scan its folder and try again"
        );
    }

    fn refusal(chosen: Vec<PathBuf>) -> UnplannableError {
        TagSelection::new(&Snapshot::default(), chosen).expect_err("the library has nothing")
    }

    #[test]
    fn one_unplannable_file_is_named_alone_and_escaped() {
        let path = PathBuf::from(OsString::from_vec(b"/m/a\n\x1b\xff".to_vec()));

        let message = refusal(vec![path]).to_string();

        assert_eq!(
            message,
            "the library has not read \"/m/a\\n\\u{1b}\\xFF\"; \
             if the file is still there, scan its folder and try again"
        );
    }

    #[test]
    fn each_change_carries_the_stamp_the_snapshot_gave() {
        let selection = selection(&[("b", Tags::default()), ("a", Tags::default())]);
        let mut edits = TagEdits::default();
        edits.set("TITLE".into(), values(&["x"]));

        let set = selection.plan(&edits);

        let stamps: Vec<_> = set
            .files()
            .iter()
            .map(|file| (file.path(), file.stamp()))
            .collect();
        assert_eq!(
            stamps,
            [(Path::new("a"), stamp(2)), (Path::new("b"), stamp(1))]
        );
    }

    #[test]
    fn add_appends_only_the_values_a_file_lacks() {
        let selection = selection(&[
            ("one", tags(&[("GENRE", "A"), ("TITLE", "t")])),
            ("two", tags(&[("GENRE", "A"), ("GENRE", "B")])),
        ]);
        let mut edits = TagEdits::default();
        edits.add("GENRE".into(), values(&["B", "B"]));

        let set = selection.plan(&edits);

        let expected = tags(&[("GENRE", "A"), ("GENRE", "B"), ("TITLE", "t")]);
        assert_eq!(planned(&set), [(Path::new("one"), &expected)]);
    }

    #[test]
    fn add_compares_case() {
        let selection = selection(&[("a", tags(&[("GENRE", "metal")]))]);
        let mut edits = TagEdits::default();
        edits.add("GENRE".into(), values(&["Metal"]));

        let set = selection.plan(&edits);

        let expected = tags(&[("GENRE", "metal"), ("GENRE", "Metal")]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn remove_and_set_with_no_values_are_the_same_edit() {
        let selection = selection(&[
            ("a", tags(&[("MOOD", "m"), ("TITLE", "t")])),
            ("b", tags(&[("TITLE", "t")])),
        ]);
        let mut removed = TagEdits::default();
        removed.remove("MOOD".into());
        let mut emptied = TagEdits::default();
        emptied.set("MOOD".into(), Vec::new());

        assert_eq!(removed, emptied);
        assert_eq!(
            planned(&selection.plan(&removed)),
            [(Path::new("a"), &tags(&[("TITLE", "t")]))]
        );
    }

    #[test]
    fn a_later_edit_of_a_field_replaces_the_earlier_one() {
        let selection = selection(&[("a", tags(&[("GENRE", "A")]))]);
        let mut edits = TagEdits::default();
        edits.remove("GENRE".into());
        edits.add("genre".into(), values(&["B"]));

        let set = selection.plan(&edits);

        let expected = tags(&[("GENRE", "A"), ("GENRE", "B")]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn keeping_a_field_or_adding_nothing_to_it_forgets_its_edit() {
        let mut edits = TagEdits::default();
        assert!(edits.is_empty());
        edits.set("TITLE".into(), values(&["x"]));
        edits.remove("ALBUM".into());
        edits.add("MOOD".into(), values(&["m"]));
        assert!(!edits.is_empty());
        assert_eq!(names(edits.fields()), ["ALBUM", "MOOD", "TITLE"]);

        edits.keep(&"ALBUM".into());
        edits.add("TITLE".into(), Vec::new());

        assert_eq!(names(edits.fields()), ["MOOD"]);
    }

    /// A file as Picard writes its totals: the same value under two names.
    const BOTH_TOTALS: [(&str, &str); 4] = [
        ("TITLE", "t"),
        ("TOTALTRACKS", "10"),
        ("TRACKNUMBER", "1"),
        ("TRACKTOTAL", "10"),
    ];

    #[test]
    fn setting_a_field_drops_its_other_name_that_held_the_same_values() {
        let selection = selection(&[("a", tags(&BOTH_TOTALS))]);
        let mut edits = TagEdits::default();
        edits.set("TOTALTRACKS".into(), values(&["11"]));

        let set = selection.plan(&edits);

        let expected = tags(&[("TITLE", "t"), ("TOTALTRACKS", "11"), ("TRACKNUMBER", "1")]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
        WritableTags::try_from(&expected).expect("the file can be written");
    }

    #[test]
    fn removing_a_field_removes_its_other_name() {
        let selection = selection(&[("a", tags(&BOTH_TOTALS))]);
        let mut edits = TagEdits::default();
        edits.remove("TOTALTRACKS".into());

        let set = selection.plan(&edits);

        let expected = tags(&[("TITLE", "t"), ("TRACKNUMBER", "1")]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn adding_to_a_field_drops_its_other_name_that_held_the_same_values() {
        let selection = selection(&[("a", tags(&[("ALBUMARTIST", "A"), ("ALBUM ARTIST", "A")]))]);
        let mut edits = TagEdits::default();
        edits.add("ALBUMARTIST".into(), values(&["B"]));

        let set = selection.plan(&edits);

        let expected = tags(&[("ALBUMARTIST", "A"), ("ALBUMARTIST", "B")]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn an_other_name_that_held_other_values_is_kept() {
        let selection = selection(&[("a", tags(&[("TOTALTRACKS", "10"), ("TRACKTOTAL", "12")]))]);
        let mut edits = TagEdits::default();
        edits.set("TOTALTRACKS".into(), values(&["11"]));

        let set = selection.plan(&edits);

        let expected = tags(&[("TOTALTRACKS", "11"), ("TRACKTOTAL", "12")]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn an_other_name_with_the_same_values_in_another_order_is_kept() {
        let selection = selection(&[(
            "a",
            tags(&[
                ("ALBUMARTIST", "A"),
                ("ALBUMARTIST", "B"),
                ("ALBUM ARTIST", "B"),
                ("ALBUM ARTIST", "A"),
            ]),
        )]);
        let mut edits = TagEdits::default();
        edits.set("ALBUMARTIST".into(), values(&["C"]));

        let set = selection.plan(&edits);

        let expected = tags(&[
            ("ALBUMARTIST", "C"),
            ("ALBUM ARTIST", "B"),
            ("ALBUM ARTIST", "A"),
        ]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn an_other_name_with_its_own_edit_gets_that_edit() {
        let selection = selection(&[("a", tags(&BOTH_TOTALS))]);
        let mut edits = TagEdits::default();
        edits.set("TOTALTRACKS".into(), values(&["11"]));
        edits.set("TRACKTOTAL".into(), values(&["12"]));

        let set = selection.plan(&edits);

        let expected = tags(&[
            ("TITLE", "t"),
            ("TOTALTRACKS", "11"),
            ("TRACKNUMBER", "1"),
            ("TRACKTOTAL", "12"),
        ]);
        assert_eq!(planned(&set), [(Path::new("a"), &expected)]);
    }

    #[test]
    fn setting_a_field_to_its_own_values_keeps_its_other_name() {
        let selection = selection(&[("a", tags(&BOTH_TOTALS))]);
        let mut edits = TagEdits::default();
        edits.set("TOTALTRACKS".into(), values(&["10"]));

        assert!(selection.plan(&edits).is_empty());
    }

    #[test]
    fn each_file_loses_the_other_name_by_its_own_values() {
        let selection = selection(&[
            ("one", tags(&[("TOTALDISCS", "2"), ("DISCTOTAL", "2")])),
            ("three", tags(&[("TOTALDISCS", "3"), ("DISCTOTAL", "2")])),
            ("two", tags(&[("TOTALDISCS", "2")])),
        ]);
        let mut edits = TagEdits::default();
        edits.set("TOTALDISCS".into(), values(&["4"]));

        let set = selection.plan(&edits);

        let alone = tags(&[("TOTALDISCS", "4")]);
        let differed = tags(&[("TOTALDISCS", "4"), ("DISCTOTAL", "2")]);
        assert_eq!(
            planned(&set),
            [
                (Path::new("one"), &alone),
                (Path::new("three"), &differed),
                (Path::new("two"), &alone),
            ]
        );
    }

    const NAMES: [&str; 4] = ["ALBUM", "GENRE", "MOOD", "TITLE"];

    fn any_pairs() -> impl Strategy<Value = Vec<(&'static str, String)>> {
        prop::collection::vec((prop::sample::select(NAMES.to_vec()), "[aA]{0,1}"), 0..6)
    }

    fn any_values() -> impl Strategy<Value = Vec<Arc<str>>> {
        prop::collection::vec("[aAb]{0,1}".prop_map(Arc::from), 0..4)
    }

    /// Files that share some tags and differ in others, so that both states of a field occur.
    fn any_files() -> impl Strategy<Value = Vec<(String, Tags)>> {
        let own = prop::collection::vec(prop_oneof![Just(Vec::new()), any_pairs()], 0..5);
        (any_pairs(), own).prop_map(|(shared, own)| {
            own.into_iter()
                .enumerate()
                .map(|(index, own)| {
                    let pairs: Vec<_> = shared
                        .iter()
                        .chain(&own)
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    (index.to_string(), tags(&pairs))
                })
                .collect()
        })
    }

    fn borrowed(files: &[(String, Tags)]) -> Vec<(&str, Tags)> {
        files
            .iter()
            .map(|(path, tags)| (path.as_str(), tags.clone()))
            .collect()
    }

    /// What each file holds once `set` is written.
    fn after<'a>(files: &'a [(String, Tags)], set: &'a ChangeSet) -> Vec<&'a Tags> {
        let changed = planned(set);
        files
            .iter()
            .map(|(path, before)| {
                changed
                    .iter()
                    .find(|(changed, _)| *changed == Path::new(path))
                    .map_or(before, |&(_, tags)| tags)
            })
            .collect()
    }

    /// Every field but `name`, with its values.
    fn without<'a>(tags: &'a Tags, name: &str) -> Vec<(&'a FieldName, &'a [Arc<str>])> {
        tags.iter()
            .filter(|(field, _)| field.as_str() != name)
            .collect()
    }

    proptest! {
        #[test]
        fn no_edit_changes_nothing(files in any_files()) {
            let selection = selection(&borrowed(&files));

            prop_assert!(selection.plan(&TagEdits::default()).is_empty());
        }

        #[test]
        fn set_gives_every_file_those_values_and_changes_no_other_field(
            files in any_files(),
            field in prop::sample::select(NAMES.to_vec()),
            new in any_values(),
        ) {
            let mut edits = TagEdits::default();
            edits.set(field.into(), new.clone());

            let set = selection(&borrowed(&files)).plan(&edits);

            for ((_, before), after) in files.iter().zip(after(&files, &set)) {
                prop_assert_eq!(after.get(field), &*new);
                prop_assert_eq!(without(after, field), without(before, field));
            }
        }

        #[test]
        fn add_keeps_what_a_file_has_and_appends_what_it_lacks(
            files in any_files(),
            field in prop::sample::select(NAMES.to_vec()),
            new in any_values(),
        ) {
            let mut edits = TagEdits::default();
            edits.add(field.into(), new.clone());

            let set = selection(&borrowed(&files)).plan(&edits);

            for ((_, before), after) in files.iter().zip(after(&files, &set)) {
                let mut expected = before.get(field).to_vec();
                for value in &new {
                    if !expected.contains(value) {
                        expected.push(Arc::clone(value));
                    }
                }
                prop_assert_eq!(after.get(field), &*expected);
                prop_assert_eq!(without(after, field), without(before, field));
            }
        }

        #[test]
        fn an_other_name_goes_only_if_it_held_the_values_of_a_field_that_changes(
            field in any_values(),
            other in any_values(),
            new in any_values(),
        ) {
            let pairs: Vec<_> = field
                .iter()
                .map(|value| ("TOTALTRACKS", &**value))
                .chain(other.iter().map(|value| ("TRACKTOTAL", &**value)))
                .collect();
            let files = [("a".to_owned(), tags(&pairs))];
            let mut edits = TagEdits::default();
            edits.set("TOTALTRACKS".into(), new.clone());

            let set = selection(&borrowed(&files)).plan(&edits);

            let expected = if field != new && other == field {
                &[][..]
            } else {
                &other[..]
            };
            prop_assert_eq!(after(&files, &set)[0].get("TRACKTOTAL"), expected);
        }

        #[test]
        fn setting_a_same_field_to_its_own_values_changes_nothing(
            files in any_files(),
            pick in any::<prop::sample::Index>(),
        ) {
            let selection = selection(&borrowed(&files));
            let agreed: Vec<_> = selection
                .fields()
                .iter()
                .filter_map(|(name, state)| match state {
                    FieldState::Same(values) => Some((name, values)),
                    FieldState::Mixed => None,
                })
                .collect();
            let (name, values) = agreed[pick.index(agreed.len())];
            let mut edits = TagEdits::default();
            edits.set(name.clone(), values.to_vec());

            prop_assert!(selection.plan(&edits).is_empty());
        }
    }
}
