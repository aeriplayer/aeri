//! An open that takes long holds up no other command.
//!
//! It makes a pipe with `mkfifo`, so it is a test binary of its own: a process started while
//! another test drops a player can hold that player's lock a moment longer.

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::num::NonZeroUsize;
    use std::path::Path;
    use std::process::Command;
    use std::thread;

    use aeri_engine::FakeSink;
    use aeri_player::{Listener, Player, RemoteCommand, RemotePlay, remote_play, send_command};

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
}
