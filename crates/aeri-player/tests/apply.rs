//! A change set, checked and written through the player.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::Path;
    use std::sync::Arc;

    use aeri_core::{FieldName, FileChange, Tags};
    use aeri_engine::FakeSink;
    use aeri_library::read_track;
    use aeri_player::{ChangeSet, FileStamp, Player};

    #[tokio::test]
    async fn a_checked_change_set_is_written() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("a.flac");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/no-tags.flac");
        fs_err::copy(fixture, &file).expect("the fixture is copied");
        let stamp =
            FileStamp::of(&fs_err::metadata(&file).expect("it is there")).expect("it has a time");
        let before = read_track(&file).expect("it reads").track.tags;
        let after: Tags = std::iter::once((FieldName::from("TITLE"), Arc::from("New"))).collect();
        let change =
            FileChange::tags(file.clone(), stamp, before, after.clone()).expect("the tags differ");
        let changes = Arc::new(ChangeSet::new([change]).expect("one file"));
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        let player = Player::with_fake_sink(sink, 7, &directory.path().join("library.db"))
            .expect("the player opens");

        let checked = player
            .check(Arc::clone(&changes))
            .await
            .expect("it is checked");
        let report = player.apply(changes).await.expect("it is written");

        assert!(checked.passed());
        assert_eq!(report.applied.len(), 1);
        assert_eq!(read_track(&file).expect("it reads").track.tags, after);
    }
}
