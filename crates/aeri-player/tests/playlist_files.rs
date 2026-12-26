//! Playlists as files: importing an M3U or M3U8, exporting one, and never overwriting unasked
//!.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};

    use aeri_core::Source;
    use aeri_engine::FakeSink;
    use aeri_player::{Player, PlayerError, PlaylistId};
    use tempfile::TempDir;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures")
            .join(name)
    }

    /// A player over a temporary database, and a directory for music and playlists.
    struct World {
        directory: TempDir,
        player: Player,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let player = Player::with_fake_sink(sink, 1, &directory.path().join("library.db"))
                .expect("the player opens");
            fs_err::create_dir(directory.path().join("music")).expect("a directory");
            Self { directory, player }
        }

        /// The music directory as the library will name it: resolved.
        fn music(&self) -> PathBuf {
            fs_err::canonicalize(self.directory.path().join("music")).expect("it exists")
        }

        fn copy(&self, fixture_name: &str, to: &str) -> PathBuf {
            let path = self.music().join(to);
            fs_err::copy(fixture(fixture_name), &path).expect("the fixture is copied");
            path
        }

        fn playlist(&self, id: PlaylistId) -> Vec<Source> {
            self.player
                .subscribe()
                .borrow()
                .playlists
                .iter()
                .find(|list| list.id() == id)
                .expect("the playlist exists")
                .entries()
                .iter()
                .map(|entry| entry.track.source.clone())
                .collect()
        }
    }

    #[tokio::test]
    async fn importing_makes_a_playlist_named_after_the_file_from_the_paths_it_lists() {
        let world = World::new();
        let first = world.copy("id3v23-utf16.mp3", "a.mp3");
        world.copy("no-tags.flac", "b.flac");
        let list = world.music().join("Road Trip.m3u8");
        fs_err::write(
            &list,
            "#EXTM3U\n#EXTINF:1,x\na.mp3\n\nhttp://example.com/x.mp3\nb.flac\n",
        )
        .expect("the playlist is written");

        let imported = world.player.import_m3u(&list).await.expect("imports");

        let state = world.player.subscribe().borrow().clone();
        let made = state
            .playlists
            .iter()
            .find(|candidate| candidate.id() == imported.playlist)
            .expect("the playlist exists");
        assert_eq!(made.name(), "Road Trip");
        assert_eq!(imported.entries.len(), 2);
        assert_eq!(made.entries()[0].track.source, Source::File(first));
        assert!(made.entries()[0].track.tags.title().is_some());
    }

    #[tokio::test]
    async fn a_relative_path_in_a_playlist_is_taken_from_the_playlists_own_directory() {
        let world = World::new();
        fs_err::create_dir(world.music().join("sub")).expect("a directory");
        let song = world.copy("no-tags.flac", "sub/s.flac");
        let list = world.music().join("sub/../list.m3u");
        fs_err::write(&list, "sub/s.flac\n").expect("the playlist is written");

        let imported = world.player.import_m3u(&list).await.expect("imports");

        assert_eq!(world.playlist(imported.playlist), [Source::File(song)]);
    }

    #[tokio::test]
    async fn a_playlist_that_is_not_there_is_an_io_error() {
        let world = World::new();

        let missing = world
            .player
            .import_m3u(&world.music().join("nope.m3u"))
            .await;

        assert!(matches!(missing, Err(PlayerError::Io(_))), "{missing:?}");
        assert_eq!(world.player.subscribe().borrow().playlists.len(), 0);
    }

    #[tokio::test]
    async fn a_file_that_is_not_named_as_a_playlist_is_refused() {
        let world = World::new();
        let text = world.music().join("list.txt");
        fs_err::write(&text, "a.flac\n").expect("written");

        let refused = world.player.import_m3u(&text).await;

        assert!(
            matches!(&refused, Err(PlayerError::NotAPlaylist(path)) if *path == text),
            "{refused:?}"
        );
        assert_eq!(world.player.subscribe().borrow().playlists.len(), 0);
    }

    #[tokio::test]
    async fn a_url_and_a_line_that_is_not_utf8_are_left_out_of_an_import_and_named() {
        let world = World::new();
        let list = world.music().join("mix.m3u");
        fs_err::write(
            &list,
            b"a.flac\nhttp://example.com/x.mp3\nse\xf1or.flac\nb.mp3\n",
        )
        .expect("written");

        let imported = world.player.import_m3u(&list).await.expect("imports");

        assert_eq!(imported.entries.len(), 2);
        let left_out: Vec<_> = imported.left_out.iter().map(|line| line.number).collect();
        assert_eq!(left_out, [2, 3]);
    }

    async fn playlist_of(world: &World, files: &[PathBuf]) -> PlaylistId {
        let list = world
            .player
            .create_playlist("mix".to_owned())
            .await
            .expect("runs");
        world
            .player
            .append(list, files.to_vec())
            .await
            .expect("appends");
        list
    }

    #[tokio::test]
    async fn exporting_then_importing_gives_back_the_same_sources() {
        let world = World::new();
        let files = vec![
            world.copy("id3v23-utf16.mp3", "a.mp3"),
            world.copy("no-tags.flac", "b.flac"),
        ];
        let list = playlist_of(&world, &files).await;
        let to = world.music().join("mix.m3u8");

        let exported = world.player.export_m3u(list, &to, false).expect("exports");
        let imported = world.player.import_m3u(&to).await.expect("imports");

        assert_eq!(exported.written, 2);
        assert_eq!(exported.skipped.len(), 0);
        let text = fs_err::read_to_string(&to).expect("the file is there");
        assert!(text.starts_with("#EXTM3U\n#EXTINF:"), "{text}");
        assert!(text.contains("\na.mp3\n"), "{text}");
        assert_eq!(
            world.playlist(imported.playlist),
            files.into_iter().map(Source::File).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn an_existing_file_is_not_overwritten_unless_told() {
        let world = World::new();
        let list = playlist_of(&world, &[world.copy("no-tags.flac", "b.flac")]).await;
        let to = world.music().join("mix.m3u8");
        fs_err::write(&to, "precious").expect("written");

        let refused = world.player.export_m3u(list, &to, false);

        assert!(
            matches!(&refused, Err(PlayerError::Exists(path)) if path.ends_with("mix.m3u8")),
            "{refused:?}"
        );
        assert_eq!(fs_err::read_to_string(&to).expect("read"), "precious");

        world
            .player
            .export_m3u(list, &to, true)
            .expect("overwrites when told");
        assert!(
            fs_err::read_to_string(&to)
                .expect("read")
                .starts_with("#EXTM3U")
        );
    }

    #[tokio::test]
    async fn a_failed_export_leaves_no_stray_file_behind() {
        let world = World::new();
        let list = playlist_of(&world, &[world.copy("no-tags.flac", "b.flac")]).await;
        let to = world.music().join("mix.m3u8");
        fs_err::write(&to, "precious").expect("written");

        world
            .player
            .export_m3u(list, &to, false)
            .expect_err("refused");

        let names: Vec<_> = fs_err::read_dir(world.music())
            .expect("listed")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[tokio::test]
    async fn entries_that_cannot_be_written_are_reported_not_hidden() {
        let world = World::new();
        let odd = world.music().join(" leading.flac");
        fs_err::copy(fixture("no-tags.flac"), &odd).expect("copied");
        let fine = world.copy("no-tags.mp3", "fine.mp3");
        let list = playlist_of(&world, &[odd.clone(), fine]).await;

        let exported = world
            .player
            .export_m3u(list, &world.music().join("mix.m3u8"), false)
            .expect("exports");

        assert_eq!(exported.written, 1);
        assert_eq!(exported.skipped, [Source::File(odd)]);
    }

    #[tokio::test]
    async fn exporting_a_playlist_that_does_not_exist_is_a_sequence_error() {
        let world = World::new();
        let other = World::new();
        let stranger = other
            .player
            .create_playlist("x".to_owned())
            .await
            .expect("runs");

        let result = world
            .player
            .export_m3u(stranger, &world.music().join("x.m3u8"), false);

        assert!(
            matches!(result, Err(PlayerError::Sequence(_))),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn exporting_into_a_directory_that_does_not_exist_is_an_io_error() {
        let world = World::new();
        let list = world
            .player
            .create_playlist("x".to_owned())
            .await
            .expect("runs");

        let result =
            world
                .player
                .export_m3u(list, &world.directory.path().join("nowhere/x.m3u8"), false);

        assert!(matches!(result, Err(PlayerError::Io(_))), "{result:?}");
    }

    #[tokio::test]
    async fn exporting_to_a_bare_file_name_writes_in_the_current_directory() {
        let world = World::new();
        let list = world
            .player
            .create_playlist("x".to_owned())
            .await
            .expect("runs");
        let name = format!("aeri-test-{}.m3u8", std::process::id());

        let result = world.player.export_m3u(list, Path::new(&name), false);
        let _ = fs_err::remove_file(&name);

        assert!(result.is_ok(), "{result:?}");
    }
}
