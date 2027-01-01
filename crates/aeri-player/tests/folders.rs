//! The library folders never overlap: scanning inside one adds none, and scanning a parent
//! replaces those in it.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};

    use aeri_engine::FakeSink;
    use aeri_player::{Player, ScanReport};
    use tempfile::TempDir;

    /// A database and a music folder, both removed when it goes out of scope.
    struct World {
        directory: TempDir,
        player: Player,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            fs_err::create_dir(directory.path().join("music")).expect("the folder is made");
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let player = Player::with_fake_sink(sink, 7, &directory.path().join("library.db"))
                .expect("the player opens");
            Self { directory, player }
        }

        /// The path of `below` in the music folder, resolved as the library stores it.
        fn at(&self, below: &str) -> PathBuf {
            let music = fs_err::canonicalize(self.directory.path().join("music"))
                .expect("the folder resolves");
            music
                .components()
                .chain(Path::new(below).components())
                .collect()
        }

        fn put(&self, below: &str) -> PathBuf {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac");
            let path = self.at(below);
            fs_err::create_dir_all(path.parent().expect("a parent")).expect("the folder is made");
            fs_err::copy(fixture, &path).expect("the fixture is copied");
            path
        }

        async fn scan(&self, below: &str) -> ScanReport {
            self.player.scan(self.at(below)).await.expect("it scans")
        }

        fn folders(&self) -> Vec<PathBuf> {
            self.player.library().borrow().folders().to_vec()
        }

        fn tracks(&self) -> Vec<PathBuf> {
            let snapshot = self.player.library().borrow().clone();
            let mut paths: Vec<PathBuf> = snapshot
                .tracks()
                .iter()
                .filter_map(|track| track.source.file().map(Path::to_owned))
                .collect();
            paths.sort();
            paths
        }
    }

    #[tokio::test]
    async fn scanning_a_directory_inside_a_folder_updates_that_part_and_adds_no_folder() {
        let world = World::new();
        let gone_inside = world.put("rock/gone.flac");
        let gone_outside = world.put("jazz/gone.flac");
        world.scan("").await;
        fs_err::remove_file(&gone_inside).expect("removed");
        fs_err::remove_file(&gone_outside).expect("removed");
        let added = world.put("rock/new.flac");

        let report = world.scan("rock").await;

        assert_eq!((report.added + report.moved, report.unchanged), (1, 0));
        assert_eq!(world.folders(), [world.at("")]);
        // Only the part that was scanned is found to be missing.
        assert_eq!(world.tracks(), [gone_outside, added]);
    }

    #[tokio::test]
    async fn scanning_a_parent_replaces_the_folders_in_it_and_reads_no_unchanged_file_again() {
        let world = World::new();
        let first = world.put("jazz/a.flac");
        let second = world.put("rock/live/b.flac");
        world.scan("rock/live").await;
        world.scan("jazz").await;

        let report = world.scan("").await;

        assert_eq!((report.added, report.changed, report.unchanged), (0, 0, 2));
        assert_eq!(world.folders(), [world.at("")]);
        assert_eq!(world.tracks(), [first, second]);
    }

    #[tokio::test]
    async fn a_folder_is_not_inside_one_whose_name_begins_its_own() {
        let world = World::new();
        world.put("album/a.flac");
        world.put("album-live/b.flac");

        world.scan("album").await;
        world.scan("album-live").await;

        assert_eq!(world.folders(), [world.at("album"), world.at("album-live")]);
    }

    #[tokio::test]
    async fn a_parent_with_nothing_in_it_to_add_still_shows_in_place_of_its_folders() {
        let world = World::new();
        fs_err::create_dir(world.at("empty")).expect("the folder is made");
        world.scan("empty").await;

        world.scan("").await;

        assert_eq!(world.folders(), [world.at("")]);
    }
}
