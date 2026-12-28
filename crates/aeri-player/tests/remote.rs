//! A running player told what to do over its socket, as another `aeri` tells it.

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::num::NonZeroUsize;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    use aeri_core::{
        FieldName, PlaybackOrder, PlaybackState, Source, Tags, Track, Transport, Volume,
    };
    use aeri_engine::{FakeSink, FakeSinkObserver};
    use aeri_player::{
        Item, Listener, Player, RemoteCommand, RemoteError, RemoteStatus, Seek, VOLUME_STEP_DB,
        VolumeChange, read_request, remote_status, send_command,
    };
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn open(database: &Path) -> (Player, FakeSinkObserver) {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        let observer = sink.observer();
        observer.hold();
        let player = Player::with_fake_sink(sink, 7, database).expect("the player opens");
        (player, observer)
    }

    /// A player with two tracks to play, listening.
    struct Rig {
        directory: tempfile::TempDir,
        player: Player,
        observer: FakeSinkObserver,
        _listener: Listener,
    }

    impl Rig {
        fn database(&self) -> PathBuf {
            self.directory.path().join("library.db")
        }

        fn send(&self, command: RemoteCommand) -> Result<(), RemoteError> {
            send_command(&self.database(), command)
        }

        async fn transport_is(&self, wanted: Option<Transport>) {
            let mut playback = self.player.playback();
            let reached = playback.wait_for(|state| match state {
                PlaybackState::Active { transport, .. } => Some(*transport) == wanted,
                _ => wanted.is_none(),
            });
            timeout(PATIENCE, reached)
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {wanted:?}"))
                .expect("the engine is running");
        }

        /// The title of the track heard.
        fn current(&self) -> Option<String> {
            let state = self.player.subscribe().borrow().clone();
            let item: &Item = state.current.as_ref()?;
            let file = state.track(item)?.source.file()?;
            Some(file.display().to_string())
        }
    }

    async fn rig() -> Rig {
        let directory = tempfile::tempdir().expect("the directory is created");
        let (player, observer) = open(&directory.path().join("library.db"));
        let list = player
            .create_playlist("list".to_owned())
            .await
            .expect("the player is running");
        let tracks = ["sine.flac", "./sine.flac"]
            .map(|file| Arc::new(Track::new(Source::File(PathBuf::from(file)))));
        player
            .append_tracks(list, tracks.into())
            .await
            .expect("the playlist exists");
        let listener = Listener::start(player.clone()).expect("the player listens");
        Rig {
            directory,
            player,
            observer,
            _listener: listener,
        }
    }

    async fn playing() -> Rig {
        let rig = rig().await;
        rig.player.play().await.expect("the fixture plays");
        rig.observer.allow(5_000);
        rig.transport_is(Some(Transport::Playing)).await;
        rig
    }

    #[tokio::test]
    async fn pause_and_toggle_reach_the_player() {
        let rig = playing().await;

        rig.send(RemoteCommand::Pause).expect("pause is answered");
        rig.transport_is(Some(Transport::Paused)).await;
        rig.send(RemoteCommand::Pause).expect("a second pause too");
        rig.transport_is(Some(Transport::Paused)).await;
        rig.send(RemoteCommand::Toggle).expect("toggle is answered");
        rig.transport_is(Some(Transport::Playing)).await;
    }

    #[tokio::test]
    async fn next_previous_and_stop_reach_the_player() {
        let rig = playing().await;

        rig.send(RemoteCommand::Next).expect("next is answered");
        assert_eq!(rig.current().as_deref(), Some("./sine.flac"));
        rig.send(RemoteCommand::Previous)
            .expect("previous is answered");
        assert_eq!(rig.current().as_deref(), Some("sine.flac"));
        rig.send(RemoteCommand::Stop).expect("stop is answered");
        rig.transport_is(None).await;
    }

    impl Rig {
        /// Waits for the playback position to be `wanted`.
        async fn position_is(&self, wanted: Duration) {
            let mut playback = self.player.playback();
            let reached = playback.wait_for(
                |state| matches!(state, PlaybackState::Active { position, .. } if *position == wanted),
            );
            timeout(PATIENCE, reached)
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {wanted:?}"))
                .expect("the engine is running");
        }
    }

    #[tokio::test]
    async fn seek_moves_forward_back_and_to_a_position() {
        let rig = playing().await;
        rig.send(RemoteCommand::Pause).expect("pause is answered");
        let at = Duration::from_millis;

        for (seek, landed) in [
            (Seek::To(at(500)), at(500)),
            (Seek::Forward(at(200)), at(700)),
            (Seek::Back(at(600)), at(100)),
        ] {
            rig.send(RemoteCommand::Seek(seek))
                .expect("seek is answered");
            rig.position_is(landed).await;
        }
    }

    #[tokio::test]
    async fn volume_sets_a_level_and_steps_from_it() {
        let rig = rig().await;
        let heard = || rig.player.subscribe().borrow().volume;
        let send = |change| {
            rig.send(RemoteCommand::Volume(change))
                .expect("volume is answered");
        };

        send(VolumeChange::To(Volume::from_db(-6.0)));
        assert_eq!(heard(), Volume::from_db(-6.0));
        send(VolumeChange::Down);
        assert!((heard().db() + 8.0).abs() < 1e-3, "{}", heard().db());
        send(VolumeChange::Up);
        send(VolumeChange::Up);
        assert!((heard().db() + 4.0).abs() < 1e-3, "{}", heard().db());
        send(VolumeChange::To(Volume::SILENT));
        assert_eq!(heard(), Volume::SILENT);
    }

    #[tokio::test]
    async fn steps_that_overlap_all_count() {
        const STEPS: u8 = 8;
        let rig = rig().await;
        for round in 0..8 {
            rig.send(RemoteCommand::Volume(VolumeChange::To(Volume::from_db(
                -40.0,
            ))))
            .expect("volume is answered");

            let start = Barrier::new(usize::from(STEPS));
            std::thread::scope(|senders| {
                for _ in 0..STEPS {
                    senders.spawn(|| {
                        let database = rig.directory.path().join("library.db");
                        start.wait();
                        send_command(&database, RemoteCommand::Volume(VolumeChange::Up))
                            .expect("a step is answered");
                    });
                }
            });

            let heard = rig.player.subscribe().borrow().volume.db();
            let wanted = f32::from(STEPS).mul_add(VOLUME_STEP_DB, -40.0);
            assert!(
                (heard - wanted).abs() < 1e-3,
                "round {round}: {heard} dB after {STEPS} steps from -40 dB"
            );
        }
    }

    #[tokio::test]
    async fn order_reaches_the_player() {
        let rig = rig().await;

        for order in [
            PlaybackOrder::Shuffle,
            PlaybackOrder::RepeatTrack,
            PlaybackOrder::RepeatPlaylist,
            PlaybackOrder::Default,
        ] {
            rig.send(RemoteCommand::Order(order))
                .expect("order is answered");
            assert_eq!(rig.player.subscribe().borrow().order, order);
        }
    }

    const NAMED: &str = "{title}";

    impl Rig {
        fn status(&self, format: &str) -> RemoteStatus {
            remote_status(&self.database(), format, false).expect("status is answered")
        }
    }

    #[tokio::test]
    async fn status_says_what_is_heard_where_and_how() {
        let rig = playing().await;
        rig.send(RemoteCommand::Pause).expect("pause is answered");
        rig.send(RemoteCommand::Seek(Seek::To(Duration::from_millis(500))))
            .expect("seek is answered");
        rig.send(RemoteCommand::Order(PlaybackOrder::Shuffle))
            .expect("order is answered");
        rig.send(RemoteCommand::Volume(VolumeChange::To(Volume::SILENT)))
            .expect("volume is answered");

        let status = rig.status(NAMED);

        let heard = status.heard.expect("a track is loaded");
        // `title` falls back to the file name in the running aeri's own table.
        assert_eq!(heard.track, "sine");
        assert!(heard.paused);
        assert_eq!(heard.position, Duration::from_millis(500));
        assert_eq!(status.place, Some((1, 2)));
        assert_eq!(status.order, PlaybackOrder::Shuffle);
        assert_eq!(status.volume, Volume::SILENT);
        assert!(!status.stop_after_current);
    }

    #[tokio::test]
    async fn status_says_playing_and_when_stopped_names_no_track() {
        let rig = playing().await;

        assert!(!rig.status(NAMED).heard.expect("it is playing").paused);
        rig.send(RemoteCommand::Stop).expect("stop is answered");

        let stopped = rig.status(NAMED);
        assert_eq!(stopped.heard, None);
        assert_eq!(stopped.place, None);
    }

    #[test]
    fn a_mistake_in_a_format_comes_back_with_where_it_is() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let _listener = Listener::start(open(&database).0).expect("the player listens");

        let refused = remote_status(&database, "a {shout(title)}", false)
            .expect_err("there is no such function");

        let RemoteError::BadFormat { span, why } = refused else {
            panic!("{refused:?}");
        };
        assert_eq!((span, why.as_str()), (3..8, "unknown function `shout`"));
    }

    #[tokio::test]
    async fn control_characters_in_a_value_are_escaped_when_asked() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let track = Track {
            tags: Tags::from_iter([(FieldName::from("TITLE"), Arc::<str>::from("a\u{1b}b"))]),
            ..Track::new(Source::File(PathBuf::from("sine.flac")))
        };
        let (player, observer) = open(&database);
        let list = player
            .create_playlist("list".to_owned())
            .await
            .expect("the player is running");
        player
            .append_tracks(list, vec![Arc::new(track)])
            .await
            .expect("the playlist exists");
        let _listener = Listener::start(player.clone()).expect("the player listens");
        player.play().await.expect("it plays");
        observer.allow(5_000);
        let mut playback = player.playback();
        timeout(
            PATIENCE,
            playback.wait_for(|state| matches!(state, PlaybackState::Active { .. })),
        )
        .await
        .expect("it starts")
        .expect("the engine is running");
        let named = |escape| {
            remote_status(&database, "\t{title}", escape)
                .expect("status is answered")
                .heard
                .expect("it is playing")
                .track
        };

        assert_eq!(named(false), "\ta\u{1b}b");
        assert_eq!(named(true), "\ta\\u{1b}b");
    }

    #[tokio::test]
    async fn a_commands_error_comes_back() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let (player, _observer) = open(&database);
        let _listener = Listener::start(player).expect("the player listens");

        let refused =
            send_command(&database, RemoteCommand::Toggle).expect_err("there is nothing to play");

        assert!(matches!(&refused, RemoteError::Refused(_)), "{refused:?}");
        assert_eq!(refused.to_string(), "there is nothing to play");
    }

    fn socket(database: &Path) -> PathBuf {
        database.with_file_name("library.db.sock")
    }

    fn connect(database: &Path) -> UnixStream {
        let stream = UnixStream::connect(socket(database)).expect("the socket is there");
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("the timeout is set");
        stream
    }

    fn answer_to(database: &Path, sent: &[u8]) -> String {
        let mut stream = connect(database);
        stream.write_all(sent).expect("sent");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).expect("answered");
        answer
    }

    /// The fuzz target starts from these, so each must still be a request.
    #[test]
    fn every_seed_of_the_fuzz_target_is_a_request() {
        for seed in fs_err::read_dir("tests/requests").expect("the seeds are there") {
            let seed = seed.expect("an entry").path();
            let line = fs_err::read(&seed).expect("it is read");

            read_request(&line).unwrap_or_else(|error| panic!("{seed:?}: {error}"));
        }
    }

    #[test]
    fn only_this_account_can_connect() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let _listener = Listener::start(open(&database).0).expect("the player listens");

        let found = fs_err::symlink_metadata(socket(&database)).expect("the socket is there");

        assert_eq!(found.permissions().mode() & 0o777, 0o600);
        let beside: Vec<_> = fs_err::read_dir(directory.path())
            .expect("it is read")
            .map(|entry| entry.expect("an entry").file_name())
            .filter(|name| name.to_string_lossy().starts_with('.'))
            .collect();
        assert!(beside.is_empty(), "left behind: {beside:?}");
    }

    #[test]
    fn with_none_listening_the_sender_is_told_what_to_start() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");

        let absent = send_command(&database, RemoteCommand::Pause).expect_err("no socket");
        drop(UnixListener::bind(socket(&database)).expect("a socket is left behind"));
        let left = send_command(&database, RemoteCommand::Pause).expect_err("a dead socket");

        for error in [absent, left] {
            assert!(matches!(error, RemoteError::NotRunning(_)), "{error:?}");
            assert_eq!(
                error.to_string(),
                "no aeri is running; start `aeri-gui` or `aeri play` first"
            );
        }
    }

    #[test]
    fn a_socket_left_by_a_crash_is_replaced() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        drop(UnixListener::bind(socket(&database)).expect("a socket is left behind"));

        let _listener = Listener::start(open(&database).0).expect("the player listens");

        send_command(&database, RemoteCommand::Stop).expect("it answers");
    }

    #[tokio::test]
    async fn a_socket_that_cannot_be_made_leaves_the_player_running() {
        let directory = tempfile::tempdir().expect("the directory is created");
        // Longer than any platform lets a socket's path be.
        let deep = directory.path().join("d".repeat(120));
        fs_err::create_dir(&deep).expect("the directory is created");
        let (player, _observer) = open(&deep.join("library.db"));

        let refused = Listener::start(player.clone()).expect_err("the path is too long");

        assert!(refused.to_string().contains("library.db.sock"), "{refused}");
        player
            .create_playlist("still here".to_owned())
            .await
            .expect("the player runs");
    }

    #[test]
    fn what_is_not_a_socket_is_left_alone() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        fs_err::write(socket(&database), "mine").expect("the file is written");

        Listener::start(open(&database).0).expect_err("something else is there");

        let kept = fs_err::read_to_string(socket(&database)).expect("it is there");
        assert_eq!(kept, "mine");
    }

    #[tokio::test]
    async fn a_sender_that_says_nothing_or_nonsense_holds_up_no_other() {
        let rig = playing().await;
        let _silent = connect(&rig.database());
        let mut unfinished = connect(&rig.database());
        unfinished.write_all(b"{\"version\":").expect("sent");

        let answer = answer_to(&rig.database(), b"nonsense\n");
        rig.send(RemoteCommand::Pause).expect("pause is answered");

        assert!(answer.contains("not an aeri request"), "{answer}");
        rig.transport_is(Some(Transport::Paused)).await;
    }

    #[tokio::test]
    async fn another_version_is_refused_and_told_what_to_do() {
        let rig = playing().await;

        let answer = answer_to(
            &rig.database(),
            b"{\"version\":\"0.0.0\",\"command\":\"rewind\"}\n",
        );

        assert!(answer.contains("restart the running aeri"), "{answer}");
        assert!(answer.contains("0.0.0"), "{answer}");
        assert_eq!(rig.current().as_deref(), Some("sine.flac"));
    }

    #[test]
    fn once_dropped_the_socket_is_gone_and_the_player_can_close() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let listener = Listener::start(open(&database).0).expect("the player listens");
        let mut silent = connect(&database);
        // Answered after the silent one is accepted, so dropping has its wait to end.
        send_command(&database, RemoteCommand::Stop).expect("it answers");

        drop(listener);

        assert!(!socket(&database).exists());
        let mut answer = Vec::new();
        silent.read_to_end(&mut answer).expect("closed");
        assert_eq!(answer, [] as [u8; 0]);
        let _next = Listener::start(open(&database).0).expect("another player listens");
        send_command(&database, RemoteCommand::Stop).expect("the new one answers");
    }

    /// Listens, lets `spoil` get at the socket, drops the listener, and opens the database
    /// again, which only a player that has closed lets happen.
    fn dropped_after(spoil: impl FnOnce(&Path)) -> (tempfile::TempDir, Player) {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");
        let listener = Listener::start(open(&database).0).expect("the player listens");
        spoil(&socket(&database));

        drop(listener);

        let (next, _observer) = open(&database);
        (directory, next)
    }

    #[test]
    fn a_dropped_listener_lets_go_of_the_player_when_its_socket_is_gone() {
        dropped_after(|socket| fs_err::remove_file(socket).expect("removed"));
    }

    #[test]
    fn a_dropped_listener_leaves_a_socket_that_took_its_place() {
        let mut other = None;

        let (directory, _next) = dropped_after(|socket| {
            fs_err::remove_file(socket).expect("removed");
            other = Some(UnixListener::bind(socket).expect("another is bound"));
        });

        UnixStream::connect(socket(&directory.path().join("library.db")))
            .expect("the other socket is still there");
        other
            .expect("it was bound")
            .accept()
            .expect("the connection reached it");
    }

    #[test]
    fn a_dropped_listener_lets_go_of_the_player_when_it_cannot_connect_to_itself() {
        let (directory, _next) = dropped_after(|socket| {
            fs_err::set_permissions(socket, std::fs::Permissions::from_mode(0o000))
                .expect("permissions are set");
        });

        assert!(!socket(&directory.path().join("library.db")).exists());
    }
}
