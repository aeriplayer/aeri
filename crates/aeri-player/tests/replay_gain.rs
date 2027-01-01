//! Measuring track and album gain through the player, and writing what it measured.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;

    use aeri_core::{
        Change, Channels, FileChange, PlaybackState, ReplayGain, ReplayGainMode, SampleRate,
        StreamSpec,
    };
    use aeri_engine::{FakeDecoder, FakeSink, FakeSinkObserver};
    use aeri_library::read_track;
    use aeri_player::{
        AlbumBy, Job, JobKind, Player, ReplayGainOptions, ReplayGainPlan, ReplayGainReport,
        TagEdits, TagSelection,
    };
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(20);
    const GAIN: &str = "REPLAYGAIN_TRACK_GAIN";
    const PEAK: &str = "REPLAYGAIN_TRACK_PEAK";

    struct World {
        directory: tempfile::TempDir,
        /// While a test holds this, opening a file named `held.flac` waits.
        gate: Arc<tokio::sync::Mutex<()>>,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            fs_err::create_dir(directory.path().join("music")).expect("the music folder");
            Self {
                directory,
                gate: Arc::default(),
            }
        }

        fn music(&self) -> PathBuf {
            fs_err::canonicalize(self.directory.path().join("music")).expect("it exists")
        }

        /// A stereo tone, at about -14.5 LUFS and a peak of 0.25, in the format `name` says.
        fn put(&self, name: &str) -> PathBuf {
            let extension = Path::new(name).extension().expect("it has a format");
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-analysis/tests/fixtures/stereo")
                .with_extension(extension);
            let path = self.music().join(name);
            fs_err::copy(fixture, &path).expect("the fixture is copied");
            path
        }

        /// A player that plays and measures the real files, except that opening a file named
        /// `panics.flac` panics, one named `endless.flac` never ends, and says it was opened, and
        /// one named `held.flac` waits for [`gate`](Self::gate).
        async fn open(&self) -> (Player, FakeSinkObserver, mpsc::Receiver<()>) {
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let observer = sink.observer();
            let (opened, endless_opened) = mpsc::channel();
            let gate = Arc::clone(&self.gate);
            let player = Player::with_fake_sink_opening(
                sink,
                7,
                &self.directory.path().join("library.db"),
                move |source| match source.file().and_then(Path::file_name) {
                    Some(name) if name == "panics.flac" => panic!("a decoder fault"),
                    Some(name) if name == "endless.flac" => {
                        opened.send(()).ok();
                        Ok(Box::new(FakeDecoder::new(
                            StreamSpec {
                                sample_rate: SampleRate::new(44_100).expect("non-zero"),
                                channels: Channels::new(2).expect("non-zero"),
                            },
                            u64::MAX,
                            ReplayGain::default(),
                        )))
                    }
                    Some(name) if name == "held.flac" => {
                        drop(gate.blocking_lock());
                        aeri_engine::open_file(source)
                    }
                    _ => aeri_engine::open_file(source),
                },
            )
            .expect("the player opens");
            player.scan(self.music()).await.expect("the folder scans");
            (player, observer, endless_opened)
        }
    }

    fn plan(player: &Player, paths: &[&PathBuf], again: bool) -> ReplayGainPlan {
        let options = ReplayGainOptions {
            again,
            ..ReplayGainOptions::default()
        };
        plan_with(player, paths, options)
    }

    fn plan_with(
        player: &Player,
        paths: &[&PathBuf],
        options: ReplayGainOptions,
    ) -> ReplayGainPlan {
        let snapshot = player.library().borrow().clone();
        ReplayGainPlan::new(&snapshot, paths.iter().map(|&path| path.clone()), options)
            .expect("the library has the files")
    }

    /// Puts `paths` on the album `title` by `Band`.
    async fn on_one_album(player: &Player, title: &str, paths: &[&PathBuf]) {
        let mut edits = TagEdits::default();
        edits.set("ALBUM".into(), vec![Arc::from(title)]);
        edits.set("ALBUMARTIST".into(), vec![Arc::from("Band")]);
        let snapshot = player.library().borrow().clone();
        let selection = TagSelection::new(&snapshot, paths.iter().map(|&path| path.clone()))
            .expect("the library has the files");
        let written = player
            .apply(Arc::new(selection.plan(&edits)))
            .await
            .expect("the library runs");
        assert!(written.failed.is_none(), "{:?}", written.failed);
    }

    async fn measure(player: &Player, plan: ReplayGainPlan) -> ReplayGainReport {
        timeout(PATIENCE, player.measure_replay_gain(plan))
            .await
            .expect("the scan ends")
            .expect("the player runs")
    }

    async fn write(player: &Player, report: &ReplayGainReport) {
        let written = player
            .apply(Arc::new(report.changes()))
            .await
            .expect("the library runs");
        assert!(written.failed.is_none(), "{:?}", written.failed);
    }

    fn values(path: &Path, field: &str) -> Vec<String> {
        let tags = read_track(path).expect("it reads").track.tags;
        tags.get(field).iter().map(ToString::to_string).collect()
    }

    /// The gain the file now carries.
    fn gain(path: &Path) -> f32 {
        let written = values(path, GAIN);
        let number = written[0].strip_suffix(" dB").expect("it has a unit");
        number.parse().expect("a number")
    }

    #[tokio::test]
    async fn a_track_without_a_gain_is_measured_and_nothing_is_written_until_applied() {
        let world = World::new();
        let file = world.put("a.flac");
        let before = fs_err::read(&file).expect("it reads");
        let (player, ..) = world.open().await;

        let report = measure(&player, plan(&player, &[&file], false)).await;

        assert_eq!(report.changes().files().len(), 1);
        assert_eq!(fs_err::read(&file).expect("it reads"), before);

        write(&player, &report).await;

        assert!((gain(&file) - -3.5).abs() <= 0.1, "{}", gain(&file));
        let peak: f64 = values(&file, PEAK)[0].parse().expect("a number");
        assert!((peak - 0.25).abs() < 0.001, "{peak}");
    }

    #[tokio::test]
    async fn a_track_with_a_gain_is_skipped_unless_measured_again() {
        let world = World::new();
        let file = world.put("a.flac");
        let (player, ..) = world.open().await;
        write(
            &player,
            &measure(&player, plan(&player, &[&file], false)).await,
        )
        .await;

        assert!(plan(&player, &[&file], false).is_empty());
        let again = plan(&player, &[&file], true);
        assert_eq!(again.len(), 1);
        let report = measure(&player, again).await;
        assert_eq!(report.measured(), 1);
        assert!(report.changes().is_empty(), "the values are the same");
    }

    #[tokio::test]
    async fn a_plan_and_its_report_count_the_tracks_each_once() {
        let world = World::new();
        let first = world.put("a.flac");
        let second = world.put("b.flac");
        let (player, ..) = world.open().await;

        let planned = plan(&player, &[&first, &second, &first], false);

        assert_eq!((planned.len(), planned.is_empty()), (2, false));
        assert_eq!(measure(&player, planned).await.measured(), 2);
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_read_or_panics_is_reported_and_the_rest_are_measured() {
        let world = World::new();
        let good = world.put("good.flac");
        let gone = world.put("gone.flac");
        let panics = world.put("panics.flac");
        let garbage = world.put("garbage.flac");
        let (player, ..) = world.open().await;
        let plan = plan(&player, &[&good, &gone, &panics, &garbage], false);
        fs_err::remove_file(&gone).expect("it is removed");
        fs_err::write(&garbage, "not audio").expect("it is overwritten");

        let report = measure(&player, plan).await;

        let failed: Vec<_> = report.failed().iter().map(|failed| &failed.path).collect();
        assert_eq!(failed, [&gone, &panics, &garbage]);
        let planned = report.changes();
        let paths: Vec<_> = planned.files().iter().map(FileChange::path).collect();
        assert_eq!(paths, [good.as_path()]);
    }

    #[tokio::test]
    async fn a_file_the_library_has_not_read_is_reported_and_the_rest_are_measured() {
        let world = World::new();
        let good = world.put("good.flac");
        let (player, ..) = world.open().await;
        let unread = world.music().join("unread.flac");
        fs_err::write(&unread, "not audio").expect("it is written");
        let list = player
            .create_playlist("list".to_owned())
            .await
            .expect("it is made");
        player
            .append(list, vec![unread.clone()])
            .await
            .expect("it is added");

        let report = measure(&player, plan(&player, &[&good, &unread], false)).await;

        assert_eq!(report.measured(), 1);
        let failed: Vec<_> = report.failed().iter().map(|failed| &failed.path).collect();
        assert_eq!(failed, [&unread]);
    }

    #[tokio::test]
    async fn one_track_chosen_from_an_album_writes_its_values_to_all_its_tracks() {
        let world = World::new();
        let first = world.put("a.flac");
        let second = world.put("b.mp3");
        let (player, ..) = world.open().await;
        on_one_album(&player, "Live", &[&first, &second]).await;

        let report = measure(&player, plan(&player, &[&first], false)).await;
        write(&player, &report).await;

        assert_eq!(report.albums_without_values(), []);
        for field in ["REPLAYGAIN_ALBUM_GAIN", "REPLAYGAIN_ALBUM_PEAK"] {
            assert_eq!(values(&first, field), values(&second, field), "{field}");
            assert_eq!(values(&first, field).len(), 1, "{field}");
        }
        assert!((gain(&first) - -3.5).abs() <= 0.1, "{}", gain(&first));
        assert!((gain(&second) - -3.06).abs() <= 0.1, "{}", gain(&second));
        assert!(plan(&player, &[&first, &second], false).is_empty());
    }

    #[tokio::test]
    async fn track_gain_only_changes_the_chosen_track_and_leaves_album_values() {
        let world = World::new();
        let first = world.put("a.flac");
        let second = world.put("b.flac");
        let (player, ..) = world.open().await;
        on_one_album(&player, "Live", &[&first, &second]).await;
        write(
            &player,
            &measure(&player, plan(&player, &[&first], false)).await,
        )
        .await;
        let album = values(&first, "REPLAYGAIN_ALBUM_GAIN");
        let untouched = fs_err::read(&second).expect("it reads");
        let options = ReplayGainOptions {
            again: true,
            track_only: true,
        };

        let report = measure(&player, plan_with(&player, &[&first], options)).await;

        assert_eq!(report.measured(), 1);
        write(&player, &report).await;
        assert_eq!(values(&first, "REPLAYGAIN_ALBUM_GAIN"), album);
        assert_eq!(fs_err::read(&second).expect("it reads"), untouched);
    }

    #[tokio::test]
    async fn an_album_with_a_track_that_cannot_be_read_gets_track_values_only() {
        let world = World::new();
        let good = world.put("good.flac");
        let broken = world.put("broken.flac");
        let (player, ..) = world.open().await;
        on_one_album(&player, "Live", &[&good, &broken]).await;
        let plan = plan(&player, &[&good], false);
        fs_err::write(&broken, "not audio").expect("it is overwritten");

        let report = measure(&player, plan).await;
        write(&player, &report).await;

        let without = report.albums_without_values();
        assert_eq!(without.len(), 1);
        assert_eq!(&*without[0].title, "Live");
        assert_eq!(without[0].by, AlbumBy::Artist(Arc::from("Band")));
        assert_eq!(values(&good, GAIN).len(), 1);
        assert_eq!(values(&good, "REPLAYGAIN_ALBUM_GAIN"), Vec::<String>::new());
        assert_eq!(values(&good, "REPLAYGAIN_ALBUM_PEAK"), Vec::<String>::new());
    }

    #[tokio::test]
    async fn dropping_the_future_ends_the_work() {
        let world = World::new();
        let endless = world.put("endless.flac");
        let after = world.put("after.flac");
        let (player, _, opened) = world.open().await;
        let running = tokio::spawn({
            let player = player.clone();
            let plan = plan(&player, &[&endless], false);
            async move { player.measure_replay_gain(plan).await.map(drop) }
        });
        tokio::task::spawn_blocking(move || opened.recv_timeout(PATIENCE))
            .await
            .expect("joined")
            .expect("the scan opens the file");

        running.abort();

        // One scan runs at a time, so this one ends only if the endless one did.
        let report = measure(&player, plan(&player, &[&after], false)).await;
        assert_eq!(report.measured(), 1);
    }

    #[tokio::test]
    async fn after_a_write_track_mode_plays_a_flac_at_the_new_gain() {
        plays_at_the_new_gain("a.flac").await;
    }

    #[tokio::test]
    async fn after_a_write_track_mode_plays_an_mp3_at_the_new_gain() {
        plays_at_the_new_gain("a.mp3").await;
    }

    async fn plays_at_the_new_gain(name: &str) {
        let world = World::new();
        let file = world.put(name);
        let (player, observer, _) = world.open().await;
        write(
            &player,
            &measure(&player, plan(&player, &[&file], false)).await,
        )
        .await;
        let written = gain(&file);
        let list = player
            .create_playlist("list".to_owned())
            .await
            .expect("it is made");
        let entry = player.append(list, vec![file]).await.expect("it is added")[0];

        let mut loudest = Vec::new();
        for mode in [ReplayGainMode::Off, ReplayGainMode::Track] {
            player.set_replay_gain(mode).await.expect("it is set");
            let from = observer.played().len();
            player.play_entry(list, entry).await.expect("it plays");
            let mut playback = player.playback();
            timeout(
                PATIENCE,
                playback.wait_for(|state| matches!(state, PlaybackState::Stopped)),
            )
            .await
            .expect("the track ends")
            .expect("the engine runs");
            let heard = observer.played();
            loudest.push(
                heard[from..]
                    .iter()
                    .fold(0.0_f32, |max, s| max.max(s.abs())),
            );
        }

        let expected = 10.0_f32.powf(written / 20.0);
        let factor = loudest[1] / loudest[0];
        assert!(
            (factor - expected).abs() < 0.001,
            "{factor} against {expected}"
        );
    }

    /// The list of jobs once `condition` holds of it. A call that has answered may not have
    /// reached the list yet, so neither an empty list nor any job in it says where the job meant
    /// is: wait for that job.
    async fn jobs_when(
        player: &Player,
        condition: impl Fn(&[Job]) -> bool + Send + Sync,
    ) -> Vec<Job> {
        let mut jobs = player.jobs();
        let found = timeout(PATIENCE, jobs.wait_for(|jobs| condition(jobs)))
            .await
            .expect("the list of jobs gets there")
            .expect("the player is running");
        found.to_vec()
    }

    fn is_replay_gain(job: &Job) -> bool {
        job.kind == JobKind::ReplayGain
    }

    fn scan_of(player: &Player, plan: ReplayGainPlan) -> JoinHandle<ReplayGainReport> {
        let player = player.clone();
        tokio::spawn(async move { measure(&player, plan).await })
    }

    #[tokio::test]
    async fn a_scan_is_listed_with_its_total_and_counts_each_file_until_it_is_stopped() {
        let world = World::new();
        let a = world.put("a.flac");
        let broken = world.put("broken.flac");
        let panics = world.put("panics.flac");
        let endless = world.put("endless.flac");
        let (player, _, _) = world.open().await;
        fs_err::write(&broken, b"not audio").expect("written");

        let files = plan(&player, &[&a, &broken, &panics, &endless], false);
        let scan = scan_of(&player, files);
        let jobs = jobs_when(&player, |jobs| jobs.iter().any(|job| job.done == 3)).await;

        let [job] = jobs.as_slice() else {
            panic!("{jobs:?}");
        };
        assert_eq!((&job.kind, job.total), (&JobKind::ReplayGain, Some(4)));
        job.stopper.as_ref().expect("a caller started it").stop();
        let report = scan.await.expect("joined");
        assert!(report.stopped());
        assert_eq!((report.measured(), report.failed().len()), (1, 2));
        jobs_when(&player, <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_stopped_scan_gives_a_finished_album_all_its_values_and_others_track_values_only() {
        let world = World::new();
        let files = ["a1.flac", "a2.flac", "b1.flac"].map(|name| world.put(name));
        let [a1, a2, b1] = &files;
        let (player, _, _) = world.open().await;
        // An album is measured in the order the library first added its tracks: `endless` is
        // added last, so that one scan thread finishes the three others before it.
        let endless = &world.put("endless.flac");
        player.scan(world.music()).await.expect("the folder scans");
        on_one_album(&player, "First", &[a1, a2]).await;
        on_one_album(&player, "Second", &[b1, endless]).await;

        let scan = scan_of(&player, plan(&player, &[a1, b1], false));
        let jobs = jobs_when(&player, |jobs| jobs.iter().any(|job| job.done == 3)).await;
        jobs[0]
            .stopper
            .as_ref()
            .expect("a caller started it")
            .stop();
        let report = scan.await.expect("joined");

        assert!(report.stopped());
        let [unfinished] = report.albums_without_values() else {
            panic!("{:?}", report.albums_without_values());
        };
        assert_eq!(&*unfinished.title, "Second");
        let given: Vec<(PathBuf, usize)> = report
            .changes()
            .files()
            .iter()
            .map(|file| match file.change() {
                Change::Tags(change) => {
                    let values = change.after().iter();
                    let values =
                        values.filter(|(name, _)| name.as_str().starts_with("REPLAYGAIN_"));
                    (file.path().to_owned(), values.count())
                }
                Change::Move { .. }
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::FolderName { .. }
                | Change::Trash
                | Change::TrashFolder { .. } => {
                    panic!("a ReplayGain scan moves nothing: {file:?}")
                }
            })
            .collect();
        assert_eq!(given, [(a1.clone(), 4), (a2.clone(), 4), (b1.clone(), 2)]);
    }

    #[tokio::test]
    async fn a_stopped_scan_names_no_album_it_measured_nothing_of() {
        let world = World::new();
        let endless = world.put("endless.flac");
        let (player, _, opened) = world.open().await;
        on_one_album(&player, "Live", &[&endless]).await;
        let scan = scan_of(&player, plan(&player, &[&endless], false));
        let jobs = jobs_when(&player, |jobs| jobs.iter().any(is_replay_gain)).await;
        tokio::task::spawn_blocking(move || opened.recv_timeout(PATIENCE))
            .await
            .expect("joined")
            .expect("the scan opens the file");

        let job = jobs.iter().find(|job| is_replay_gain(job)).expect("listed");
        job.stopper.as_ref().expect("a caller started it").stop();
        let report = scan.await.expect("joined");

        assert!(report.stopped());
        assert_eq!(report.albums_without_values(), []);
    }

    #[tokio::test]
    async fn a_scan_that_ran_to_its_end_says_it_was_not_stopped_and_leaves_the_list() {
        let world = World::new();
        let held = world.put("held.flac");
        let (player, _, _) = world.open().await;

        // Held, so that the scan cannot end before it has been seen in the list.
        let gate = world.gate.lock().await;
        let scan = scan_of(&player, plan(&player, &[&held], false));
        jobs_when(&player, |jobs| jobs.iter().any(is_replay_gain)).await;
        drop(gate);
        let report = scan.await.expect("joined");

        assert!(!report.stopped());
        jobs_when(&player, <[Job]>::is_empty).await;
    }

    #[tokio::test]
    async fn a_scan_whose_future_is_dropped_leaves_the_list() {
        let world = World::new();
        let endless = world.put("endless.flac");
        let (player, _, _) = world.open().await;

        let scan = scan_of(&player, plan(&player, &[&endless], false));
        jobs_when(&player, |jobs| jobs.iter().any(is_replay_gain)).await;
        scan.abort();

        jobs_when(&player, <[Job]>::is_empty).await;
    }
}
