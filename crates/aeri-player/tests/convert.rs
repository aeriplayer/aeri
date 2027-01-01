//! Converted copies, made by a script that stands in for the encoder, so that no test needs
//! ffmpeg.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::pin::pin;
    use std::sync::Arc;
    use std::time::Duration;

    use aeri_engine::FakeSink;
    use aeri_player::{
        ApplyError, ApplyReport, ChangeSet, Codec, Converter, CopyFault, FileAction, FilePlan, Job,
        JobKind, Normalization, Player, PlayerError, TagEdits, TagSelection, WriteError,
    };
    use aeri_script::Format;
    use rustix::process::{Pid, test_kill_process};
    use tempfile::TempDir;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures")
            .join(name)
    }

    /// One of the two files of another length or shape than the fixtures.
    fn odd(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/convert_audio")
            .join(name)
    }

    /// Writes the fixture `name` to `{out}`, as a program that converts would.
    fn makes(name: &str) -> String {
        format!("cp '{}' \"$2\"", fixture(name).display())
    }

    struct World {
        directory: TempDir,
        player: Player,
    }

    impl World {
        /// A player whose profile runs `script` with `{in}` and `{out}` as `$1` and `$2`.
        fn new(script: &str) -> Self {
            Self::with_command(script, |script| {
                format!(r#"["sh", '{}', "{{in}}", "{{out}}"]"#, script.display())
            })
        }

        fn with_command(script: &str, command: impl FnOnce(&Path) -> String) -> Self {
            let directory = tempfile::tempdir().expect("a directory");
            let root = fs_err::canonicalize(directory.path()).expect("it exists");
            fs_err::create_dir(root.join("music")).expect("a directory");
            let file = root.join("encode.sh");
            fs_err::write(&file, script).expect("the script is written");
            let settings = root.join("config.toml");
            let text = format!(
                "[convert]\nprofile = \"mp3\"\n[convert.profiles.mp3]\nextension = \"mp3\"\n\
                 command = {}\n",
                command(&file)
            );
            fs_err::write(&settings, text).expect("the settings are written");
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let player =
                Player::with_fake_sink_and_settings(sink, 1, &root.join("library.db"), &settings)
                    .expect("the player opens");
            Self { directory, player }
        }

        fn root(&self) -> PathBuf {
            fs_err::canonicalize(self.directory.path()).expect("it exists")
        }

        fn music(&self, file: &str) -> PathBuf {
            self.root().join("music").join(file)
        }

        fn out(&self, file: &str) -> PathBuf {
            self.root().join("out").join(file)
        }

        fn put(&self, from: &str, to: &str) -> PathBuf {
            let path = self.music(to);
            fs_err::copy(fixture(from), &path).expect("the fixture is copied");
            path
        }

        fn put_one_second(&self, to: &str) -> PathBuf {
            let path = self.music(to);
            fs_err::copy(odd("one-second.flac"), &path).expect("the fixture is copied");
            path
        }

        async fn scan(&self, folder: PathBuf) {
            self.player.scan(folder).await.expect("scans");
        }

        /// The plan of converting the files at `paths` into `out`, named after themselves.
        async fn plan(&self, paths: &[&PathBuf], format: &str) -> FilePlan {
            let snapshot = self.player.library().borrow().clone();
            let settings = self.player.settings().borrow().running.convert.clone();
            let action = FileAction::Convert {
                to: self.root().join("out"),
                converter: settings.converter(None).expect("the default profile"),
            };
            let format = Format::parse(format, &self.player.fallbacks()).expect("parses");
            let paths = paths.iter().map(|&path| path.clone()).collect();
            self.player
                .plan_files(snapshot, paths, action, format)
                .await
                .expect("plans")
        }

        async fn changes(&self, paths: &[&PathBuf]) -> Arc<ChangeSet> {
            let plan = self.plan(paths, "{filename}").await;
            assert!(plan.unplaced.is_empty(), "{:?}", plan.unplaced);
            Arc::new(plan.changes)
        }

        async fn apply(&self, changes: Arc<ChangeSet>) -> ApplyReport {
            let report = self.player.apply(changes).await.expect("applies");
            assert!(report.failed.is_none(), "{:?}", report.failed);
            assert!(report.not_attempted.is_empty());
            report
        }

        /// Every file in the world but what the test itself made beside the music.
        fn files_made(&self) -> Vec<String> {
            fn walk(folder: &Path, into: &mut Vec<PathBuf>) {
                // An empty folder made for a copy may be removed while it is looked at.
                let Ok(entries) = fs_err::read_dir(folder) else {
                    return;
                };
                for entry in entries {
                    let path = entry.expect("listed").path();
                    if path.is_dir() {
                        walk(&path, into);
                    } else {
                        into.push(path);
                    }
                }
            }
            let mut files = Vec::new();
            let out = self.root().join("out");
            if out.exists() {
                walk(&out, &mut files);
            }
            walk(&self.root().join("music"), &mut files);
            let mut files: Vec<String> = files
                .iter()
                .map(|path| {
                    let path = path.strip_prefix(self.root()).expect("inside");
                    path.display().to_string()
                })
                .collect();
            files.sort();
            files
        }
    }

    /// The one error of a conversion that failed.
    fn only_failure(report: &ApplyReport) -> &ApplyError {
        assert!(report.applied.is_empty(), "{:?}", report.applied);
        let [failed] = &*report.unconverted else {
            panic!("{:?}", report.unconverted);
        };
        &failed.error
    }

    #[tokio::test]
    async fn the_copy_has_the_originals_tags_and_the_original_and_its_playlists_stay() {
        let world = World::new(&makes("cover-embedded.mp3"));
        let original = world.put("flac-picard-totals.flac", "a.flac");
        let bytes = fs_err::read(&original).expect("read");
        world.scan(world.root().join("music")).await;
        let list = world
            .player
            .create_playlist("mine".to_owned())
            .await
            .expect("creates");
        world
            .player
            .append(list, vec![original.clone()])
            .await
            .expect("appends");
        let playlists = format!("{:?}", world.player.subscribe().borrow().playlists);

        let changes = world.changes(&[&original]).await;
        let checked = world
            .player
            .check(Arc::clone(&changes))
            .await
            .expect("checks");
        let report = world.apply(Arc::clone(&changes)).await;

        let copy = world.out("a.mp3");
        assert_eq!(
            changes.to_string(),
            format!("{original:?}\n  → {copy:?}, converted to MP3\n")
        );
        let merged =
            |result: &[Normalization]| matches!(result, [Normalization::FieldMerged { .. }]);
        let [file] = &*checked.files else {
            panic!("{checked:?}");
        };
        assert!(
            file.result.as_deref().is_ok_and(merged),
            "{:?}",
            file.result
        );
        let [applied] = &*report.applied else {
            panic!("{report:?}");
        };
        assert!(merged(&applied.normalizations), "{applied:?}");
        assert_eq!(applied.stream_change, None);
        assert_eq!(world.files_made(), ["music/a.flac", "out/a.mp3"]);
        assert_eq!(fs_err::read(&original).expect("read"), bytes);
        let after = format!("{:?}", world.player.subscribe().borrow().playlists);
        assert_eq!(after, playlists);

        world.scan(world.root().join("out")).await;
        let snapshot = world.player.library().borrow().clone();
        let tags = |path: &Path| snapshot.get(path).expect("scanned").tags.clone();
        let expected: Vec<_> = tags(&original)
            .iter()
            .filter(|(name, _)| name.as_str() != "TRACKTOTAL")
            .map(|(name, values)| (name.clone(), values.to_vec()))
            .collect();
        let copied: Vec<_> = tags(&copy)
            .iter()
            .map(|(name, values)| (name.clone(), values.to_vec()))
            .collect();
        assert_eq!(copied, expected);
    }

    #[tokio::test]
    async fn the_path_is_rendered_for_the_copy_not_the_original() {
        let world = World::new(&makes("no-tags.mp3"));
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;

        let plan = world
            .plan(
                &[&original],
                r"{filename} \[{codec}\][ {bitrate}][ {samplerate}]",
            )
            .await;

        let shown = plan.changes.to_string();
        let copy = world.out("a [MP3].mp3");
        assert!(shown.contains(&format!("→ {copy:?}")), "{shown}");
    }

    #[tokio::test]
    async fn a_lossy_file_is_planned_as_a_copy_under_its_own_codec_and_extension() {
        let world = World::new(&makes("no-tags.mp3"));
        let original = world.put("no-tags.mp3", "a.mp3");
        world.scan(world.root().join("music")).await;

        let plan = world.plan(&[&original], r"{filename} \[{codec}\]").await;
        let report = world.apply(Arc::new(plan.changes.clone())).await;

        let copy = world.out("a [MP3].mp3");
        assert_eq!(
            plan.changes.to_string(),
            format!("{original:?}\n  → {copy:?}, copied unchanged\n")
        );
        assert_eq!(report.applied.len(), 1, "{report:?}");
        assert_eq!(
            fs_err::read(&copy).expect("copied"),
            fs_err::read(&original).expect("kept")
        );
    }

    #[tokio::test]
    async fn a_file_already_in_the_profiles_format_is_copied_without_the_program() {
        let world = World::new("true");
        let flac = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let command = ["aeri-no-such-encoder", "{in}", "{out}"].map(str::to_owned);
        let action = FileAction::Convert {
            to: world.root().join("out"),
            converter: Arc::new(Converter::new("flac", &command).expect("a command")),
        };
        let format = Format::parse("{filename}", &world.player.fallbacks()).expect("parses");
        let snapshot = world.player.library().borrow().clone();

        let plan = world
            .player
            .plan_files(snapshot, vec![flac.clone()], action, format)
            .await
            .expect("plans");
        let report = world.apply(Arc::new(plan.changes)).await;

        assert_eq!(report.applied.len(), 1, "{report:?}");
        assert_eq!(
            fs_err::read(world.out("a.flac")).expect("copied"),
            fs_err::read(&flac).expect("kept")
        );
    }

    #[tokio::test]
    async fn an_argument_with_spaces_or_shell_characters_reaches_the_program_as_it_is() {
        let script = format!(
            "printf '%s\\n' \"$1\" > \"$(dirname \"$0\")/got\"\n{}",
            makes("no-tags.mp3")
        );
        let world = World::new(&script);
        let name = "a $(touch pwned) ; 'b' \"c\" {out} * &.flac";
        let original = world.put("no-tags.flac", name);
        world.scan(world.root().join("music")).await;

        let changes = world.changes(&[&original]).await;
        let report = world.apply(changes).await;

        assert_eq!(report.applied.len(), 1, "{report:?}");
        let got = fs_err::read_to_string(world.root().join("got")).expect("the script ran");
        assert_eq!(got, format!("{}\n", original.display()));
        assert!(!world.root().join("pwned").exists());
    }

    #[tokio::test]
    async fn a_missing_program_is_named_by_the_check_and_nothing_is_written() {
        let world = World::with_command("", |_| {
            r#"["aeri-no-such-encoder", "{in}", "{out}"]"#.into()
        });
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;

        let checked = world
            .player
            .check(Arc::clone(&changes))
            .await
            .expect("checks");
        let report = world.apply(changes).await;

        assert!(!checked.passed());
        let error = only_failure(&report);
        assert!(matches!(error, ApplyError::NoProgram { .. }), "{error}");
        assert!(
            error.to_string().contains("aeri-no-such-encoder"),
            "{error}"
        );
        assert!(!world.root().join("out").exists());
    }

    #[tokio::test]
    async fn the_check_refuses_what_a_write_would_and_runs_nothing() {
        let world = World::new("touch \"$(dirname \"$0\")/ran\"");
        let edited = world.put("no-tags.flac", "changed.flac");
        let taken = world.put("no-tags.flac", "taken.flac");
        let unwritable = world.put("flac-repeated-artist.flac", "unwritable.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&edited, &taken, &unwritable]).await;
        fs_err::copy(odd("one-second.flac"), &edited).expect("edited");
        fs_err::create_dir(world.root().join("out")).expect("made");
        fs_err::write(world.out("taken.mp3"), "mine").expect("written");

        let checked = world.player.check(changes).await.expect("checks");

        let errors: Vec<&ApplyError> = checked
            .files
            .iter()
            .map(|file| file.result.as_ref().expect_err("refused"))
            .collect();
        assert!(
            matches!(
                errors[..],
                [
                    ApplyError::Write(WriteError::Changed { .. }),
                    ApplyError::Exists { .. },
                    ApplyError::Tags(_),
                ]
            ),
            "{errors:?}"
        );
        assert!(!world.root().join("ran").exists());
    }

    #[tokio::test]
    async fn two_files_with_one_destination_are_both_refused() {
        let world = World::new(&makes("no-tags.mp3"));
        let first = world.put("no-tags.flac", "a.flac");
        let second = world.put("no-tags.flac", "b.flac");
        world.scan(world.root().join("music")).await;

        let plan = world.plan(&[&first, &second], "same").await;
        let report = world.apply(Arc::new(plan.changes)).await;

        assert_eq!(report.unconverted.len(), 2, "{report:?}");
        for failed in &report.unconverted {
            assert!(
                matches!(failed.error, ApplyError::SameDestination { .. }),
                "{}",
                failed.error
            );
        }
        assert!(!world.root().join("out").exists());
    }

    /// Converts one file of `fixture_name` with `script`, and gives the one error. Nothing may
    /// be left behind.
    async fn failing(script: &str) -> ApplyError {
        let world = World::new(script);
        let original = world.put("no-tags.flac", "a.flac");
        failure(&world, original).await
    }

    async fn failure(world: &World, original: PathBuf) -> ApplyError {
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;

        let mut report = world.apply(changes).await;

        assert_eq!(world.files_made(), ["music/a.flac"], "{report:?}");
        assert!(!world.root().join("out").exists(), "its folder stays");
        only_failure(&report);
        std::mem::take(&mut report.unconverted)
            .into_iter()
            .next()
            .expect("one")
            .error
    }

    #[tokio::test]
    async fn a_program_that_fails_leaves_nothing_and_says_what_it_printed() {
        let script = format!(
            "{}\necho 'no \u{1b}[31mgood' >&2\nexit 7",
            makes("no-tags.mp3")
        );

        let error = failing(&script).await;

        let ApplyError::Program { status, said, .. } = &error else {
            panic!("{error}");
        };
        assert_eq!(status.code(), Some(7));
        assert_eq!(&**said, "no \u{1b}[31mgood");
    }

    #[tokio::test]
    async fn a_program_that_makes_no_file_leaves_nothing() {
        let error = failing("true").await;

        assert!(
            matches!(
                error,
                ApplyError::Unusable {
                    fault: CopyFault::Missing,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_copy_that_is_not_audio_leaves_nothing() {
        let error = failing("echo text > \"$2\"").await;

        assert!(
            matches!(
                error,
                ApplyError::Unusable {
                    fault: CopyFault::Unreadable(_),
                    ..
                }
            ),
            "{error}"
        );
        assert!(!error.to_string().contains("aeri-tmp"), "{error}");
    }

    #[tokio::test]
    async fn a_copy_in_another_format_leaves_nothing() {
        let error = failing("cp \"$1\" \"$2\"").await;

        assert!(
            matches!(
                error,
                ApplyError::Unusable {
                    fault: CopyFault::Format {
                        found: Codec::Flac,
                        wanted: Codec::Mp3
                    },
                    ..
                }
            ),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_link_at_the_output_is_refused_and_its_target_is_not_tagged() {
        let world = World::new("ln -s \"$(dirname \"$0\")/music/other.mp3\" \"$2\"");
        let original = world.put("flac-picard-totals.flac", "a.flac");
        let other = world.put("no-tags.mp3", "other.mp3");
        let bytes = fs_err::read(&other).expect("read");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;

        let report = world.apply(changes).await;

        let error = only_failure(&report);
        assert!(matches!(error, ApplyError::Unusable { .. }), "{error}");
        assert_eq!(fs_err::read(&other).expect("read"), bytes);
        assert_eq!(world.files_made(), ["music/a.flac", "music/other.mp3"]);
    }

    #[tokio::test]
    async fn a_copy_that_was_cut_short_leaves_nothing() {
        let world = World::new(&makes("no-tags.mp3"));
        let original = world.put_one_second("a.flac");

        let error = failure(&world, original).await;

        assert!(
            matches!(
                error,
                ApplyError::Unusable {
                    fault: CopyFault::Length { .. },
                    ..
                }
            ),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_file_that_appears_at_the_destination_is_not_replaced() {
        let world = World::new(&format!(
            "{}\nprintf mine > \"$(dirname \"$0\")/out/a.mp3\"",
            makes("no-tags.mp3")
        ));
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;

        let report = world.apply(changes).await;

        let error = only_failure(&report);
        assert!(matches!(error, ApplyError::Exists { .. }), "{error}");
        assert_eq!(world.files_made(), ["music/a.flac", "out/a.mp3"]);
        assert_eq!(
            fs_err::read_to_string(world.out("a.mp3")).expect("read"),
            "mine"
        );
    }

    #[tokio::test]
    async fn an_original_that_changes_while_it_is_converted_leaves_no_copy() {
        let error = failing(&format!(
            "{}\ntouch -t 200001010000 \"$1\"",
            makes("no-tags.mp3")
        ))
        .await;

        assert!(
            matches!(error, ApplyError::Write(WriteError::Changed { .. })),
            "{error}"
        );
    }

    /// How many copies are made at once.
    fn limit() -> usize {
        (std::thread::available_parallelism().map_or(1, NonZeroUsize::get) / 2).max(1)
    }

    /// Waits until `done`, but not for ever.
    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let waiting = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(Duration::from_secs(20), waiting)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
    }

    /// A script that notes in `started` the program it then waits in, having written a part of
    /// the copy. The program is not the script, but one the script started, which holds its
    /// output open, as a wrapper's does.
    const HANGS: &str = "here=$(dirname \"$0\"); echo part > \"$2\"\n\
                         sleep 60 & echo $! >> \"$here/started\"; wait";

    impl World {
        /// The programs that [`HANGS`] has started.
        fn hanging(&self) -> Vec<Pid> {
            let started = fs_err::read_to_string(self.root().join("started")).unwrap_or_default();
            started
                .lines()
                .filter_map(|line| Pid::from_raw(line.parse().ok()?))
                .collect()
        }

        /// Waits until no program that hung is left, and nothing but `files` is.
        async fn is_left_with(&self, files: &[&str]) {
            let programs = self.hanging();
            assert!(!programs.is_empty(), "nothing ran");
            until("the programs have ended", || {
                programs
                    .iter()
                    .all(|&program| test_kill_process(program).is_err())
            })
            .await;
            until("no temporary file is left", || self.files_made() == files).await;
        }

        /// Starts applying `changes` on a task of its own, and waits until a program hangs.
        async fn hang(
            &self,
            changes: Arc<ChangeSet>,
        ) -> JoinHandle<Result<ApplyReport, PlayerError>> {
            let player = self.player.clone();
            let applying = tokio::spawn(async move { player.apply(changes).await });
            until("a program hangs", || !self.hanging().is_empty()).await;
            applying
        }

        /// The write of `changes`, as the player lists it.
        fn job(&self, changes: &Arc<ChangeSet>) -> Option<Job> {
            let jobs = self.player.jobs();
            let listed = jobs.borrow().clone();
            listed
                .iter()
                .find(|job| {
                    matches!(&job.kind, JobKind::Write { changes: of } if Arc::ptr_eq(of, changes))
                })
                .cloned()
        }
    }

    #[tokio::test]
    async fn as_many_programs_run_at_once_as_half_the_cores_and_never_more() {
        // Each waits until as many as the limit have started, and notes how many run.
        let world = World::new(&format!(
            "here=$(dirname \"$0\"); mkdir -p \"$here/running\" \"$here/ran\"\n\
             touch \"$here/running/$$\" \"$here/ran/$$\"\n\
             ls \"$here/running\" | wc -l >> \"$here/at-once\"\n\
             tries=0\n\
             while [ \"$(ls \"$here/ran\" | wc -l)\" -lt {} ]; do\n\
             tries=$((tries + 1)); [ $tries -gt 1000 ] && exit 9; sleep 0.01; done\n\
             sleep 0.1; rm \"$here/running/$$\"\n{}",
            limit(),
            makes("no-tags.mp3")
        ));
        let originals: Vec<PathBuf> = (0..=2 * limit())
            .map(|number| world.put("no-tags.flac", &format!("{number:03}.flac")))
            .collect();
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&originals.iter().collect::<Vec<_>>()).await;

        let report = world.apply(changes).await;

        assert!(report.unconverted.is_empty(), "{:?}", report.unconverted);
        let made: Vec<&Path> = report.applied.iter().map(|file| &*file.path).collect();
        assert_eq!(made, originals, "in the change set's order");
        let counts = fs_err::read_to_string(world.root().join("at-once")).expect("noted");
        let most = counts
            .lines()
            .filter_map(|line| line.trim().parse::<usize>().ok())
            .max();
        assert_eq!(most, Some(limit()));
    }

    #[tokio::test]
    async fn a_tag_write_finishes_while_a_conversion_runs() {
        let world = World::new(HANGS);
        let original = world.put("no-tags.flac", "a.flac");
        let other = world.put("no-tags.flac", "b.flac");
        world.scan(world.root().join("music")).await;
        let converting = world.hang(world.changes(&[&original]).await).await;
        let snapshot = world.player.library().borrow().clone();
        let mut edits = TagEdits::default();
        edits.set("TITLE".into(), vec!["New".into()]);
        let tags = TagSelection::new(&snapshot, [other.clone()])
            .expect("known")
            .plan(&edits);

        let written = timeout(Duration::from_secs(20), world.player.apply(Arc::new(tags)))
            .await
            .expect("it does not wait for the conversion")
            .expect("applies");

        assert_eq!(written.applied.len(), 1, "{written:?}");
        assert!(!converting.is_finished());
        converting.abort();
        world.is_left_with(&["music/a.flac", "music/b.flac"]).await;
    }

    #[tokio::test]
    async fn a_second_conversion_waits_for_the_first() {
        let world = World::new(&format!(
            "here=$(dirname \"$0\")\n\
             case \"$1\" in *a.flac) touch \"$here/first\"\n\
             while [ ! -e \"$here/go\" ]; do sleep 0.01; done;;\n\
             *) touch \"$here/second\";; esac\n{}",
            makes("no-tags.mp3")
        ));
        let first = world.put("no-tags.flac", "a.flac");
        let second = world.put("no-tags.flac", "b.flac");
        world.scan(world.root().join("music")).await;
        let first = world.changes(&[&first]).await;
        let second = world.changes(&[&second]).await;
        let mut one = pin!(world.player.apply(first));
        let mut two = pin!(world.player.apply(second));
        // Polled once each, in order, which is what asks for them.
        assert!(timeout(Duration::ZERO, &mut one).await.is_err());
        assert!(timeout(Duration::ZERO, &mut two).await.is_err());
        until("the first runs", || world.root().join("first").exists()).await;

        assert!(
            timeout(Duration::from_millis(300), &mut two).await.is_err(),
            "the second did not wait"
        );
        assert!(!world.root().join("second").exists());
        fs_err::write(world.root().join("go"), "").expect("written");

        assert_eq!(one.await.expect("applies").applied.len(), 1);
        assert_eq!(two.await.expect("applies").applied.len(), 1);
    }

    #[tokio::test]
    async fn a_stopped_conversion_says_what_was_made_what_failed_and_what_was_not_attempted() {
        let world = World::new(&format!(
            "case \"$1\" in *a.flac) {}; exit;; *b.flac) exit 1;; esac\n{HANGS}",
            makes("no-tags.mp3")
        ));
        // More than the limit, so that some are not started.
        let originals: Vec<PathBuf> = ('a'..='z')
            .take(limit() + 3)
            .map(|name| world.put("no-tags.flac", &format!("{name}.flac")))
            .collect();
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&originals.iter().collect::<Vec<_>>()).await;
        let converting = world.hang(Arc::clone(&changes)).await;
        until("two files are done", || {
            world.job(&changes).is_some_and(|job| job.done == 2)
        })
        .await;

        let job = world.job(&changes).expect("listed");
        job.stopper.expect("it can be stopped").stop();
        let report = timeout(Duration::from_secs(20), converting)
            .await
            .expect("it does not wait for the programs")
            .expect("the task runs")
            .expect("applies");

        let made: Vec<&Path> = report.applied.iter().map(|file| &*file.path).collect();
        let failed: Vec<&Path> = report.unconverted.iter().map(|file| &*file.path).collect();
        assert_eq!(made, originals[..1]);
        assert_eq!(failed, originals[1..2]);
        assert_eq!(*report.not_attempted, originals[2..]);
        assert!(report.failed.is_none(), "{:?}", report.failed);
        let mut left: Vec<String> = originals
            .iter()
            .map(|path| {
                let path = path.strip_prefix(world.root()).expect("inside");
                path.display().to_string()
            })
            .collect();
        left.push("out/a.mp3".to_owned());
        left.sort();
        let left: Vec<&str> = left.iter().map(String::as_str).collect();
        world.is_left_with(&left).await;
    }

    #[tokio::test]
    async fn a_dropped_call_ends_the_programs_and_leaves_nothing() {
        let world = World::new(HANGS);
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let converting = world.hang(world.changes(&[&original]).await).await;

        converting.abort();

        world.is_left_with(&["music/a.flac"]).await;
        // The folder goes last, once no copy is being made.
        until("its folder is gone", || !world.root().join("out").exists()).await;
    }

    #[tokio::test]
    async fn quitting_ends_the_programs_and_leaves_nothing() {
        let world = World::new(HANGS);
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let converting = world.hang(world.changes(&[&original]).await).await;
        let programs = world.hanging();
        converting.abort();
        assert!(converting.await.is_err_and(|error| error.is_cancelled()));

        let World { directory, player } = world;
        // Returns once the library's threads have ended.
        drop(player);

        let root = fs_err::canonicalize(directory.path()).expect("it exists");
        assert!(!root.join("out").exists(), "it returned early");
        until("the programs have ended", || {
            programs
                .iter()
                .all(|&program| test_kill_process(program).is_err())
        })
        .await;
    }

    #[tokio::test]
    async fn a_stop_does_not_wait_for_a_program_that_ended_and_left_another_running() {
        let world =
            World::new("here=$(dirname \"$0\"); sleep 60 & echo $! >> \"$here/started\"; exit 0");
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;
        let converting = world.hang(Arc::clone(&changes)).await;

        let job = world.job(&changes).expect("listed");
        job.stopper.expect("it can be stopped").stop();
        let report = timeout(Duration::from_secs(20), converting)
            .await
            .expect("it does not wait")
            .expect("the task runs")
            .expect("applies");

        assert_eq!(*report.not_attempted, [original]);
        world.is_left_with(&["music/a.flac"]).await;
    }

    #[tokio::test]
    async fn a_program_that_closes_its_output_and_goes_on_can_be_stopped() {
        let world = World::new(
            "here=$(dirname \"$0\"); echo $$ >> \"$here/started\"; exec sleep 60 >&- 2>&-",
        );
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;
        let converting = world.hang(Arc::clone(&changes)).await;

        let job = world.job(&changes).expect("listed");
        job.stopper.expect("it can be stopped").stop();
        let report = timeout(Duration::from_secs(20), converting)
            .await
            .expect("it does not wait")
            .expect("the task runs")
            .expect("applies");

        assert_eq!(*report.not_attempted, [original]);
        world.is_left_with(&["music/a.flac"]).await;
    }

    #[tokio::test]
    async fn a_failure_does_not_stop_the_next_file() {
        let script = format!(
            "case \"$1\" in *a.flac) exit 1;; esac\n{}",
            makes("no-tags.mp3")
        );
        let world = World::new(&script);
        let first = world.put("no-tags.flac", "a.flac");
        let second = world.put("no-tags.flac", "b.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&first, &second]).await;

        let report = world.apply(changes).await;

        let failed: Vec<&Path> = report.unconverted.iter().map(|file| &*file.path).collect();
        let made: Vec<&Path> = report.applied.iter().map(|file| &*file.path).collect();
        assert_eq!((failed, made), (vec![&*first], vec![&*second]));
        assert_eq!(
            world.files_made(),
            ["music/a.flac", "music/b.flac", "out/b.mp3"]
        );
    }

    #[tokio::test]
    async fn a_copy_with_another_sample_rate_or_channels_is_named() {
        let world = World::new(&format!("cp '{}' \"$2\"", odd("mono-48k.mp3").display()));
        let original = world.put("no-tags.flac", "a.flac");
        world.scan(world.root().join("music")).await;
        let changes = world.changes(&[&original]).await;

        let report = world.apply(changes).await;

        let [applied] = &*report.applied else {
            panic!("{report:?}");
        };
        let change = applied.stream_change.expect("another shape");
        assert_eq!(
            (change.from.sample_rate.get(), change.from.channels.get()),
            (44_100, 2)
        );
        assert_eq!(
            (change.to.sample_rate.get(), change.to.channels.get()),
            (48_000, 1)
        );
    }
}
