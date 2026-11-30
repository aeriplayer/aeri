//! One player per database (ADR 0049).

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::Path;

    use aeri_engine::FakeSink;
    use aeri_player::{Player, PlayerError};

    fn open(database: &Path) -> Result<Player, PlayerError> {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        Player::with_fake_sink(sink, 7, database)
    }

    #[test]
    fn a_second_player_on_one_database_is_refused_and_names_it() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let first = open(&database).expect("the first player opens");

        let refused = open(&database).expect_err("the second player is refused");

        assert!(
            matches!(&refused, PlayerError::InUse { database: named } if *named == database),
            "{refused:?}"
        );
        assert!(refused.to_string().contains("library.db"), "{refused}");
        drop(first);
    }

    #[test]
    fn the_database_can_be_opened_again_once_its_player_is_dropped() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");

        drop(open(&database).expect("the first player opens"));

        drop(open(&database).expect("the second player opens"));
    }

    #[test]
    fn a_clone_keeps_the_database_held() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let first = open(&database).expect("the first player opens");
        let clone = first.clone();

        drop(first);

        assert!(matches!(open(&database), Err(PlayerError::InUse { .. })));
        drop(clone);
        drop(open(&database).expect("the database is free"));
    }

    #[tokio::test]
    async fn a_player_dropped_right_after_an_edit_leaves_it_for_the_next_one() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let player = open(&database).expect("the player opens");
        player
            .create_playlist("just now".to_owned())
            .await
            .expect("the playlist is created");

        drop(player);
        let next = open(&database).expect("the next player opens at once");

        let names: Vec<String> = next
            .subscribe()
            .borrow()
            .playlists
            .iter()
            .map(|playlist| playlist.name().to_owned())
            .collect();
        assert_eq!(names, ["just now"]);
    }

    #[test]
    fn a_failed_open_does_not_keep_the_database_held() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        fs_err::create_dir(&database).expect("a directory stands where the database should be");

        let first = open(&database).expect_err("a directory is not a database");
        let second = open(&database).expect_err("it still is not");

        assert!(!matches!(first, PlayerError::InUse { .. }), "{first:?}");
        assert!(!matches!(second, PlayerError::InUse { .. }), "{second:?}");
    }
}
