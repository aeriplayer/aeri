//! The output device: the one `config.toml` chooses, and those [`Player`] says are connected.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use aeri_player::{
        Device, DeviceId, DeviceWatch, Devices, FakeSink, FakeSinkObserver, Player, PlayerError,
        SettingsChange, SettingsError,
    };
    use tokio::sync::watch;

    fn device(id: &str, name: &str) -> Device {
        Device {
            id: DeviceId::new(id),
            name: Arc::from(name),
        }
    }

    fn speakers() -> Device {
        device("speakers", "Speakers")
    }

    fn dac() -> Device {
        device("dac", "DAC")
    }

    /// Speakers, the system default, and a DAC.
    fn both() -> Devices {
        Devices::new(vec![speakers(), dac()], Some(&speakers().id))
    }

    const CHOSEN: &str =
        "# mine\n[playback]\nfade_ms = 0\n[output]\ndevice = { id = \"dac\", name = \"DAC\" }\n";

    /// A player on a settings file of its own, with lists of devices of the test's own.
    struct Fixture {
        player: Player,
        sink: FakeSinkObserver,
        devices: watch::Sender<Devices>,
        /// How often the watch of the devices was started.
        starts: Arc<AtomicUsize>,
        path: PathBuf,
        _directory: tempfile::TempDir,
    }

    fn fixture(settings: &str, connected: Devices) -> Fixture {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("config.toml");
        fs_err::write(&path, settings).expect("the file is written");
        let sink = FakeSink::new(NonZeroUsize::new(4096).expect("not zero"));
        let observer = sink.observer();
        let (devices, list) = watch::channel(connected);
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&starts);
        let watching = DeviceWatch::starting_with(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            list.clone()
        });
        let database = directory.path().join("library.db");
        let player = Player::with_fake_sink_and_devices(sink, 7, &database, &path, watching)
            .expect("the player opens");
        Fixture {
            player,
            sink: observer,
            devices,
            starts,
            path,
            _directory: directory,
        }
    }

    /// Plays a fixture track, which opens an output.
    async fn play(player: &Player) {
        let playlist = player
            .create_playlist("p".to_owned())
            .await
            .expect("a playlist");
        let track = Arc::new(aeri_core::Track::new(aeri_core::Source::File(
            "sine.flac".into(),
        )));
        player
            .append_tracks(playlist, vec![track])
            .await
            .expect("appended");
        player.play().await.expect("it plays");
    }

    fn read(path: &Path) -> String {
        fs_err::read_to_string(path).expect("the file reads")
    }

    #[tokio::test]
    async fn the_chosen_device_is_the_one_opened_and_in_use() {
        let fixture = fixture(CHOSEN, both());
        assert_eq!(*fixture.player.device_in_use().borrow(), None);

        play(&fixture.player).await;

        assert_eq!(fixture.sink.opened(), [dac().id]);
        assert_eq!(*fixture.player.device_in_use().borrow(), Some(dac()));
        assert_eq!(
            fixture.player.settings().borrow().running.output_device,
            Some(dac())
        );
    }

    #[tokio::test]
    async fn a_chosen_device_that_is_missing_opens_the_default_and_stays_in_the_file() {
        let alone = Devices::new(vec![speakers()], Some(&speakers().id));
        let fixture = fixture(CHOSEN, alone);

        play(&fixture.player).await;

        assert_eq!(fixture.sink.opened(), [speakers().id]);
        assert_eq!(*fixture.player.device_in_use().borrow(), Some(speakers()));
        assert_eq!(read(&fixture.path), CHOSEN);
        assert_eq!(
            fixture.player.settings().borrow().saved.output_device,
            Some(dac())
        );
    }

    #[tokio::test]
    async fn without_the_section_or_the_device_the_default_is_opened() {
        for settings in ["", "[output]\n"] {
            let fixture = fixture(settings, both());

            play(&fixture.player).await;

            assert_eq!(fixture.sink.opened(), [speakers().id], "{settings:?}");
            assert_eq!(fixture.player.settings().borrow().saved.output_device, None);
        }
    }

    #[tokio::test]
    async fn the_connected_devices_are_read_before_anything_has_played() {
        let fixture = fixture("", both());
        assert_eq!(fixture.starts.load(Ordering::SeqCst), 0);

        let connected = fixture.player.output_devices().await.expect("watched");

        assert_eq!(*connected.borrow(), both());
        fixture.devices.send_replace(Devices::default());
        assert_eq!(*connected.borrow(), Devices::default());
        fixture.player.output_devices().await.expect("watched");
        assert_eq!(fixture.starts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn what_neither_plays_nor_asks_for_the_devices_does_not_start_the_watch() {
        let fixture = fixture(CHOSEN, both());
        let player = &fixture.player;

        player
            .create_playlist("p".to_owned())
            .await
            .expect("a playlist");
        player
            .set_volume(aeri_core::Volume::UNITY)
            .await
            .expect("set");
        player.stop().await.expect("stopped");
        player
            .change_setting(SettingsChange::OutputDevice(Some(speakers())))
            .await
            .expect("saved");
        player.reload_settings().await.expect("reloaded");

        assert_eq!(fixture.starts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_chosen_device_is_saved_and_used_from_the_next_play() {
        let fixture = fixture("# mine\n", both());

        fixture
            .player
            .change_setting(SettingsChange::OutputDevice(Some(dac())))
            .await
            .expect("saved");

        assert_eq!(
            read(&fixture.path),
            "# mine\n\n[output]\ndevice = { id = \"dac\", name = \"DAC\" }\n"
        );
        play(&fixture.player).await;
        assert_eq!(fixture.sink.opened(), [dac().id]);
    }

    #[tokio::test]
    async fn changing_the_setting_moves_the_sound() {
        let fixture = fixture("[playback]\nfade_ms = 0\n", both());
        // The track must not end before the choice is made.
        fixture.sink.hold();
        play(&fixture.player).await;

        fixture
            .player
            .change_setting(SettingsChange::OutputDevice(Some(dac())))
            .await
            .expect("saved");

        in_use(&fixture.player, &dac()).await;
        assert_eq!(fixture.sink.opened(), [speakers().id, dac().id]);
        let settings = fixture.player.settings().borrow().clone();
        assert_eq!(settings.running.output_device, Some(dac()));
        assert_eq!(settings.saved.output_device, Some(dac()));
    }

    #[tokio::test]
    async fn a_reload_moves_the_sound() {
        let fixture = fixture("[playback]\nfade_ms = 0\n", both());
        fixture.sink.hold();
        play(&fixture.player).await;

        fs_err::write(&fixture.path, CHOSEN).expect("written");
        fixture.player.reload_settings().await.expect("reloaded");

        in_use(&fixture.player, &dac()).await;
    }

    async fn in_use(player: &Player, wanted: &Device) {
        tokio::time::timeout(
            Duration::from_secs(5),
            player
                .device_in_use()
                .wait_for(|device| device.as_ref() == Some(wanted)),
        )
        .await
        .expect("the device is taken into use")
        .expect("the engine is there");
    }

    #[tokio::test]
    async fn the_system_default_is_chosen_by_taking_the_device_out_of_the_file() {
        let fixture = fixture(CHOSEN, both());

        fixture
            .player
            .change_setting(SettingsChange::OutputDevice(None))
            .await
            .expect("saved");

        assert!(
            !read(&fixture.path).contains("device"),
            "{}",
            read(&fixture.path)
        );
        play(&fixture.player).await;
        assert_eq!(fixture.sink.opened(), [speakers().id]);
    }

    #[tokio::test]
    async fn choosing_the_system_default_in_a_file_without_the_section_adds_none() {
        let fixture = fixture("# mine\n", both());

        fixture
            .player
            .change_setting(SettingsChange::OutputDevice(None))
            .await
            .expect("saved");

        assert_eq!(read(&fixture.path), "# mine\n");
    }

    #[tokio::test]
    async fn a_device_written_outside_aeri_is_used_after_a_reload() {
        let fixture = fixture("", both());

        fs_err::write(&fixture.path, CHOSEN).expect("written");
        fixture.player.reload_settings().await.expect("reloaded");
        play(&fixture.player).await;

        assert_eq!(fixture.sink.opened(), [dac().id]);
    }

    #[test]
    fn a_device_that_is_not_one_is_an_error_with_its_line() {
        for (text, line) in [
            ("[output]\ndevice = \"DAC\"\n", 2),
            ("[output]\n\ndevice = { id = \"dac\" }\n", 3),
            ("[output]\ndevice = { id = \"dac\", name = 1 }\n", 2),
            (
                "[output]\ndevice = { id = \"dac\", name = \"DAC\", port = 1 }\n",
                2,
            ),
            ("[output]\nvolume = 1\n", 2),
        ] {
            let directory = tempfile::tempdir().expect("a temporary directory");
            let path = directory.path().join("config.toml");
            fs_err::write(&path, text).expect("written");
            let sink = FakeSink::new(NonZeroUsize::MIN);

            let error = Player::with_fake_sink_and_settings(
                sink,
                7,
                &directory.path().join("library.db"),
                &path,
            )
            .expect_err("it is not a device");

            assert!(
                matches!(
                    &error,
                    PlayerError::Settings(SettingsError::Parse { line: found, .. }) if *found == line
                ),
                "{text:?}: {error:?}"
            );
        }
    }
}
