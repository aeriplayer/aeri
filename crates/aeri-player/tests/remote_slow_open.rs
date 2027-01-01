//! An open that takes long holds up no other command, and replaces nothing opened after it.
//!
//! It makes a pipe with `mkfifo`, so it is a test binary of its own: a process started while
//! another test drops a player can hold that player's lock a moment longer.

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::thread;

    use aeri_core::Volume;
    use aeri_engine::FakeSink;
    use aeri_player::{
        Listener, Player, RemoteCommand, RemoteOpened, RemotePlay, remote_play, remote_queue,
        send_command,
    };
    use tokio::task::JoinHandle;

    #[test]
    fn a_command_sent_while_files_are_being_opened_is_answered_first() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        sink.observer().hold();
        let player = Player::with_fake_sink_opening(sink, 7, &database, aeri_engine::open_file)
            .expect("the player opens");
        let _listener = Listener::start(player).expect("the player listens");
        let song = directory.path().join("song.flac");
        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac"),
            &song,
        )
        .expect("the fixture is copied");
        // Reading a pipe waits for somebody to write to it, as a huge folder waits for its disk.
        let pipe = directory.path().join("list.m3u8");
        let made = Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "{made}");
        let request = RemotePlay {
            paths: vec![pipe.clone()],
            order: None,
            volume: None,
            replay_gain: None,
            format: "<{filename}>".to_owned(),
            escape_values: false,
        };
        let to_opener = database.clone();
        let opening = thread::Builder::new()
            .name("test-opener".into())
            .spawn(move || remote_play(&to_opener, &request))
            .expect("the thread starts");
        // Opening a pipe to write returns once it is open to be read.
        let mut held = fs_err::OpenOptions::new()
            .write(true)
            .open(&pipe)
            .expect("it is being read");

        send_command(&database, RemoteCommand::Stop).expect("answered");

        assert!(!opening.is_finished(), "the open ended first");
        writeln!(held, "{}", song.display()).expect("written");
        drop(held);
        let opened = opening.join().expect("no panic").expect("answered");
        assert_eq!(opened.outcome, Ok(Some("<song>".to_owned())));
    }

    #[test]
    fn quitting_does_not_wait_for_what_another_aeri_sent_to_be_listed() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let pipe = pipe(directory.path());
        let listener = Listener::start(open(directory.path())).expect("the player listens");
        let paths = vec![pipe.clone()];
        let sender = thread::Builder::new()
            .name("test-sender".into())
            .spawn(move || remote_queue(&database, &paths))
            .expect("the thread starts");
        // Never written to: the listing is still under way when the listener goes.
        let held = fs_err::OpenOptions::new()
            .write(true)
            .open(&pipe)
            .expect("it is being read");

        drop(listener);

        let answer = sender.join().expect("no panic").expect("answered");
        assert_eq!(
            answer.outcome,
            Err("cannot queue: aeri was closed, so nothing was queued".to_owned())
        );
        drop(held);
    }

    #[tokio::test]
    async fn an_open_overtaken_while_it_was_read_changes_nothing() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let earlier = put(directory.path(), "earlier.flac");
        let later = put(directory.path(), "later.flac");
        let pipe = pipe(directory.path());
        let player = open(directory.path());
        let slow = tokio::spawn({
            let (player, pipe) = (player.clone(), pipe.clone());
            async move { player.play_paths(player.open_turn(), vec![pipe]).await }
        });
        let held = held_open(pipe).await;

        let quick = player
            .play_paths(player.open_turn(), vec![later.clone()])
            .await;
        quick.outcome.expect("it plays");
        write_to(held, &earlier);
        slow.await.expect("no panic").outcome.expect("it is done");

        assert_eq!(files_of(&player), [later]);
    }

    #[tokio::test]
    async fn an_open_that_fails_does_not_stop_an_earlier_one_still_being_read() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let earlier = put(directory.path(), "earlier.flac");
        let pipe = pipe(directory.path());
        let player = open(directory.path());
        let slow = tokio::spawn({
            let (player, pipe) = (player.clone(), pipe.clone());
            async move { player.play_paths(player.open_turn(), vec![pipe]).await }
        });
        let held = held_open(pipe).await;

        let missing = directory.path().join("missing.flac");
        let quick = player.play_paths(player.open_turn(), vec![missing]).await;
        quick.outcome.expect_err("it is not there");
        write_to(held, &earlier);
        slow.await.expect("no panic").outcome.expect("it plays");

        assert_eq!(files_of(&player), [earlier]);
    }

    /// As `aeri play` and a second `aeri-gui` ask the one that is running.
    #[tokio::test]
    async fn what_another_aeri_asked_for_first_neither_replaces_nor_sets_anything() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let earlier = put(directory.path(), "earlier.flac");
        let later = put(directory.path(), "later.flac");
        let pipe = pipe(directory.path());
        let player = open(directory.path());
        let volume = player.subscribe().borrow().volume;
        let _listener = Listener::start(player.clone()).expect("the player listens");
        let slow = sent(directory.path(), pipe.clone(), Some(Volume::from_db(-20.0)));
        let held = held_open(pipe).await;

        let quick = sent(directory.path(), later.clone(), None);
        quick.await.expect("no panic").outcome.expect("it plays");
        write_to(held, &earlier);
        slow.await.expect("no panic").outcome.expect("it is done");

        assert_eq!(files_of(&player), [later]);
        assert_eq!(player.subscribe().borrow().volume, volume);
    }

    fn sent(directory: &Path, path: PathBuf, volume: Option<Volume>) -> JoinHandle<RemoteOpened> {
        let database = directory.join("library.db");
        let request = RemotePlay {
            paths: vec![path],
            order: None,
            volume,
            replay_gain: None,
            format: "<{filename}>".to_owned(),
            escape_values: false,
        };
        tokio::task::spawn_blocking(move || remote_play(&database, &request).expect("answered"))
    }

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

    fn put(directory: &Path, name: &str) -> PathBuf {
        let path = directory.join(name);
        fs_err::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures/no-tags.flac"),
            &path,
        )
        .expect("the fixture is copied");
        // As the library names it.
        fs_err::canonicalize(path).expect("it is there")
    }

    /// A playlist that is read only as it is written.
    fn pipe(directory: &Path) -> PathBuf {
        let pipe = directory.join("list.m3u8");
        let made = Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "{made}");
        pipe
    }

    /// Returns once `pipe` is being read.
    async fn held_open(pipe: PathBuf) -> fs_err::File {
        tokio::task::spawn_blocking(move || {
            fs_err::OpenOptions::new()
                .write(true)
                .open(pipe)
                .expect("it is being read")
        })
        .await
        .expect("no panic")
    }

    fn write_to(mut pipe: fs_err::File, listed: &Path) {
        writeln!(pipe, "{}", listed.display()).expect("written");
    }

    /// The files of every playlist.
    fn files_of(player: &Player) -> Vec<PathBuf> {
        player
            .subscribe()
            .borrow()
            .playlists
            .iter()
            .flat_map(|list| list.entries())
            .filter_map(|entry| entry.track.source.file().map(Path::to_owned))
            .collect()
    }
}
