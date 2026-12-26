//! Putting a copy of the database back, through the player's own functions.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::Path;

    use aeri_engine::FakeSink;
    use aeri_player::{CopyReason, Player, PlayerError, RestoreError, copies, restore};

    fn open(database: &Path) -> Result<Player, PlayerError> {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        Player::with_fake_sink(sink, 7, database)
    }

    fn playlists(player: &Player) -> Vec<String> {
        player
            .subscribe()
            .borrow()
            .playlists
            .iter()
            .map(|playlist| playlist.name().to_owned())
            .collect()
    }

    /// A database whose only copy, made by restoring over it, holds the playlist `mine`.
    async fn database_with_a_copy(directory: &Path) -> std::path::PathBuf {
        let database = directory.join("library.db");
        let player = open(&database).expect("the player opens");
        player
            .create_playlist("mine".to_owned())
            .await
            .expect("the playlist is created");
        drop(player);
        let spare = directory.join("spare.db");
        fs_err::copy(&database, &spare).expect("copied");
        restore(&database, &spare).expect("it restores");
        database
    }

    #[tokio::test]
    async fn a_deleted_playlist_is_back_after_a_restore_and_gone_after_undoing_it() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = database_with_a_copy(directory.path()).await;
        let copy = copies(&database).expect("listed").remove(0);
        assert_eq!(copy.reason, CopyReason::Restore);
        let player = open(&database).expect("the player opens");
        let mine = player.subscribe().borrow().playlists[0].id();
        player.delete_playlist(mine).await.expect("deleted");
        drop(player);

        let restored = restore(&database, Path::new(&copy.name)).expect("it restores");

        assert_eq!(playlists(&open(&database).expect("opens")), ["mine"]);
        restore(&database, &restored.kept.expect("kept")).expect("it restores");
        assert_eq!(playlists(&open(&database).expect("opens")), [""; 0]);
    }

    #[tokio::test]
    async fn a_restore_is_refused_while_a_player_has_the_database() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = database_with_a_copy(directory.path()).await;
        let copy = copies(&database).expect("listed").remove(0);
        let player = open(&database).expect("the player opens");

        let refused = restore(&database, &copy.path).expect_err("it is in use");

        assert!(matches!(refused, PlayerError::InUse { .. }), "{refused:?}");
        assert!(!refused.restore_may_help());
        drop(player);
    }

    #[test]
    fn a_database_that_cannot_be_opened_is_one_a_restore_may_help() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        fs_err::write(&database, "not a database").expect("written");

        let error = open(&database).expect_err("it is not a database");

        assert!(error.restore_may_help(), "{error:?}");
    }

    #[test]
    fn a_refusal_says_why_without_a_second_layer() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");

        let error = restore(&database, Path::new("nowhere.db")).expect_err("there is no copy");

        assert!(
            matches!(error, PlayerError::Restore(RestoreError::Unreadable { .. })),
            "{error:?}"
        );
        assert!(error.to_string().contains("nowhere.db"), "{error}");
    }
}
