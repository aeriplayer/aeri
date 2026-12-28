//! Files, folders and playlists that are opened to play at once.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};

    use aeri_core::{PlaybackOrder, ReplayGainMode, Volume};
    use aeri_engine::FakeSink;
    use aeri_player::{Modes, OpenPathsError, Player, PlayerError};

    fn open(directory: &Path) -> Player {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        sink.observer().hold();
        Player::with_fake_sink_opening(
            sink,
            7,
            &directory.join("library.db"),
            aeri_engine::open_file,
        )
        .expect("the player opens")
    }

    /// Copies a fixture to `to` in `directory`.
    fn put(directory: &Path, to: &str) -> PathBuf {
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/no-tags.flac");
        let path = directory.join(to);
        fs_err::create_dir_all(path.parent().expect("it is in a directory")).expect("made");
        fs_err::copy(from, &path).expect("the fixture is copied");
        // As the library names it.
        fs_err::canonicalize(path).expect("it is there")
    }

    /// Each playlist's name and the names of its files.
    fn playlists(player: &Player) -> Vec<(String, Vec<String>)> {
        player
            .subscribe()
            .borrow()
            .playlists
            .iter()
            .map(|list| {
                let files = list
                    .entries()
                    .iter()
                    .filter_map(|entry| entry.track.source.file()?.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .collect();
                (list.name().to_owned(), files)
            })
            .collect()
    }

    fn heard(player: &Player) -> Option<PathBuf> {
        let state = player.subscribe().borrow().clone();
        let track = state.track(state.current.as_ref()?)?;
        track.source.file().map(Path::to_owned)
    }

    fn named(name: &str, files: &[&str]) -> (String, Vec<String>) {
        (
            name.to_owned(),
            files.iter().map(|&file| file.to_owned()).collect(),
        )
    }

    #[tokio::test]
    async fn what_is_opened_replaces_the_playlist_play_and_starts() {
        let directory = tempfile::tempdir().expect("a directory");
        let first = put(directory.path(), "first.flac");
        let second = put(directory.path(), "album/second.flac");
        let player = open(directory.path());
        player
            .create_playlist("other".to_owned())
            .await
            .expect("runs");

        let opening = player
            .play_paths(player.open_turn(), vec![first.clone()])
            .await;
        opening.outcome.expect("it plays");
        assert_eq!(heard(&player), Some(first));

        let opening = player
            .play_paths(player.open_turn(), vec![directory.path().join("album")])
            .await;

        opening.outcome.expect("it plays");
        assert_eq!(heard(&player), Some(second));
        assert_eq!(
            playlists(&player),
            [named("other", &[]), named("play", &["second.flac"])]
        );
    }

    #[tokio::test]
    async fn two_opens_at_once_make_one_playlist_of_one_of_them() {
        let directory = tempfile::tempdir().expect("a directory");
        let first = put(directory.path(), "first.flac");
        let second = put(directory.path(), "second.flac");
        let player = open(directory.path());

        let (one, two) = tokio::join!(
            player.play_paths(player.open_turn(), vec![first]),
            player.play_paths(player.open_turn(), vec![second]),
        );

        one.outcome.expect("it plays");
        two.outcome.expect("it plays");
        let lists = playlists(&player);
        assert_eq!(lists.len(), 1, "{lists:?}");
        assert_eq!(lists[0].1.len(), 1, "{lists:?}");
    }

    #[tokio::test]
    async fn a_path_that_is_not_there_changes_nothing() {
        let directory = tempfile::tempdir().expect("a directory");
        let first = put(directory.path(), "first.flac");
        let player = open(directory.path());
        player
            .play_paths(player.open_turn(), vec![first.clone()])
            .await
            .outcome
            .expect("it plays");

        let opening = player
            .play_paths(
                player.open_turn(),
                vec![directory.path().join("missing.flac")],
            )
            .await;

        let refused = opening.outcome.expect_err("it is not there");
        assert!(matches!(refused, OpenPathsError::LeftOut(_)), "{refused:?}");
        assert_eq!(heard(&player), Some(first));
    }

    #[tokio::test]
    async fn no_paths_leave_the_playlist_as_it_was() {
        let directory = tempfile::tempdir().expect("a directory");
        let first = put(directory.path(), "first.flac");
        let player = open(directory.path());
        player
            .play_paths(player.open_turn(), vec![first])
            .await
            .outcome
            .expect("it plays");

        let refused = player
            .play_paths(player.open_turn(), Vec::new())
            .await
            .outcome
            .expect_err("nothing was named");

        assert!(
            matches!(refused, OpenPathsError::Player(PlayerError::NothingToPlay)),
            "{refused:?}"
        );
        assert_eq!(playlists(&player), [named("play", &["first.flac"])]);
    }

    #[tokio::test]
    async fn what_is_left_out_of_a_playlist_file_is_reported_and_the_rest_plays() {
        let directory = tempfile::tempdir().expect("a directory");
        let first = put(directory.path(), "first.flac");
        let list = directory.path().join("list.m3u8");
        fs_err::write(&list, "http://example.com/stream\nfirst.flac\n").expect("written");
        let player = open(directory.path());

        let opening = player.play_paths(player.open_turn(), vec![list]).await;

        opening.outcome.expect("it plays");
        assert_eq!(opening.left_out.len(), 1, "{:?}", opening.left_out);
        assert_eq!(heard(&player), Some(first));
    }

    #[tokio::test]
    async fn a_folder_with_nothing_to_play_is_refused_and_named() {
        let directory = tempfile::tempdir().expect("a directory");
        fs_err::create_dir(directory.path().join("empty")).expect("made");
        let player = open(directory.path());

        let refused = player
            .play_paths(player.open_turn(), vec![directory.path().join("empty")])
            .await
            .outcome
            .expect_err("it is empty");

        assert!(
            refused.to_string().starts_with("no playable files in "),
            "{refused}"
        );
        assert_eq!(playlists(&player), []);
    }

    /// As `aeri play` with flags and no files.
    #[tokio::test]
    async fn modes_are_set_with_nothing_opened() {
        let directory = tempfile::tempdir().expect("a directory");
        let player = open(directory.path());
        let modes = Modes {
            order: Some(PlaybackOrder::Shuffle),
            volume: Some(Volume::from_db(-20.0)),
            replay_gain: Some(ReplayGainMode::Album),
        };

        player.set_modes(modes).await.expect("they are set");

        let state = player.subscribe().borrow().clone();
        let set = Modes {
            order: Some(state.order),
            volume: Some(state.volume),
            replay_gain: Some(state.replay_gain),
        };
        assert_eq!(set, modes);
        assert_eq!(playlists(&player), []);
    }
}
