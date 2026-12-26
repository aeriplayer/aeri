//! What files, folders and M3U files hold: what is read, in what order, and what is left out.

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use aeri_player::{LeftOut, PathKind, PathRead, SkipReason, read_paths};

    /// A temporary directory, removed when it goes out of scope.
    struct Tree(tempfile::TempDir);

    impl Tree {
        fn new() -> Self {
            Self(tempfile::tempdir().expect("the temporary directory is created"))
        }

        fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
            let path = self.at(name);
            if let Some(parent) = path.parent() {
                fs_err::create_dir_all(parent).expect("the parent is created");
            }
            fs_err::write(&path, contents).expect("the file is written");
            path
        }

        fn dir(&self, name: &str) -> PathBuf {
            let path = self.at(name);
            fs_err::create_dir_all(&path).expect("the directory is created");
            path
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }
    }

    async fn read(inputs: &[PathBuf]) -> Vec<Result<PathRead, LeftOut>> {
        read_paths(inputs.to_vec()).await.expect("the reader runs")
    }

    /// The one input, which is expected to be read.
    async fn read_one(input: PathBuf) -> PathRead {
        read(&[input])
            .await
            .pop()
            .expect("one result for one input")
            .expect("the input is read")
    }

    /// The one input, which is expected to be left out.
    async fn refused(input: PathBuf) -> LeftOut {
        read(&[input])
            .await
            .pop()
            .expect("one result for one input")
            .expect_err("the input is left out")
    }

    #[tokio::test]
    async fn an_audio_file_is_read_as_itself() {
        let tree = Tree::new();
        let song = tree.file("a.FLAC", b"");

        let found = read_one(song.clone()).await;

        assert_eq!(found.kind, PathKind::File);
        assert_eq!(found.files, [song]);
        assert!(found.left_out.is_empty(), "{:?}", found.left_out);
    }

    #[tokio::test]
    async fn a_file_that_is_neither_audio_nor_a_playlist_is_left_out() {
        let tree = Tree::new();
        let odd = tree.file("noise.xyz", b"");

        let left = refused(odd.clone()).await;

        assert!(
            matches!(&left, LeftOut::NotAudio(path) if *path == odd),
            "{left:?}"
        );
    }

    #[tokio::test]
    async fn a_path_that_does_not_exist_is_left_out_with_the_reason() {
        let tree = Tree::new();
        let missing = tree.at("gone.flac");

        let left = refused(missing.clone()).await;

        assert!(
            matches!(&left, LeftOut::Unreadable { path, source }
                if *path == missing && source.kind() == std::io::ErrorKind::NotFound),
            "{left:?}"
        );
    }

    #[tokio::test]
    async fn a_folder_gives_its_audio_files_sorted_by_path_at_any_depth() {
        let tree = Tree::new();
        let (a2, a1) = (tree.file("a/02.MP3", b""), tree.file("a/01.flac", b""));
        let deep = tree.file("b/c/03.Flac", b"");
        let top = tree.file("00.flac", b"");
        tree.file("a/cover.jpg", b"");
        tree.file("notes.txt", b"");
        tree.file("list.m3u", b"00.flac\n");

        let found = read_one(tree.0.path().to_path_buf()).await;

        assert_eq!(found.kind, PathKind::Folder);
        assert_eq!(found.files, [top, a1, a2, deep]);
        assert!(found.left_out.is_empty(), "{:?}", found.left_out);
    }

    #[tokio::test]
    async fn each_input_has_its_own_result_in_the_order_given() {
        let tree = Tree::new();
        let later = tree.file("z.flac", b"");
        let one = tree.file("album/1.flac", b"");
        let two = tree.file("album/2.flac", b"");
        let odd = tree.file("odd.txt", b"");
        let first = tree.file("m.mp3", b"");

        let found = read(&[later.clone(), tree.at("album"), odd, first.clone()]).await;

        let files: Vec<_> = found
            .into_iter()
            .map(|result| result.map(|read| read.files).ok())
            .collect();
        assert_eq!(
            files,
            [
                Some(vec![later]),
                Some(vec![one, two]),
                None,
                Some(vec![first])
            ]
        );
    }

    #[tokio::test]
    async fn a_playlist_gives_the_paths_it_lists_resolved_against_its_own_directory() {
        let tree = Tree::new();
        let list = tree.file(
            "lists/mix.M3U",
            b"\xef\xbb\xbf#EXTM3U\r\none.flac\r\n../two.mp3\r\n",
        );

        let found = read_one(list).await;

        assert_eq!(found.kind, PathKind::Playlist);
        assert_eq!(
            found.files,
            [
                tree.at("lists").join("one.flac"),
                tree.at("lists").join("../two.mp3"),
            ]
        );
    }

    #[tokio::test]
    async fn a_url_and_a_line_that_is_not_utf8_are_left_out_and_named() {
        let tree = Tree::new();
        let list = tree.file(
            "mix.m3u8",
            b"a.flac\nhttp://example.com/x.mp3\nse\xf1or.flac\nb.flac\n",
        );

        let found = read_one(list.clone()).await;

        assert_eq!(found.files, [tree.at("a.flac"), tree.at("b.flac")]);
        let named: Vec<_> = found
            .left_out
            .iter()
            .map(|left| match left {
                LeftOut::Line { playlist, line } => {
                    assert_eq!(*playlist, list);
                    (line.number, line.reason)
                }
                other => panic!("not a line: {other:?}"),
            })
            .collect();
        assert_eq!(named, [(2, SkipReason::Url), (3, SkipReason::NotUtf8)]);
    }

    #[tokio::test]
    async fn what_is_left_out_says_where_and_why() {
        let tree = Tree::new();
        let list = tree.file("mix.m3u", b"http://example.com/x.mp3\n");

        let found = read_one(list.clone()).await;

        assert_eq!(
            found.left_out[0].to_string(),
            format!(
                "{}: line 1 is a URL, which aeri cannot play: http://example.com/x.mp3",
                list.display()
            )
        );
    }

    #[tokio::test]
    async fn relative_inputs_give_absolute_paths() {
        let found = read_one(PathBuf::from("tests/fixtures/basic.m3u")).await;

        assert!(
            found.files.iter().all(|file| file.is_absolute()),
            "{:?}",
            found.files
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_to_files_are_followed_and_links_to_directories_and_to_nothing_are_not() {
        use fs_err::os::unix::fs::symlink;

        let tree = Tree::new();
        let real = tree.file("real/song.flac", b"");
        let search = tree.dir("search");
        let text = tree.file("real/notes.txt", b"");
        symlink(&real, search.join("linked.flac")).expect("the link is made");
        symlink(&text, search.join("linked.txt")).expect("the link is made");
        symlink(tree.at("real"), search.join("looped")).expect("the link is made");
        symlink(tree.at("nowhere.flac"), search.join("broken.flac")).expect("the link is made");
        symlink(&search, search.join("self")).expect("the link is made");

        let found = read_one(search.clone()).await;

        assert_eq!(found.files, [search.join("linked.flac")]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_that_cannot_be_listed_is_left_out_and_the_rest_is_read() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt as _;

        let tree = Tree::new();
        let song = tree.file("music/a.flac", b"");
        let locked = tree.dir("music/locked");
        fs_err::set_permissions(&locked, Permissions::from_mode(0o000)).expect("locked");

        let inside = read_one(tree.at("music")).await;
        let named = refused(locked.clone()).await;

        fs_err::set_permissions(&locked, Permissions::from_mode(0o755)).expect("unlocked");
        assert_eq!(inside.files, [song]);
        assert!(
            matches!(&inside.left_out[..], [LeftOut::Unreadable { path, .. }] if *path == locked),
            "{:?}",
            inside.left_out
        );
        assert!(
            matches!(&named, LeftOut::Unreadable { path, .. } if *path == locked),
            "{named:?}"
        );
    }
}
