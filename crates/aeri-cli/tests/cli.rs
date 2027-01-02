//! Runs the built `aeri` binary as a user would.

#[cfg(test)]
mod tests {
    use std::process::{Command, Output, Stdio};

    fn command(args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aeri"));
        command
            .args(args)
            // CI sets these, and they append a stack trace a user would not see.
            .env_remove("RUST_BACKTRACE")
            .env_remove("RUST_LIB_BACKTRACE");
        command
    }

    fn aeri(args: &[&str]) -> Output {
        command(args).output().expect("the aeri binary starts")
    }

    #[test]
    fn help_lists_the_play_command() {
        let output = aeri(&["--help"]);

        assert!(
            output.status.success(),
            "aeri --help exited with {}",
            output.status
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("play"));
    }

    /// Each command for a running aeri, with a value where it takes one.
    const REMOTE: [&[&str]; 10] = [
        &["pause"],
        &["toggle"],
        &["stop"],
        &["next"],
        &["previous"],
        &["seek", "-10"],
        &["volume", "-6"],
        &["order", "shuffle"],
        &["status"],
        &["queue", "song.flac"],
    ];

    #[test]
    fn help_lists_the_commands_for_a_running_aeri() {
        let output = aeri(&["--help"]);
        let help = String::from_utf8_lossy(&output.stdout);

        for command in REMOTE.map(|line| line[0]) {
            assert!(
                help.lines()
                    .any(|line| line.trim_start().starts_with(command)),
                "{command} is not in {help}"
            );
        }
    }

    #[test]
    fn with_no_aeri_running_each_command_fails_and_says_what_to_start() {
        let directory = tempfile::tempdir().expect("the directory is created");
        let database = directory.path().join("library.db");

        for line in REMOTE {
            let name = line[0];
            let output = command(line)
                .arg("--database")
                .arg(&database)
                .output()
                .expect("the aeri binary starts");
            let stderr = String::from_utf8_lossy(&output.stderr);

            assert!(!output.status.success(), "{name} exited successfully");
            assert!(
                stderr.contains("start `aeri-gui` or `aeri play`"),
                "{name}: {stderr:?}"
            );
        }
        assert!(!database.exists(), "a library was made");
    }

    #[test]
    fn playing_a_missing_file_fails_and_names_it() {
        let output = aeri(&["play", "no-such-file.flac"]);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(!output.status.success(), "aeri exited successfully");
        assert!(stderr.starts_with("Error:"), "stderr was {stderr:?}");
        assert!(
            stderr.contains("no-such-file.flac"),
            "stderr was {stderr:?}"
        );
    }

    /// A library database and a music directory with fixture files, in a temporary directory.
    struct World {
        directory: tempfile::TempDir,
    }

    impl World {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("the directory is created");
            fs_err::create_dir(directory.path().join("music")).expect("the music directory");
            Self { directory }
        }

        fn music(&self) -> std::path::PathBuf {
            fs_err::canonicalize(self.directory.path().join("music")).expect("it exists")
        }

        fn put(&self, fixture: &str, to: &str) -> std::path::PathBuf {
            let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../aeri-library/tests/fixtures")
                .join(fixture);
            let path = self.music().join(to);
            fs_err::copy(from, &path).expect("the fixture is copied");
            path
        }

        /// The folder that is the Trash of the aeri this world runs.
        fn trash(&self) -> std::path::PathBuf {
            self.directory.path().join("trash")
        }

        fn command(&self, args: &[&str]) -> Command {
            let database = self.directory.path().join("library.db");
            let config = self.directory.path().join("config.toml");
            let mut line = vec![
                "--database",
                database.to_str().expect("UTF-8"),
                "--config",
                config.to_str().expect("UTF-8"),
            ];
            line.extend(args);
            let mut command = command(&line);
            // A test leaves the tester's own Trash alone.
            command.env("AERI_TEST_TRASH", self.trash());
            command
        }

        fn aeri(&self, args: &[&str]) -> Output {
            self.command(args).output().expect("the aeri binary starts")
        }

        fn stdout(&self, args: &[&str]) -> String {
            let output = self.aeri(args);
            assert!(
                output.status.success(),
                "aeri {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).into_owned()
        }

        fn stderr_of_failure(&self, args: &[&str]) -> String {
            let output = self.aeri(args);
            assert!(!output.status.success(), "aeri {args:?} succeeded");
            String::from_utf8_lossy(&output.stderr).into_owned()
        }
    }

    #[test]
    fn playing_with_nothing_stored_says_there_is_nothing_to_play() {
        let world = World::new();

        let stderr = world.stderr_of_failure(&["play"]);

        assert!(stderr.contains("nothing to play"), "{stderr}");
    }

    #[test]
    fn a_query_that_starts_with_a_dash_leaves_out_what_it_matches() {
        let world = World::new();
        world.put("no-tags.flac", "live.flac");
        world.put("no-tags.flac", "studio.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);

        let unplayed = world.stdout(&["search", "-has:last_played", "--format", "{title}"]);
        let studio = world.stdout(&["search", "-title:live"]);

        assert_eq!(unplayed, "live\nstudio\n");
        assert_eq!(studio, "studio\n");
    }

    #[test]
    fn health_prints_each_finding_with_its_files_and_exits_with_1() {
        let world = World::new();
        let path = world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);

        let output = world.aeri(&["health"]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(1), "{stdout}");
        let file = format!("  \"{}\"", path.display());
        assert!(
            stdout.starts_with(&format!("missing TITLE\n{file}\n")),
            "{stdout}"
        );
        assert!(stdout.ends_with("\n5 findings\n"), "{stdout}");
    }

    #[test]
    fn health_prints_each_group_of_duplicates() {
        let world = World::new();
        let first = world.put("id3v23-utf16.mp3", "a.mp3");
        let second = world.put("id3v23-utf16.mp3", "b.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);

        let output = world.aeri(&["health"]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        let group = format!("\n  \"{}\"\n  \"{}\"\n", first.display(), second.display());
        assert!(stdout.contains("one track more than once: "), "{stdout}");
        assert!(stdout.contains(&group), "{stdout}");
    }

    #[test]
    fn health_prints_what_is_wrong_on_disk_with_the_rest() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let noise = world.music().join("noise.flac");
        fs_err::write(&noise, b"not audio").expect("written");

        let output = world.aeri(&["health"]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(1), "{stdout}");
        let found = format!("\nnot a FLAC or MP3 file\n  \"{}\"\n", noise.display());
        assert!(stdout.contains(&found), "{stdout}");
        assert!(stdout.ends_with("\n6 findings\n"), "{stdout}");
    }

    #[test]
    fn health_of_a_library_with_nothing_wrong_exits_with_0() {
        let world = World::new();

        assert_eq!(world.stdout(&["health"]), "nothing to report\n");
    }

    #[test]
    fn health_of_a_library_that_cannot_be_opened_exits_with_2() {
        let world = World::new();
        fs_err::create_dir(world.directory.path().join("library.db"))
            .expect("a directory where the database goes");

        let output = world.aeri(&["health"]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.starts_with("Error:"), "{stderr}");
    }

    #[test]
    fn scanning_reports_what_it_found_and_a_second_scan_finds_nothing_new() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        world.put("id3v23-utf16.mp3", "b.mp3");
        let music = world.music().display().to_string();

        let first = world.stdout(&["scan", &music]);
        let second = world.stdout(&["scan", &music]);

        assert_eq!(
            first.trim(),
            "2 added, 0 changed, 0 unchanged, 0 moved, 0 missing, 0 unreadable"
        );
        assert_eq!(
            second.trim(),
            "0 added, 0 changed, 2 unchanged, 0 moved, 0 missing, 0 unreadable"
        );
    }

    #[test]
    fn a_database_another_aeri_has_open_is_refused_and_named() {
        let world = World::new();
        let database = world.directory.path().join("library.db");
        let lock = fs_err::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(world.directory.path().join("library.db.lock"))
            .expect("the lock file is created");
        lock.try_lock().expect("nobody else holds the lock");
        let music = world.music().display().to_string();

        let stderr = world.stderr_of_failure(&["scan", &music]);

        assert!(stderr.starts_with("Error:"), "{stderr}");
        assert!(
            stderr.contains("another aeri has") && stderr.contains(&database.display().to_string()),
            "{stderr}"
        );
        assert!(!database.exists(), "the refused scan created the database");
    }

    #[test]
    fn scanning_a_directory_that_is_not_there_fails_and_names_it() {
        let world = World::new();

        let stderr = world.stderr_of_failure(&["scan", "/no/such/directory"]);

        assert!(stderr.contains("/no/such/directory"), "{stderr}");
    }

    #[test]
    fn a_playlist_is_imported_stored_and_exported_across_runs() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        world.put("id3v23-utf16.mp3", "b.mp3");
        let source = world.music().join("Road Trip.m3u8");
        fs_err::write(&source, "a.flac\nb.mp3\n").expect("the playlist is written");

        let imported = world.stdout(&["import", &source.display().to_string()]);
        let out = world.music().join("copy.m3u8");
        let out_name = out.display().to_string();
        let exported = world.stdout(&["export", "Road Trip", &out_name]);

        assert_eq!(
            imported.trim(),
            "imported 2 tracks into the playlist \"Road Trip\""
        );
        assert_eq!(exported.trim(), format!("wrote 2 tracks to {out_name}"));
        let text = fs_err::read_to_string(&out).expect("the file is there");
        assert!(text.starts_with("#EXTM3U\n"), "{text}");
        assert!(
            text.contains("\na.flac\n") && text.contains("\nb.mp3\n"),
            "{text}"
        );
    }

    #[test]
    fn import_names_the_lines_it_leaves_out_and_takes_the_rest() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        let source = world.music().join("mix.m3u");
        fs_err::write(
            &source,
            b"a.flac\nhttp://example.com/x.mp3\nse\xf1or.flac\n",
        )
        .expect("the playlist is written");

        let output = world.aeri(&["import", &source.display().to_string()]);

        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "imported 1 track into the playlist \"mix\""
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("line 2 is a URL"), "{stderr}");
        assert!(stderr.contains("line 3 is not UTF-8"), "{stderr}");
    }

    #[test]
    fn exporting_over_a_file_needs_force() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        let source = world.music().join("list.m3u8");
        fs_err::write(&source, "a.flac\n").expect("the playlist is written");
        world.stdout(&["import", &source.display().to_string()]);
        let out = world.music().join("out.m3u8");
        fs_err::write(&out, "precious").expect("written");
        let out_name = out.display().to_string();

        let refused = world.stderr_of_failure(&["export", "list", &out_name]);

        assert!(refused.contains("--force"), "{refused}");
        assert!(refused.contains("out.m3u8"), "{refused}");
        assert_eq!(fs_err::read_to_string(&out).expect("read"), "precious");
        world.stdout(&["export", "list", &out_name, "--force"]);
        assert!(
            fs_err::read_to_string(&out)
                .expect("read")
                .starts_with("#EXTM3U")
        );
    }

    #[test]
    fn a_hostile_name_an_export_leaves_out_is_escaped_on_one_line() {
        let world = World::new();
        world.put("no-tags.flac", "a\n\x1b[31mred.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        world.stdout(&["autoplaylist", "all", "red"]);
        let out = world.music().join("out.m3u8");

        let output = world.aeri(&["export", "all", &out.display().to_string()]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let line = stderr.strip_suffix('\n').expect("a whole line");
        assert!(!line.contains(char::is_control), "{stderr:?}");
        assert!(line.contains("a\\n\\u{1b}[31mred.flac"), "{stderr}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.trim_end_matches('\n').contains(char::is_control));
    }

    #[test]
    fn exporting_a_playlist_that_does_not_exist_names_the_ones_that_do() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        let source = world.music().join("Mix.m3u8");
        fs_err::write(&source, "a.flac\n").expect("the playlist is written");
        world.stdout(&["import", &source.display().to_string()]);

        let stderr = world.stderr_of_failure(&["export", "Nope", "/tmp/never-written.m3u8"]);

        assert!(
            stderr.contains("Nope") && stderr.contains("Mix"),
            "{stderr}"
        );
    }

    /// Lines, with no control character but their endings.
    fn assert_printable(said: &str) {
        assert!(
            said.lines().all(|line| !line.contains(char::is_control)),
            "{said:?}"
        );
    }

    #[test]
    fn an_error_and_its_causes_escape_a_hostile_name_and_keep_their_lines() {
        let world = World::new();
        let missing = world.music().join("a\n\x1b[31mred.flac");
        let missing = missing.to_str().expect("UTF-8");

        for (args, first) in [
            (&["play", missing][..], "Error: cannot play"),
            (&["scan", missing], "Error: cannot scan "),
            (
                &["reconnect", missing, "new.flac"],
                "Error: cannot reconnect ",
            ),
        ] {
            let stderr = world.stderr_of_failure(args);

            assert_printable(&stderr);
            assert!(stderr.starts_with(first), "{stderr}");
            assert!(stderr.contains("\n\nCaused by:\n    "), "{stderr}");
            assert!(stderr.contains("a\\n\\u{1b}[31mred.flac"), "{stderr}");
            assert!(!stderr.to_lowercase().contains("backtrace"), "{stderr}");
        }
    }

    #[test]
    fn a_reconnected_line_escapes_hostile_names() {
        let world = World::new();
        let old = world.put("no-tags.flac", "a\n\x1b[31mred.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let new = world.music().join("c\n\x1b[31mred.flac");
        fs_err::rename(&old, &new).expect("renamed");

        let said = world.stdout(&[
            "reconnect",
            old.to_str().expect("UTF-8"),
            new.to_str().expect("UTF-8"),
        ]);

        let music = world.music().display().to_string();
        assert_eq!(
            said,
            format!(
                "reconnected {music}/a\\n\\u{{1b}}[31mred.flac to {music}/c\\n\\u{{1b}}[31mred.flac\n"
            )
        );
    }

    #[test]
    fn restoring_a_copy_escapes_a_hostile_name() {
        let world = World::new();
        import(&world, "first");
        let copy = world.directory.path().join("a\n\x1b[31mred.db");
        fs_err::copy(world.directory.path().join("library.db"), &copy).expect("copied");

        let said = world.stdout(&["restore", copy.to_str().expect("UTF-8")]);
        let none = aeri(&["--database", copy.to_str().expect("UTF-8"), "restore"]);

        assert_eq!(said.lines().count(), 1, "{said:?}");
        assert_printable(&said);
        let none = String::from_utf8_lossy(&none.stdout);
        assert!(none.starts_with("there are no copies of "), "{none:?}");
        assert_eq!(none.lines().count(), 1, "{none:?}");
        assert_printable(&none);
    }

    #[test]
    fn a_log_line_escapes_a_hostile_name() {
        let world = World::new();
        fs_err::write(world.music().join("a\n\r\x1b[31mred.flac"), "not audio").expect("written");

        let output = world.aeri(&["scan", world.music().to_str().expect("UTF-8")]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_printable(&stderr);
        assert!(
            stderr.lines().any(|line| line.contains(" WARN ")
                && line.ends_with("a\\n\\r\\u{1b}[31mred.flac")),
            "{stderr:?}"
        );
    }

    #[test]
    fn an_export_to_a_hostile_name_escapes_it() {
        let world = World::new();
        import(&world, "first");
        let out = world.music().join("a\n\x1b[31mred.m3u8");

        let said = world.stdout(&["export", "first", out.to_str().expect("UTF-8")]);

        assert_eq!(said.lines().count(), 1, "{said:?}");
        assert_printable(&said);
    }

    #[test]
    fn exporting_when_the_library_has_no_playlists_says_so() {
        let world = World::new();

        let stderr = world.stderr_of_failure(&["export", "Anything", "/tmp/never-written.m3u8"]);

        assert!(stderr.contains("has none"), "{stderr}");
    }

    #[test]
    fn importing_a_file_that_is_not_there_fails_and_names_it() {
        let world = World::new();

        let stderr = world.stderr_of_failure(&["import", "/no/such/list.m3u8"]);

        assert!(stderr.contains("/no/such/list.m3u8"), "{stderr}");
    }

    #[test]
    fn a_reconnected_track_is_in_its_playlist_at_its_new_path() {
        let world = World::new();
        let old = world.put("no-tags.flac", "a.flac");
        let source = world.music().join("list.m3u8");
        fs_err::write(&source, "a.flac\n").expect("the playlist is written");
        world.stdout(&["import", &source.display().to_string()]);
        let new = world.music().join("b.flac");
        fs_err::rename(&old, &new).expect("renamed");
        let (old, new) = (old.display().to_string(), new.display().to_string());

        let said = world.stdout(&["reconnect", &old, &new]);

        assert_eq!(said.trim(), format!("reconnected {old} to {new}"));
        let out = world.music().join("out.m3u8");
        world.stdout(&["export", "list", &out.display().to_string()]);
        let text = fs_err::read_to_string(&out).expect("the file was written");
        assert!(text.contains("\nb.flac\n"), "{text}");
    }

    #[test]
    fn a_reconnect_of_a_file_that_is_still_there_fails_and_says_why() {
        let world = World::new();
        let old = world.put("no-tags.flac", "a.flac").display().to_string();
        let new = world.put("no-tags.flac", "b.flac").display().to_string();
        world.stdout(&["scan", &world.music().display().to_string()]);

        let stderr = world.stderr_of_failure(&["reconnect", &old, &new]);

        assert!(stderr.contains("there is still a file at"), "{stderr}");
    }

    impl World {
        /// What the playlist `list` holds, as an export names it.
        fn exported(&self) -> String {
            let out = self.music().join("out.m3u8");
            self.stdout(&["export", "list", &out.display().to_string(), "--force"]);
            fs_err::read_to_string(&out).expect("the file was written")
        }

        /// A playlist of `files`, all in a library folder that is then renamed from `before`
        /// to `after`, which is scanned.
        fn renamed_library_folder(&self, files: &[&str]) {
            let before = self.music().join("before");
            fs_err::create_dir(&before).expect("the folder");
            for file in files {
                self.put("no-tags.flac", &format!("before/{file}"));
            }
            let source = self.music().join("list.m3u8");
            let lines: Vec<String> = files
                .iter()
                .map(|file| format!("before/{file}\n"))
                .collect();
            fs_err::write(&source, lines.concat()).expect("the playlist is written");
            self.stdout(&["scan", &before.display().to_string()]);
            self.stdout(&["import", &source.display().to_string()]);
            let after = self.music().join("after");
            fs_err::rename(&before, &after).expect("renamed");
            self.stdout(&["scan", &after.display().to_string()]);
        }

        fn quoted(&self, file: &str) -> String {
            format!("{:?}", self.music().join(file).display().to_string())
        }
    }

    #[test]
    fn reconnect_without_paths_lists_what_may_have_moved_and_changes_nothing() {
        let world = World::new();
        world.renamed_library_folder(&["a.flac"]);

        let said = world.stdout(&["reconnect"]);

        let (old, new) = (world.quoted("before/a.flac"), world.quoted("after/a.flac"));
        assert_eq!(
            said,
            format!(
                "{old} may now be {new}\n1 track may have moved; nothing was changed. --write \
                 reconnects each track that has one candidate\n"
            )
        );
        let text = world.exported();
        assert!(text.contains("\nbefore/a.flac\n"), "{text}");
    }

    #[test]
    fn reconnect_with_write_reconnects_the_tracks_of_a_renamed_library_folder() {
        let world = World::new();
        world.renamed_library_folder(&["a.flac"]);

        let said = world.stdout(&["reconnect", "--write"]);

        let (old, new) = (
            world.music().join("before/a.flac"),
            world.music().join("after/a.flac"),
        );
        assert_eq!(
            said,
            format!("reconnected {} to {}\n", old.display(), new.display())
        );
        let text = world.exported();
        assert!(text.contains("\nafter/a.flac\n"), "{text}");
    }

    #[test]
    fn reconnect_with_write_names_a_track_with_several_candidates_and_leaves_it() {
        let world = World::new();
        world.renamed_library_folder(&["a.flac"]);
        world.put("no-tags.flac", "after/b.flac");
        world.stdout(&["scan", &world.music().join("after").display().to_string()]);
        let old = world.quoted("before/a.flac");
        let (one, two) = (world.quoted("after/a.flac"), world.quoted("after/b.flac"));

        let listed = world.stdout(&["reconnect"]);
        let written = world.aeri(&["reconnect", "--write"]);

        let both = format!("{old} may be one of:\n  {one}\n  {two}\n");
        assert!(listed.starts_with(&both), "{listed}");
        assert!(written.status.success());
        assert_eq!(String::from_utf8_lossy(&written.stdout), "");
        // The library also warns that it cannot watch the folder that was renamed away.
        let line =
            format!("left alone {old}: several files may be it; name one with `reconnect OLD NEW`");
        let stderr = String::from_utf8_lossy(&written.stderr);
        assert!(stderr.lines().any(|said| said == line), "{stderr}");
        let text = world.exported();
        assert!(text.contains("\nbefore/a.flac\n"), "{text}");
    }

    #[test]
    fn reconnect_with_write_leaves_two_tracks_that_only_one_file_may_be() {
        let world = World::new();
        world.renamed_library_folder(&["a.flac", "b.flac"]);
        fs_err::remove_file(world.music().join("after/b.flac")).expect("removed");

        let written = world.aeri(&["reconnect", "--write"]);

        assert!(written.status.success());
        assert_eq!(String::from_utf8_lossy(&written.stdout), "");
        let stderr = String::from_utf8_lossy(&written.stderr);
        for track in ["before/a.flac", "before/b.flac"] {
            let line = format!(
                "left alone {}: another track may be the same file; name one with \
                 `reconnect OLD NEW`",
                world.quoted(track)
            );
            assert!(stderr.contains(&line), "{stderr}");
        }
    }

    #[test]
    fn reconnect_with_nothing_moved_says_so() {
        let world = World::new();

        for args in [&["reconnect"][..], &["reconnect", "--write"][..]] {
            assert_eq!(
                world.stdout(args),
                "no track that a playlist or the queue holds may have moved\n"
            );
        }
    }

    #[test]
    fn reconnect_takes_both_paths_or_neither_and_writes_only_without_them() {
        let world = World::new();

        let one = world.stderr_of_failure(&["reconnect", "old.flac"]);
        let both = world.stderr_of_failure(&["reconnect", "old.flac", "new.flac", "--write"]);

        assert!(one.contains("<NEW>"), "{one}");
        assert!(both.contains("--write"), "{both}");
    }

    #[test]
    fn reconnect_help_describes_the_command_with_and_without_paths() {
        let world = World::new();

        let help = world.stdout(&["reconnect", "--help"]);

        for part in ["OLD", "NEW", "--write", "Without paths"] {
            assert!(help.contains(part), "{help}");
        }
    }

    fn fails_naming(args: &[&str], needle: &str) {
        let output = aeri(args);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(!output.status.success(), "aeri exited successfully");
        assert!(stderr.starts_with("Error:"), "stderr was {stderr:?}");
        assert!(stderr.contains(needle), "stderr was {stderr:?}");
    }

    #[test]
    fn a_directory_with_nothing_playable_fails_and_names_it() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        fs_err::write(scratch.path().join("readme.txt"), "not audio").expect("the file is written");
        let dir = scratch.path().display().to_string();

        fails_naming(&["play", &dir], "no playable files in");
        fails_naming(&["play", &dir], &dir);
    }

    #[test]
    fn a_playlist_that_lists_nothing_fails_and_names_it() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        let list = scratch.path().join("none.m3u");
        fs_err::write(&list, "#EXTM3U\n# nothing\n").expect("the file is written");
        let list = list.display().to_string();

        fails_naming(&["play", &list], "lists nothing to play");
        fails_naming(&["play", &list], &list);
    }

    #[test]
    fn a_file_that_is_neither_audio_nor_a_playlist_fails_before_anything_plays() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        let notes = scratch.path().join("notes.txt");
        fs_err::write(&notes, "not audio").expect("the file is written");
        let notes = notes.display().to_string();

        fails_naming(&["play", &notes], "is not an audio file or a playlist");
        fails_naming(&["play", &notes], &notes);
    }

    #[test]
    fn an_empty_directory_among_good_inputs_is_still_an_error() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        let good = scratch.path().join("a.flac");
        fs_err::write(&good, "").expect("the file is written");
        let empty = scratch.path().join("empty");
        fs_err::create_dir(&empty).expect("the directory is created");

        fails_naming(
            &[
                "play",
                &good.display().to_string(),
                &empty.display().to_string(),
            ],
            "no playable files in",
        );
    }

    #[test]
    fn play_names_the_lines_of_a_playlist_it_leaves_out() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        let list = scratch.path().join("mix.m3u");
        fs_err::write(&list, b"http://example.com/x.mp3\nse\xf1or.flac\n")
            .expect("the file is written");
        let list = list.display().to_string();

        let output = aeri(&["play", &list]);

        assert!(!output.status.success(), "aeri exited successfully");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("line 1 is a URL"), "{stderr}");
        assert!(stderr.contains("line 2 is not UTF-8"), "{stderr}");
        assert!(stderr.contains("lists nothing to play"), "{stderr}");
    }

    #[test]
    fn a_left_out_line_cannot_send_control_characters_to_the_terminal() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        let list = scratch.path().join("mix.m3u");
        fs_err::write(&list, "http://x\u{1b}]0;owned\u{7}\n").expect("the file is written");

        let output = aeri(&["play", &list.display().to_string()]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("\\u{1b}]0;owned\\u{7}"), "{stderr:?}");
        assert!(!stderr.contains('\u{1b}'), "{stderr:?}");
    }

    #[test]
    fn one_missing_path_among_good_ones_fails_before_anything_plays() {
        let scratch = tempfile::tempdir().expect("the directory is created");
        let good = scratch.path().join("a.flac");
        fs_err::write(&good, "").expect("the file is written");

        fails_naming(
            &["play", &good.display().to_string(), "no-such-file.flac"],
            "no-such-file.flac",
        );
    }

    #[test]
    fn a_volume_that_is_not_a_number_is_a_usage_error() {
        let output = aeri(&["play", "--volume", "loud", "a.flac"]);

        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("decibels"));
    }

    #[test]
    fn help_lists_the_play_flags() {
        let output = aeri(&["play", "--help"]);
        let stdout = String::from_utf8_lossy(&output.stdout);

        for flag in [
            "--order",
            "--volume",
            "--replaygain",
            "shuffle",
            "repeat-playlist",
        ] {
            assert!(stdout.contains(flag), "missing {flag} in {stdout}");
        }
    }

    fn furnished() -> World {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        world.put("id3v23-utf16.mp3", "b.mp3");
        world.put("id3v24-multi-artist.mp3", "c.mp3");
        let music = world.music().display().to_string();
        world.stdout(&["scan", &music]);
        world
    }

    #[test]
    fn search_prints_the_matches_one_to_a_line_in_query_order() {
        let world = furnished();

        let found = world.stdout(&["search", "unicode OR trio sort:-title"]);

        assert_eq!(found, "A, B, C — Trio\nBjörk — Café Ünïcode ♪\n");
    }

    #[test]
    fn search_ignores_accents_and_takes_a_format() {
        let world = furnished();

        let found = world.stdout(&["search", "bjork cafe", "--format", "{title} / {filename}"]);

        assert_eq!(found, "Café Ünïcode ♪ / b\n");
    }

    #[test]
    fn search_with_no_match_prints_nothing_and_succeeds() {
        let world = furnished();

        assert_eq!(world.stdout(&["search", "nothing-like-this"]), "");
    }

    #[test]
    fn a_track_with_no_tags_is_named_by_its_file() {
        let world = furnished();

        assert_eq!(world.stdout(&["search", "path:a.flac"]), "a\n");
    }

    /// What `aeri` prints when its standard output is a terminal, whose line endings are `\r\n`.
    fn on_a_terminal(world: &World, args: &[&str]) -> String {
        use std::io::Read as _;

        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

        let screen = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("a pseudo-terminal");
        grantpt(&screen).expect("granted");
        unlockpt(&screen).expect("unlocked");
        let name = ptsname(&screen, Vec::new()).expect("it has a name");
        let name = name.to_str().expect("UTF-8");
        let mut screen = fs_err::File::from_parts(screen.into(), name);
        let (terminal, _) = fs_err::OpenOptions::new()
            .write(true)
            .open(name)
            .expect("the terminal opens")
            .into_parts();
        // The command holds the terminal open, and the screen ends only once nothing does.
        let mut child = world
            .command(args)
            .stdout(terminal)
            .spawn()
            .expect("the aeri binary starts");

        let mut said = Vec::new();
        // Linux reports the end of a pseudo-terminal as an error, after all it had to say.
        let _ = screen.read_to_end(&mut said);
        assert!(child.wait().expect("it ends").success(), "aeri {args:?}");
        String::from_utf8(said).expect("UTF-8")
    }

    /// A library with one track that has a hostile name and no tags, and one with a hostile title.
    fn hostile() -> World {
        let world = World::new();
        world.put("no-tags.flac", "a\n\t\x1b[31mred.flac");
        world.put("no-tags.flac", "b.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        world.stdout(&[
            "tag",
            "filename:=b",
            "--set",
            "title=b\n\t\x1b[31mred",
            "--write",
        ]);
        world
    }

    #[test]
    fn search_in_a_terminal_escapes_a_hostile_name_and_tag_but_not_the_format() {
        let world = hostile();

        let found = on_a_terminal(&world, &["search", "", "--format", "{title}\t{codec}"]);

        assert_eq!(
            found,
            "a\\n\\t\\u{1b}[31mred\tFLAC\r\nb\\n\\t\\u{1b}[31mred\tFLAC\r\n"
        );
    }

    #[test]
    fn search_into_a_pipe_prints_a_hostile_name_and_tag_as_they_are() {
        let world = hostile();

        let found = world.stdout(&["search", "", "--format", "{title}\t{codec}"]);

        assert_eq!(found, "a\n\t\x1b[31mred\tFLAC\nb\n\t\x1b[31mred\tFLAC\n");
    }

    #[test]
    fn a_mistake_in_a_query_is_shown_under_a_caret_and_fails() {
        let world = furnished();

        let stderr = world.stderr_of_failure(&["search", "{shout(artist)}:x"]);

        assert_eq!(
            stderr,
            "error: unknown function `shout`\n  {shout(artist)}:x\n   ^^^^^\n"
        );
    }

    #[test]
    fn a_mistake_in_a_format_is_shown_under_a_caret_and_fails() {
        let world = furnished();

        let stderr = world.stderr_of_failure(&["search", "", "--format", "é {shout(a)}"]);

        assert_eq!(
            stderr,
            "error: unknown function `shout`\n  é {shout(a)}\n     ^^^^^\n"
        );
    }

    #[test]
    fn the_settings_file_is_written_on_first_use_and_its_chains_are_followed() {
        let world = furnished();
        let config = world.directory.path().join("config.toml");
        assert!(config.exists(), "the first run writes the file");

        fs_err::write(&config, "[fallbacks]\ntitle = []\n").expect("the file is edited");

        assert_eq!(world.stdout(&["search", "path:a.flac"]), "\n");
    }

    #[test]
    fn an_autoplaylist_is_made_kept_and_listed_by_the_next_run() {
        let world = furnished();

        let made = world.stdout(&["autoplaylist", "Unicode", "bjork OR trio sort:title"]);
        let again = world.stderr_of_failure(&["autoplaylist", "Unicode", "bjork"]);
        let bad = world.stderr_of_failure(&["autoplaylist", "Other", "{shout(a)}:x"]);

        assert_eq!(made.trim(), "made the autoplaylist \"Unicode\": 2 tracks");
        assert!(again.contains("already exists"), "{again}");
        assert!(bad.starts_with("error: unknown function"), "{bad}");
        let exported = world.music().join("out.m3u8");
        let name = exported.display().to_string();
        world.stdout(&["export", "Unicode", &name]);
        let text = fs_err::read_to_string(&exported).expect("the file was written");
        assert_eq!(
            text.lines().filter(|line| !line.starts_with('#')).count(),
            2
        );
    }

    #[test]
    fn a_query_with_no_sort_is_listed_by_artist_and_a_sort_of_its_own_wins() {
        let world = furnished();

        let by_default = world.stdout(&["search", ""]);
        let by_title = world.stdout(&["search", "sort:-title"]);

        assert_eq!(by_default, "A, B, C — Trio\nBjörk — Café Ünïcode ♪\na\n");
        assert_eq!(by_title.lines().next(), Some("A, B, C — Trio"));
        assert_eq!(by_title.lines().last(), Some("a"));
    }

    /// Two tagged files, scanned.
    fn tagged() -> (World, [std::path::PathBuf; 2]) {
        let world = World::new();
        let paths = [
            world.put("id3v23-utf16.mp3", "a.mp3"),
            world.put("custom-field.flac", "b.flac"),
        ];
        let music = world.music().display().to_string();
        world.stdout(&["scan", &music]);
        (world, paths)
    }

    fn bytes(paths: &[std::path::PathBuf]) -> Vec<Vec<u8>> {
        paths
            .iter()
            .map(|path| fs_err::read(path).expect("the file is read"))
            .collect()
    }

    #[test]
    fn a_dry_run_shows_every_change_and_leaves_every_byte() {
        let (world, paths) = tagged();
        let before = bytes(&paths);

        let shown = world.stdout(&["tag", "", "--set", "ALBUM=X"]);

        for path in &paths {
            assert!(shown.contains(&format!("{path:?}\n  ALBUM: ")), "{shown}");
        }
        assert_eq!(shown.matches(" → \"X\"\n").count(), 2, "{shown}");
        assert!(
            shown.ends_with(
                "\n2 files would change; nothing was written. Use --write to write them\n"
            ),
            "{shown}"
        );
        assert_eq!(bytes(&paths), before);
    }

    #[test]
    fn a_dry_run_shows_no_log_line_from_the_tag_writer() {
        // custom-field.flac has no PADDING block, which lofty warns about.
        let (world, _paths) = tagged();

        let output = world.aeri(&["tag", "", "--set", "ALBUM=X"]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(!stderr.contains("lofty"), "{stderr}");
    }

    #[test]
    fn a_warning_of_aeris_own_is_shown() {
        let world = World::new();
        fs_err::write(world.music().join("broken.flac"), "not audio").expect("written");

        let output = world.aeri(&["scan", &world.music().display().to_string()]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("WARN") && stderr.contains("cannot read the file"),
            "{stderr}"
        );
    }

    #[test]
    fn a_write_changes_the_files_and_the_library_has_the_new_tags() {
        let (world, _paths) = tagged();

        let shown = world.stdout(&["tag", "", "--set", "ALBUM=X", "--write"]);

        assert!(shown.ends_with("\nwrote 2 files\n"), "{shown}");
        assert_eq!(
            world.stdout(&["search", "", "--format", "{album}"]),
            "X\nX\n"
        );
        let scanned = world.stdout(&["scan", &world.music().display().to_string()]);
        assert!(
            scanned.starts_with("0 added, 0 changed, 2 unchanged"),
            "{scanned}"
        );
    }

    #[test]
    fn add_appends_a_value_and_remove_takes_a_field_away() {
        let world = World::new();
        world.put("id3v23-utf16.mp3", "a.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);

        let shown = world.stdout(&[
            "tag", "", "--add", "ARTIST=Z", "--remove", "TITLE", "--write",
        ]);

        assert!(
            shown.contains("  ARTIST: \"Björk\" → \"Björk\", \"Z\"\n"),
            "{shown}"
        );
        assert!(
            shown.contains("  TITLE: \"Café Ünïcode ♪\" → (none)\n"),
            "{shown}"
        );
        assert!(shown.ends_with("\nwrote 1 file\n"), "{shown}");
        let again = world.stdout(&["tag", "", "--add", "ARTIST=Z", "--remove", "TITLE"]);
        assert_eq!(again, "0 files would change\n");
    }

    #[test]
    fn an_edit_that_changes_nothing_says_so_and_succeeds() {
        let (world, paths) = tagged();
        let before = bytes(&paths);

        for line in [
            &["tag", "nothing-like-this", "--set", "ALBUM=X", "--write"][..],
            &["tag", "", "--remove", "NO-SUCH-FIELD", "--write"],
        ] {
            assert_eq!(world.stdout(line), "0 files would change\n", "{line:?}");
        }
        assert_eq!(bytes(&paths), before);
    }

    #[test]
    fn one_file_that_cannot_be_written_stops_the_whole_write() {
        let (world, paths) = tagged();
        let before = bytes(&paths);
        let mut permissions = fs_err::metadata(&paths[0]).expect("there").permissions();
        permissions.set_readonly(true);
        fs_err::set_permissions(&paths[0], permissions).expect("made read-only");

        for write in [&["--write"][..], &[]] {
            let mut line = vec!["tag", "", "--set", "ALBUM=X"];
            line.extend(write);

            let output = world.aeri(&line);

            assert!(!output.status.success(), "{line:?}");
            let shown = String::from_utf8_lossy(&output.stdout);
            assert!(
                shown.contains(&format!("{:?}: cannot be written: ", paths[0])),
                "{shown}"
            );
            assert!(!shown.contains("would change"), "{shown}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.ends_with("Error: 1 of 2 files cannot be written; nothing was written\n"),
                "{stderr}"
            );
            assert_eq!(bytes(&paths), before);
        }
    }

    #[test]
    fn skip_unwritable_writes_the_other_files_and_names_those_left_out() {
        let (world, paths) = tagged();
        let before = fs_err::read(&paths[0]).expect("there");
        let mut permissions = fs_err::metadata(&paths[0]).expect("there").permissions();
        permissions.set_readonly(true);
        fs_err::set_permissions(&paths[0], permissions).expect("made read-only");
        let left_out = format!("left out {:?}\n", paths[0]);
        let line = ["tag", "", "--set", "ALBUM=X", "--skip-unwritable"];

        for (write, ending) in [
            (
                &[][..],
                "\n1 file would change; nothing was written. Use --write to write it\n",
            ),
            (&["--write"], "\nwrote 1 file\n"),
        ] {
            let output = world.aeri(&[&line[..], write].concat());

            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stderr}");
            assert_eq!(stderr, left_out);
            let shown = String::from_utf8_lossy(&output.stdout);
            assert!(
                shown.contains(&format!("{:?}: cannot be written: ", paths[0])),
                "{shown}"
            );
            assert!(shown.ends_with(ending), "{shown}");
        }
        assert_eq!(fs_err::read(&paths[0]).expect("there"), before);
        let albums = world.stdout(&["search", "", "--format", "{album}"]);
        assert_eq!(
            albums.lines().filter(|&album| album == "X").count(),
            1,
            "{albums}"
        );
    }

    #[test]
    fn skip_unwritable_with_no_file_left_to_write_is_refused() {
        let (world, paths) = tagged();
        for path in &paths {
            let mut permissions = fs_err::metadata(path).expect("there").permissions();
            permissions.set_readonly(true);
            fs_err::set_permissions(path, permissions).expect("made read-only");
        }

        let output = world.aeri(&[
            "tag",
            "",
            "--set",
            "ALBUM=X",
            "--skip-unwritable",
            "--write",
        ]);

        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.ends_with("Error: 2 of 2 files cannot be written; nothing was written\n"),
            "{stderr}"
        );
    }

    /// What a dry run says about a file whose two names for the album artist disagree.
    fn refusal(edits: &[&str]) -> (std::path::PathBuf, String) {
        let world = World::new();
        let path = world.put("id3v24-multi-artist.mp3", "a.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let mut line = vec!["tag", ""];
        line.extend(edits);
        let output = world.aeri(&line);
        assert!(!output.status.success(), "{line:?}");
        (path, String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn refusal_lines<'a>(path: &std::path::Path, shown: &'a str) -> Vec<&'a str> {
        let start = format!("{path:?}: cannot be written: ");
        shown
            .lines()
            .filter_map(|line| line.strip_prefix(&start))
            .collect()
    }

    #[test]
    fn a_file_with_one_problem_is_refused_on_one_line() {
        let (path, shown) = refusal(&["--set", "ALBUM=X"]);

        let lines = refusal_lines(&path, &shown);
        assert_eq!(lines.len(), 1, "{shown}");
        assert!(lines[0].starts_with("TXXX:ALBUMARTIST: "), "{shown}");
        assert!(!shown.contains("\\n"), "{shown}");
    }

    #[test]
    fn a_file_with_two_problems_is_refused_on_a_line_for_each() {
        let (path, shown) = refusal(&["--set", "DATE=soon"]);

        let lines = refusal_lines(&path, &shown);
        assert_eq!(lines.len(), 2, "{shown}");
        assert!(lines[0].starts_with("DATE: \"soon\" "), "{shown}");
        assert!(lines[1].starts_with("TXXX:ALBUMARTIST: "), "{shown}");
        assert!(!shown.contains("\\n"), "{shown}");
    }

    #[test]
    fn a_hostile_name_in_a_refused_tag_is_escaped() {
        let (path, shown) = refusal(&["--set", "A\x1b[2J\nB=x"]);

        let lines = refusal_lines(&path, &shown);
        assert_eq!(lines.len(), 2, "{shown}");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("\"A\\u{1b}[2J\\nB\": ")),
            "{shown}"
        );
        assert!(!shown.contains('\x1b'), "{shown:?}");
    }

    #[test]
    fn replaygain_shows_what_it_measured_and_writes_only_when_told() {
        let world = World::new();
        let file = world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let before = fs_err::read(&file).expect("it reads");

        let output = world.aeri(&["replaygain", ""]);
        // Both are pipes here, which get no progress.
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
        let dry = String::from_utf8_lossy(&output.stdout).into_owned();

        assert!(dry.contains("REPLAYGAIN_TRACK_GAIN: (none) →"), "{dry}");
        assert!(dry.contains("REPLAYGAIN_TRACK_PEAK: (none) →"), "{dry}");
        assert!(dry.contains("1 file would change"), "{dry}");
        assert_eq!(fs_err::read(&file).expect("it reads"), before);

        let written = world.stdout(&["replaygain", "", "--write"]);
        let later = world.stdout(&["replaygain", "", "--write"]);
        let again = world.stdout(&["replaygain", "", "--again"]);

        assert!(written.contains("wrote 1 file"), "{written}");
        assert_eq!(later.trim(), "0 files would change");
        assert_eq!(again.trim(), "0 files would change");
    }

    #[test]
    fn replaygain_names_what_it_cannot_measure_and_goes_on() {
        let world = World::new();
        world.put("no-tags.flac", "a.flac");
        let broken = world.put("no-tags.flac", "b.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        fs_err::write(&broken, "not audio").expect("it is overwritten");

        let output = world.aeri(&["replaygain", ""]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(output.status.success(), "{stderr}");
        assert!(stdout.contains("1 file would change"), "{stdout}");
        assert!(
            stderr.contains("not measured") && stderr.contains("b.flac"),
            "{stderr}"
        );
    }

    /// Two tracks of one album, scanned.
    fn album() -> (World, [std::path::PathBuf; 2]) {
        let world = World::new();
        let paths = [
            world.put("no-tags.flac", "a.flac"),
            world.put("no-tags.flac", "b.flac"),
        ];
        world.stdout(&["scan", &world.music().display().to_string()]);
        world.stdout(&["tag", "", "--set", "ALBUM=Live", "--write"]);
        (world, paths)
    }

    #[test]
    fn replaygain_gives_an_album_its_values_unless_only_track_gain_is_asked_for() {
        let (world, _) = album();

        let only = world.stdout(&["replaygain", "filename:a", "--track-only"]);
        let whole = world.stdout(&["replaygain", "filename:a"]);

        assert!(only.contains("1 file would change"), "{only}");
        assert!(!only.contains("REPLAYGAIN_ALBUM"), "{only}");
        assert!(whole.contains("2 files would change"), "{whole}");
        assert!(whole.contains("REPLAYGAIN_ALBUM_GAIN: (none) →"), "{whole}");
    }

    #[test]
    fn replaygain_says_which_album_gets_no_album_values() {
        let (world, [_, broken]) = album();
        fs_err::write(&broken, "not audio").expect("it is overwritten");

        let output = world.aeri(&["replaygain", ""]);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(output.status.success(), "{stderr}");
        let folder = fs_err::canonicalize(world.music()).expect("it exists");
        let said = format!("no album values: \"Live\" in \"{}\"", folder.display());
        assert!(stderr.contains(&said), "{stderr}");
    }

    #[test]
    fn replaygain_names_an_album_with_an_album_artist_by_it() {
        let (world, [_, broken]) = album();
        world.stdout(&["tag", "", "--set", "ALBUMARTIST=Band", "--write"]);
        fs_err::write(&broken, "not audio").expect("it is overwritten");

        let output = world.aeri(&["replaygain", ""]);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            stderr.contains("no album values: \"Live\" by \"Band\""),
            "{stderr}"
        );
    }

    /// Imports the fixtures as the playlist `name`.
    fn import(world: &World, name: &str) {
        world.put("no-tags.flac", "a.flac");
        let source = world.music().join(format!("{name}.m3u8"));
        fs_err::write(&source, "a.flac\n").expect("the playlist is written");
        world.stdout(&["import", &source.display().to_string()]);
    }

    /// Whether the library has a playlist called `name`: exporting it works.
    fn has_playlist(world: &World, name: &str) -> bool {
        let out = world.music().join("has.m3u8").display().to_string();
        world
            .aeri(&["export", name, &out, "--force"])
            .status
            .success()
    }

    /// Makes the database one an aeri from the future wrote.
    fn make_newer(world: &World) {
        let database = world.directory.path().join("library.db");
        let mut bytes = fs_err::read(&database).expect("reads");
        // The header's user version, four big-endian bytes at offset 60.
        bytes[60..64].copy_from_slice(&999_u32.to_be_bytes());
        fs_err::write(database, bytes).expect("written");
    }

    #[test]
    fn restore_says_when_there_are_no_copies() {
        let world = World::new();

        let listed = world.stdout(&["restore"]);

        assert!(listed.contains("no copies"), "{listed}");
        assert!(!world.directory.path().join("library.db").exists());
    }

    #[test]
    fn a_restore_is_listed_and_undone_by_restoring_what_it_replaced() {
        let world = World::new();
        import(&world, "first");
        // Replacing the database keeps it, which makes the first copy.
        let spare = world
            .directory
            .path()
            .join("spare.db")
            .display()
            .to_string();
        fs_err::copy(world.directory.path().join("library.db"), &spare).expect("copied");
        world.stdout(&["restore", &spare]);
        let listed = world.stdout(&["restore"]);
        let name = listed
            .split_whitespace()
            .next()
            .expect("a copy is listed")
            .to_owned();
        assert!(
            listed.contains("before a restore")
                && listed.contains("1 track,")
                && listed.contains("1 playlist")
                && listed.contains("just now"),
            "{listed}"
        );
        import(&world, "second");

        let said = world.stdout(&["restore", &name]);

        assert!(has_playlist(&world, "first"));
        assert!(!has_playlist(&world, "second"));
        let kept = said
            .split_whitespace()
            .last()
            .expect("the kept copy is named")
            .to_owned();
        world.stdout(&["restore", &kept]);
        assert!(has_playlist(&world, "second"), "{said}");
    }

    #[test]
    fn a_refused_restore_says_why() {
        let world = World::new();
        import(&world, "first");

        let stderr = world.stderr_of_failure(&["restore", "no-such-copy.db"]);

        assert!(
            stderr.starts_with("Error:") && stderr.contains("no-such-copy.db"),
            "{stderr}"
        );
        assert!(has_playlist(&world, "first"));
    }

    #[test]
    fn a_restore_is_refused_while_another_aeri_has_the_database() {
        let world = World::new();
        import(&world, "first");
        let lock = fs_err::OpenOptions::new()
            .write(true)
            .open(world.directory.path().join("library.db.lock"))
            .expect("the lock file is there");
        lock.try_lock().expect("nobody else holds the lock");

        let stderr = world.stderr_of_failure(&["restore", "whatever.db"]);

        assert!(stderr.contains("another aeri has"), "{stderr}");
    }

    #[test]
    fn a_database_from_a_newer_aeri_names_restore() {
        let world = World::new();
        import(&world, "first");
        make_newer(&world);

        let stderr = world.stderr_of_failure(&["play"]);

        assert!(
            stderr.contains("aeri --database") && stderr.contains(" restore`"),
            "{stderr}"
        );
    }

    #[test]
    fn a_database_that_cannot_be_opened_names_restore() {
        let world = World::new();
        fs_err::write(world.directory.path().join("library.db"), "not a database")
            .expect("written");

        let stderr = world.stderr_of_failure(&["play"]);

        assert!(stderr.contains(" restore`"), "{stderr}");
    }

    /// The two tagged files in `music/in`, scanned.
    fn loose() -> (World, [std::path::PathBuf; 2]) {
        let world = World::new();
        fs_err::create_dir(world.music().join("in")).expect("a folder");
        let flac = world.put("custom-field.flac", "in/a.flac");
        let mp3 = world.put("id3v23-utf16.mp3", "in/b.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);
        (world, [flac, mp3])
    }

    const BY_NAME: &str = "by-{filename}/{upper(filename)}";

    #[test]
    fn a_rename_is_shown_and_made_only_with_write() {
        let (world, [flac, mp3]) = loose();
        let line = ["rename", "", "--format", BY_NAME];

        let shown = world.stdout(&line);

        let moved = world.music().join("in/A.flac");
        let change = format!("\"{}\"\n  → \"{}\"\n", flac.display(), moved.display());
        assert!(shown.contains(&change), "{shown}");
        assert!(shown.contains("2 files would change"), "{shown}");
        assert!(flac.exists() && mp3.exists());

        let written = world.stdout(&["rename", "", "--format", BY_NAME, "--write"]);

        assert!(written.ends_with("wrote 2 files\n"), "{written}");
        let names: Vec<_> = fs_err::read_dir(world.music().join("in"))
            .expect("the folder")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert!(names.contains(&"A.flac".into()), "{names:?}");
        assert!(names.contains(&"B.mp3".into()), "{names:?}");
        let found = world.stdout(&["search", "", "--format", "{filename}"]);
        assert_eq!(found.lines().count(), 2, "{found}");
        assert!(found.contains('A') && found.contains('B'), "{found}");
    }

    #[test]
    fn folders_prints_each_library_folder_on_a_line_of_its_own() {
        let world = World::new();
        assert_eq!(world.stdout(&["folders"]), "");
        let music = world.music();
        for folder in ["jazz", "rock/live"] {
            fs_err::create_dir_all(music.join(folder)).expect("the folder is made");
            world.stdout(&["scan", music.join(folder).to_str().expect("UTF-8")]);
        }

        assert_eq!(
            world.stdout(&["folders"]),
            format!("{0}/jazz\n{0}/rock/live\n", music.display())
        );

        world.stdout(&["scan", music.to_str().expect("UTF-8")]);
        assert_eq!(world.stdout(&["folders"]), format!("{}\n", music.display()));
    }

    #[test]
    fn folders_remove_takes_a_folder_out_of_the_library_though_it_is_gone() {
        let world = World::new();
        let music = world.music();
        for folder in ["jazz", "rock"] {
            fs_err::create_dir_all(music.join(folder)).expect("the folder is made");
            world.stdout(&["scan", music.join(folder).to_str().expect("UTF-8")]);
        }
        let jazz = music.join("jazz");
        let jazz = jazz.to_str().expect("UTF-8");
        fs_err::remove_dir(jazz).expect("the folder is gone");

        let said = world.stdout(&["folders", "remove", jazz]);

        assert_eq!(said, format!("removed {jazz} from the library\n"));
        assert_eq!(
            world.stdout(&["folders"]),
            format!("{}/rock\n", music.display())
        );
        let refusal = world.stderr_of_failure(&["folders", "remove", jazz]);
        assert!(refusal.contains("is not a library folder"), "{refusal}");
    }

    #[test]
    fn scan_without_a_directory_scans_every_folder_though_one_is_not_there() {
        let world = World::new();
        let music = world.music();
        for folder in ["jazz", "rock", "soul"] {
            fs_err::create_dir(music.join(folder)).expect("the folder is made");
            world.put("no-tags.flac", &format!("{folder}/a.flac"));
            world.stdout(&["scan", music.join(folder).to_str().expect("UTF-8")]);
        }
        let rock = music.join("rock");
        fs_err::remove_dir_all(&rock).expect("the disk is gone");

        let output = world.command(&["scan"]).output().expect("aeri runs");

        assert!(!output.status.success());
        let said = String::from_utf8_lossy(&output.stdout);
        let report = "0 added, 0 changed, 1 unchanged, 0 moved, 0 missing, 0 unreadable";
        assert_eq!(
            said,
            format!("{0}/jazz: {report}\n{0}/soul: {report}\n", music.display())
        );
        let errors = String::from_utf8_lossy(&output.stderr);
        let why = format!("{} is not there", rock.display());
        assert!(errors.contains(&why), "{errors}");
        assert!(errors.contains("1 of 3 folders"), "{errors}");

        let listed = world.command(&["folders"]).output().expect("aeri runs");

        assert!(listed.status.success());
        assert_eq!(
            String::from_utf8_lossy(&listed.stdout),
            format!("{0}/jazz\n{0}/rock\n{0}/soul\n", music.display())
        );
        // Opening also logs that a folder that is gone cannot be watched.
        let notes = String::from_utf8_lossy(&listed.stderr);
        assert!(notes.ends_with(&format!("{why}\n")), "{notes}");

        fs_err::create_dir(&rock).expect("the disk is back");
        world.put("no-tags.flac", "rock/a.flac");
        world.stdout(&["scan"]);
        let listed = world.command(&["folders"]).output().expect("aeri runs");
        let notes = String::from_utf8_lossy(&listed.stderr);
        assert!(!notes.contains("not there"), "{notes}");
    }

    #[test]
    fn scan_without_a_directory_says_when_there_is_no_folder() {
        let world = World::new();

        let output = world.command(&["scan"]).output().expect("aeri runs");

        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("no folders"), "{said}");
    }

    #[test]
    fn help_describes_a_scan_of_every_folder_and_of_one_that_is_not_there() {
        let output = aeri(&["scan", "--help"]);

        assert!(output.status.success());
        // As one line: where it wraps depends on the terminal's width.
        let help = String::from_utf8_lossy(&output.stdout);
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(help.contains("every library folder"), "{help}");
        assert!(help.contains("not there"), "{help}");
    }

    #[test]
    fn help_describes_how_a_folder_is_removed() {
        let output = aeri(&["folders", "remove", "--help"]);

        assert!(output.status.success());
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(help.contains("No file is touched"), "{help}");
    }

    #[test]
    fn help_describes_the_folders_command() {
        let output = aeri(&["folders", "--help"]);

        assert!(output.status.success());
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(help.contains("library folders"), "{help}");
    }

    #[test]
    fn a_move_starts_at_the_library_folder_and_is_made_only_with_write() {
        let (world, [flac, _]) = loose();

        let shown = world.stdout(&["move", "ext:flac", "--format", BY_NAME]);

        let moved = world.music().join("by-a/A.flac");
        let change = format!("\"{}\"\n  → \"{}\"\n", flac.display(), moved.display());
        assert!(shown.contains(&change), "{shown}");
        assert!(flac.exists() && !moved.exists());

        world.stdout(&["move", "ext:flac", "--format", BY_NAME, "--write"]);

        assert!(moved.exists() && !flac.exists());
    }

    #[test]
    fn trashing_is_shown_and_done_only_with_write() {
        let (world, [flac, mp3]) = loose();

        let shown = world.stdout(&["trash", "ext:flac"]);

        let change = format!("\"{}\"\n  → Trash\n", flac.display());
        assert!(shown.contains(&change), "{shown}");
        assert!(
            shown.contains("1 file would move to the Trash; nothing was moved"),
            "{shown}"
        );
        assert!(flac.exists() && !world.trash().exists());

        let written = world.stdout(&["trash", "ext:flac", "--write"]);

        assert!(
            written.ends_with("moved 1 file to the Trash\n"),
            "{written}"
        );
        assert!(!flac.exists() && mp3.exists());
        let name = flac.file_name().expect("a file");
        assert!(world.trash().join(name).exists());
        let found = world.stdout(&["search", "", "--format", "{filename}"]);
        assert_eq!(found.lines().count(), 1, "{found}");
    }

    #[test]
    fn a_whole_folder_is_shown_with_its_files_and_goes_as_one() {
        let (world, [flac, _]) = loose();
        let album = flac.with_file_name("album");
        fs_err::create_dir(&album).expect("made");
        fs_err::rename(&flac, album.join("track.flac")).expect("moved");
        fs_err::write(album.join("cover.jpg"), "cover").expect("written");
        world.stdout(&[
            "scan",
            flac.parent().expect("a folder").to_str().expect("text"),
        ]);

        let shown = world.stdout(&["trash", "ext:flac"]);

        let change = format!(
            "{album:?}\n  → Trash, with everything in it:\n    \"cover.jpg\"\n    \"track.flac\"\n"
        );
        assert!(shown.contains(&change), "{shown}");
        assert!(
            shown.contains("1 folder would move to the Trash; nothing was moved"),
            "{shown}"
        );

        let written = world.stdout(&["trash", "ext:flac", "--write"]);

        assert!(
            written.ends_with("moved 1 folder to the Trash\n"),
            "{written}"
        );
        assert!(!album.exists() && world.trash().join("album/cover.jpg").exists());
    }

    #[test]
    fn a_read_only_file_is_not_trashed_and_the_command_says_why() {
        let (world, [flac, _]) = loose();
        let mut permissions = fs_err::metadata(&flac).expect("there").permissions();
        permissions.set_readonly(true);
        fs_err::set_permissions(&flac, permissions).expect("locked");

        let output = world.aeri(&["trash", "ext:flac", "--write"]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "aeri exited successfully");
        assert!(
            stdout.contains("cannot be moved to the Trash: "),
            "{stdout}"
        );
        assert!(
            stderr.contains("1 of 1 file cannot be moved to the Trash; nothing was moved"),
            "{stderr}"
        );
        assert!(flac.exists());
    }

    #[test]
    fn the_help_of_trash_says_what_it_does_and_where() {
        let output = aeri(&["trash", "--help"]);
        let help = String::from_utf8_lossy(&output.stdout);

        assert!(help.contains("--write"), "{help}");
        assert!(help.contains("On Linux"), "{help}");
        assert!(!help.contains("not supported"), "{help}");
    }

    #[test]
    fn a_move_to_a_folder_takes_the_format_of_the_settings() {
        let (world, _) = loose();
        fs_err::write(
            world.directory.path().join("config.toml"),
            "[files]\nformat = 'named/{filename}'\n",
        )
        .expect("the settings");
        let to = world.directory.path().join("sorted");

        world.stdout(&["move", "", "--to", to.to_str().expect("UTF-8"), "--write"]);

        assert!(to.join("named/a.flac").exists());
        assert!(to.join("named/b.mp3").exists());
    }

    #[test]
    fn a_copy_is_made_only_with_write_and_leaves_the_library_as_it_was() {
        let (world, [flac, mp3]) = loose();
        let to = world.directory.path().join("player");
        let to = to.to_str().expect("UTF-8");
        let found = world.stdout(&["search", "", "--format", "{filename}"]);

        let shown = world.stdout(&["copy", "", "--to", to, "--format", BY_NAME]);

        assert!(
            shown.contains(&format!("\"{}\"\n  → ", flac.display())),
            "{shown}"
        );
        assert!(!std::path::Path::new(to).exists());

        let written = world.stdout(&["copy", "", "--to", to, "--format", BY_NAME, "--write"]);

        assert!(written.ends_with("wrote 2 files\n"), "{written}");
        assert!(std::path::Path::new(to).join("by-a/A.flac").exists());
        assert!(flac.exists() && mp3.exists());
        assert_eq!(
            world.stdout(&["search", "", "--format", "{filename}"]),
            found
        );
    }

    #[test]
    fn a_copy_needs_a_folder() {
        let output = aeri(&["copy", ""]);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(stderr.contains("--to"), "{stderr}");
    }

    #[test]
    fn two_files_with_one_destination_are_both_named_and_neither_moves() {
        let (world, [flac, mp3]) = loose();
        let third = world.put("custom-field.flac", "in/c.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);

        let output = world.aeri(&["move", "ext:flac", "--format", "same", "--write"]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{stdout}");
        let both = format!("{} and {} would both be", flac.display(), third.display());
        assert!(stdout.contains(&both), "{stdout}");
        assert!(flac.exists() && mp3.exists());
    }

    #[test]
    fn a_track_with_no_destination_is_named_and_nothing_moves() {
        let (world, [flac, _]) = loose();

        let stderr =
            world.stderr_of_failure(&["move", "", "--format", "{nothing}/{filename}", "--write"]);

        assert!(stderr.contains(&flac.display().to_string()), "{stderr}");
        assert!(stderr.contains("empty folder name"), "{stderr}");
        assert!(
            stderr.contains("no destination for 2 files; nothing was written"),
            "{stderr}"
        );
        assert!(flac.exists());
    }

    /// The disk ignores case here: `IN` and `in` are one folder.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_takes_the_case_the_format_gives_it_when_all_its_audio_moves() {
        let (world, _) = loose();
        let format = "{if(eq(ext, \"flac\"), \"IN\", \"out\")}/{filename}";

        let shown = world.stdout(&["move", "", "--format", format, "--write"]);

        assert!(shown.contains("/IN\""), "{shown}");
        assert!(
            shown.ends_with("wrote 1 file and renamed 1 folder\n"),
            "{shown}"
        );
        let names: Vec<_> = fs_err::read_dir(world.music())
            .expect("it lists")
            .map(|entry| entry.expect("it lists").file_name())
            .collect();
        assert!(names.contains(&"IN".into()), "{names:?}");
    }

    /// The disk ignores case here: `IN` and `in` are one folder.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_renamed_folder_keeps_its_cover_without_saying_so_and_is_not_counted_as_a_file() {
        let (world, _) = loose();
        fs_err::write(world.music().join("in/cover.jpg"), "a cover").expect("written");
        let format = "IN/{filename}";

        let shown = world.stdout(&["move", "", "--format", format]);

        assert!(!shown.contains("its other files stay"), "{shown}");
        let dry = "1 folder would be renamed; nothing was written. Use --write to rename it\n";
        assert!(shown.ends_with(dry), "{shown}");

        let shown = world.stdout(&["move", "", "--format", format, "--write"]);

        assert!(shown.ends_with("\nrenamed 1 folder\n"), "{shown}");
    }

    #[test]
    fn a_whole_folder_is_shown_and_moved_with_its_cover_and_then_removed() {
        let (world, _) = loose();
        let cover = world.music().join("in/cover.jpg");
        fs_err::write(&cover, "a cover").expect("written");
        let format = "new/{filename}";

        let shown = world.stdout(&["move", "", "--format", format]);

        let moved = world.music().join("new/cover.jpg");
        let change = format!("\"{}\"\n  → \"{}\"\n", cover.display(), moved.display());
        assert!(shown.contains(&change), "{shown}");
        let folder = world.music().join("in");
        let left = format!("\"{}\"\n  removed, left empty\n", folder.display());
        assert!(shown.contains(&left), "{shown}");

        world.stdout(&["move", "", "--format", format, "--write"]);

        assert!(moved.exists() && !folder.exists());
    }

    #[test]
    fn one_track_of_a_folder_leaves_its_cover_and_the_preview_says_so() {
        let (world, _) = loose();
        let cover = world.music().join("in/cover.jpg");
        fs_err::write(&cover, "a cover").expect("written");

        let shown = world.stdout(&["move", "ext:flac", "--format", "new/{filename}"]);

        let folder = world.music().join("in");
        let stays = format!("\"{}\"\n  its other files stay\n", folder.display());
        assert!(shown.contains(&stays), "{shown}");
        assert!(!shown.contains("cover.jpg"), "{shown}");
    }

    #[test]
    fn help_describes_rename_and_move() {
        let rename = aeri(&["rename", "--help"]);
        let moved = aeri(&["move", "--help"]);

        let rename = String::from_utf8_lossy(&rename.stdout);
        let moved = String::from_utf8_lossy(&moved.stdout);
        let copied = aeri(&["copy", "--help"]);
        let copied = String::from_utf8_lossy(&copied.stdout);
        assert!(copied.contains("--to") && copied.contains("--write"));
        assert!(rename.contains("--format") && rename.contains("--write"));
        assert!(!rename.contains("--to"), "{rename}");
        assert!(moved.contains("--to") && moved.contains("--write"));
    }

    /// An aeri listening on the world's database, as `aeri play` or `aeri-gui` would, playing
    /// into a fake sink.
    fn running(world: &World) -> (aeri_player::Player, aeri_player::Listener) {
        let sink =
            aeri_player::FakeSink::new(std::num::NonZeroUsize::new(4_096).expect("non-zero"));
        sink.observer().hold();
        let player = aeri_player::Player::with_fake_sink_opening(
            sink,
            7,
            &world.directory.path().join("library.db"),
            aeri_player::open_file,
        )
        .expect("the player opens");
        let listener = aeri_player::Listener::start(player.clone()).expect("it listens");
        (player, listener)
    }

    #[test]
    fn play_hands_files_to_the_running_aeri_and_says_what_started_and_what_was_left_out() {
        let world = World::new();
        world.put("no-tags.flac", "song.flac");
        fs_err::write(
            world.music().join("list.m3u8"),
            "http://example.com/stream\nsong.flac\n",
        )
        .expect("the list is written");
        let (player, _listener) = running(&world);
        let database = world.directory.path().join("library.db");

        // Without `--config`, which a running aeri refuses, and from the music folder.
        let output = command(&["play", "list.m3u8", "--format", "<{filename}>"])
            .arg("--database")
            .arg(&database)
            .current_dir(world.music())
            .output()
            .expect("the aeri binary starts");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(output.status.success(), "{stderr}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "<song>\n");
        assert!(
            stderr.starts_with("left out: ") && stderr.contains("example.com"),
            "{stderr}"
        );
        assert_eq!(player.subscribe().borrow().playlists[0].name(), "play");
    }

    #[test]
    fn queue_adds_to_the_running_aeri_and_names_what_it_cannot_read() {
        let world = World::new();
        world.put("no-tags.flac", "song.flac");
        let (player, _listener) = running(&world);
        let database = world.directory.path().join("library.db");
        let queue = |file: &str| {
            command(&["queue", file])
                .arg("--database")
                .arg(&database)
                .current_dir(world.music())
                .output()
                .expect("the aeri binary starts")
        };

        let added = queue("song.flac");
        let refused = queue("gone.flac");

        assert!(added.status.success(), "{added:?}");
        assert_eq!(added.stdout, b"");
        assert!(!refused.status.success(), "{refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.starts_with("Error: cannot queue: cannot read ") && stderr.contains("gone.flac"),
            "{stderr}"
        );
        assert_eq!(player.subscribe().borrow().queue.len(), 1);
    }

    #[test]
    fn config_is_refused_when_an_aeri_is_running() {
        let world = World::new();
        let (player, _listener) = running(&world);

        let stderr = world.stderr_of_failure(&["play"]);

        assert!(stderr.contains("--config cannot be used"), "{stderr}");
        assert!(player.subscribe().borrow().playlists.is_empty());
    }

    #[test]
    fn play_says_aeri_is_busy_while_another_command_holds_the_database() {
        let world = World::new();
        // As `aeri scan` does: the lock, and nobody listening.
        let lock = fs_err::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(world.directory.path().join("library.db.lock"))
            .expect("the lock file is created");
        lock.try_lock().expect("nobody else holds the lock");

        let stderr = world.stderr_of_failure(&["play"]);

        assert!(
            stderr.starts_with("Error: aeri is busy with another command"),
            "{stderr}"
        );
    }

    /// A settings file whose one profile runs `script` with `{in}` and `{out}` as `$1` and `$2`.
    fn converts_with(world: &World, script: &str) {
        let file = world.directory.path().join("encode.sh");
        fs_err::write(&file, script).expect("the script is written");
        let text = format!(
            "[convert]\nprofile = \"mp3\"\n[convert.profiles.mp3]\nextension = \"mp3\"\n\
             command = [\"sh\", '{}', \"{{in}}\", \"{{out}}\"]\n",
            file.display()
        );
        fs_err::write(world.directory.path().join("config.toml"), text).expect("written");
    }

    /// Writes an MP3 of the fixtures' length to `{out}`.
    fn makes_an_mp3() -> String {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures/no-tags.mp3");
        format!("cp '{}' \"$2\"", fixture.display())
    }

    #[test]
    fn a_conversion_is_made_only_with_write() {
        let world = World::new();
        converts_with(&world, &makes_an_mp3());
        world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");
        let line = [
            "convert",
            "",
            "--to",
            to,
            "--format",
            r"{filename} \[{codec}\]",
        ];

        let shown = world.stdout(&line);

        assert!(
            shown.contains("a [MP3].mp3\", converted to MP3\n"),
            "{shown}"
        );
        assert!(
            shown.contains("1 file would change; nothing was written"),
            "{shown}"
        );
        assert!(!out.exists());

        let mut writing = line.to_vec();
        writing.extend(["--profile", "mp3", "--write"]);
        let written = world.stdout(&writing);

        assert!(written.ends_with("wrote 1 file\n"), "{written}");
        assert!(out.join("a [MP3].mp3").is_file());
        assert!(world.music().join("a.flac").is_file());
    }

    #[test]
    fn a_copy_with_another_sample_rate_or_channels_is_said_so() {
        let world = World::new();
        let mono = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-player/tests/convert_audio/mono-48k.mp3");
        converts_with(&world, &format!("cp '{}' \"$2\"", mono.display()));
        world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");

        let output = world.aeri(&[
            "convert",
            "",
            "--to",
            to,
            "--format",
            "{filename}",
            "--write",
        ]);

        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{said}");
        assert!(
            said.contains("has 48000 Hz, 1 channel; the original has 44100 Hz, 2 channels"),
            "{said}"
        );
    }

    /// Holds unless the tests are themselves run with SIGINT ignored.
    #[test]
    fn ctrl_c_stops_a_conversion_and_names_what_was_not_attempted() {
        let world = World::new();
        converts_with(
            &world,
            "here=$(dirname \"$0\"); echo part > \"$2\"; touch \"$here/started\"; exec sleep 60",
        );
        world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");
        let mut child = world
            .command(&[
                "convert",
                "",
                "--to",
                to,
                "--format",
                "{filename}",
                "--write",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the aeri binary starts");
        let started = world.directory.path().join("started");
        while !started.exists() {
            assert!(child.try_wait().expect("asked").is_none(), "it ended early");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let sent = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success());
        let output = child.wait_with_output().expect("it ends");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("the conversion was stopped"), "{stderr}");
        assert!(
            stderr.contains("not attempted: ") && stderr.contains("a.flac"),
            "{stderr}"
        );
        assert!(!out.exists(), "nothing is left");
    }

    /// `command` as `nohup`, or a script's `&`, would start it: with `signal` ignored.
    fn ignoring(signal: &str, command: &Command) -> Command {
        let mut ignoring = Command::new("/bin/sh");
        ignoring
            .args(["-c", &format!("trap '' {signal}; exec \"$0\" \"$@\"")])
            .arg(command.get_program())
            .args(command.get_args());
        for (key, value) in command.get_envs() {
            match value {
                Some(value) => ignoring.env(key, value),
                None => ignoring.env_remove(key),
            };
        }
        ignoring
    }

    /// Sends `signal` to an aeri converting one file, which is let finish a moment later. With
    /// `ignored`, aeri is started with the signal ignored.
    fn signaled_while_converting(signal: &str, ignored: bool) -> (World, Output) {
        let world = World::new();
        converts_with(
            &world,
            &format!(
                "here=$(dirname \"$0\"); touch \"$here/started\"\n\
                 while [ ! -e \"$here/go\" ]; do sleep 0.01; done\n{}",
                makes_an_mp3()
            ),
        );
        world.put("no-tags.flac", "a.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let mut command = world.command(&[
            "convert",
            "",
            "--to",
            out.to_str().expect("UTF-8"),
            "--format",
            "{filename}",
            "--write",
        ]);
        if ignored {
            command = ignoring(signal, &command);
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the aeri binary starts");
        let started = world.directory.path().join("started");
        while !started.exists() {
            assert!(child.try_wait().expect("asked").is_none(), "it ended early");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let sent = Command::new("kill")
            .args([format!("-{signal}"), child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success());
        // Time to stop in, were aeri to take the signal as a request to.
        std::thread::sleep(std::time::Duration::from_millis(500));
        fs_err::write(world.directory.path().join("go"), "").expect("written");
        let output = child.wait_with_output().expect("it ends");
        (world, output)
    }

    #[test]
    fn a_conversion_goes_on_after_a_signal_that_was_ignored_at_start() {
        for signal in ["HUP", "INT"] {
            let (world, output) = signaled_while_converting(signal, true);

            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{signal}: {stderr}");
            assert!(world.directory.path().join("out/a.mp3").is_file());
        }
    }

    /// Holds unless the tests are themselves run with SIGHUP ignored. Ctrl-C's SIGINT has a test
    /// of its own.
    #[test]
    fn a_hangup_stops_a_conversion() {
        let (world, output) = signaled_while_converting("HUP", false);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("the conversion was stopped"), "{stderr}");
        assert!(!world.directory.path().join("out").exists());
    }

    #[test]
    fn a_closed_stdout_does_not_hide_which_files_were_not_converted() {
        let world = World::new();
        let mono = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-player/tests/convert_audio/mono-48k.mp3");
        // Waits to be let go, so that the output is closed while the files are converted.
        converts_with(
            &world,
            &format!(
                "here=$(dirname \"$0\"); touch \"$here/started\"\n\
                 while [ ! -e \"$here/go\" ]; do sleep 0.01; done\n\
                 case \"$1\" in *b.flac) exit 2;; esac\ncp '{}' \"$2\"",
                mono.display()
            ),
        );
        world.put("no-tags.flac", "a.flac");
        world.put("no-tags.flac", "b.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");
        let mut child = world
            .command(&[
                "convert",
                "",
                "--to",
                to,
                "--format",
                "{filename}",
                "--write",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the aeri binary starts");
        let started = world.directory.path().join("started");
        while !started.exists() {
            assert!(child.try_wait().expect("asked").is_none(), "it ended early");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        drop(child.stdout.take());
        fs_err::write(world.directory.path().join("go"), "").expect("written");
        let output = child.wait_with_output().expect("it ends");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("not converted: ") && stderr.contains("b.flac"),
            "{stderr}"
        );
    }

    #[test]
    fn a_conversion_that_fails_is_named_without_control_characters_and_the_rest_are_made() {
        let world = World::new();
        converts_with(
            &world,
            &format!(
                "case \"$1\" in *a.flac) printf 'bad \\033[31m\\r\\n' >&2; exit 2;; esac\n{}",
                makes_an_mp3()
            ),
        );
        world.put("no-tags.flac", "a.flac");
        world.put("no-tags.flac", "b.flac");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");

        let output = world.aeri(&[
            "convert",
            "",
            "--to",
            out.to_str().expect("UTF-8"),
            "--format",
            "{filename}",
            "--write",
        ]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stdout}");
        assert!(stdout.ends_with("wrote 1 file\n"), "{stdout}");
        assert!(
            stderr.contains("not converted: ") && stderr.contains("a.flac"),
            "{stderr}"
        );
        assert!(stderr.contains(r"bad \u{1b}[31m"), "{stderr}");
        assert!(
            !stderr.contains('\u{1b}') && !stderr.contains('\r'),
            "{stderr:?}"
        );
        assert!(stderr.contains("1 file could not be converted"), "{stderr}");
        assert!(out.join("b.mp3").is_file());
        assert!(!out.join("a.mp3").exists());
    }

    #[test]
    fn a_mixed_query_converts_the_flac_files_and_copies_the_mp3_files() {
        let world = World::new();
        converts_with(&world, &makes_an_mp3());
        world.put("no-tags.flac", "a.flac");
        world.put("cover-embedded.mp3", "b.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");
        let line = ["convert", "", "--to", to, "--format", "{filename}"];

        let shown = world.stdout(&line);

        assert!(shown.contains("a.mp3\", converted to MP3\n"), "{shown}");
        assert!(shown.contains("b.mp3\", copied unchanged\n"), "{shown}");
        assert!(
            shown.contains("2 files would change; nothing was written"),
            "{shown}"
        );
        assert!(!out.exists());

        let mut writing = line.to_vec();
        writing.push("--write");
        let written = world.stdout(&writing);

        assert!(
            written.ends_with("wrote 2 files: 1 converted, 1 copied\n"),
            "{written}"
        );
        assert!(out.join("a.mp3").is_file());
        assert_eq!(
            fs_err::read(out.join("b.mp3")).expect("copied"),
            fs_err::read(world.music().join("b.mp3")).expect("kept")
        );
    }

    #[test]
    fn a_flac_and_an_mp3_that_would_get_one_name_are_both_refused() {
        let world = World::new();
        converts_with(&world, &makes_an_mp3());
        world.put("no-tags.flac", "a.flac");
        world.put("no-tags.mp3", "a.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");

        let output = world.aeri(&[
            "convert",
            "",
            "--to",
            to,
            "--format",
            "{filename}",
            "--write",
        ]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stdout}");
        for name in ["a.flac", "a.mp3"] {
            let refused = stdout
                .lines()
                .any(|line| line.contains(name) && line.contains(": cannot be written: "));
            assert!(refused, "{name} is not named in {stdout}");
        }
        assert!(
            stderr.contains("2 of 2 files cannot be written; nothing was written"),
            "{stderr}"
        );
        assert!(!out.exists());
    }

    #[test]
    fn a_failed_copy_is_named_and_the_rest_are_made() {
        // Of `limits.h`.
        const PATH_MAX: usize = if cfg!(target_os = "macos") {
            1024
        } else {
            4096
        };

        let world = World::new();
        // A folder so deep that the names the copies are to have fit in it, so the check passes,
        // and so do the temporary names for the short ones, but not that for the long one, which
        // is 17 bytes longer than its name: that one copy fails, whenever it is made.
        let mut out = fs_err::canonicalize(world.directory.path()).expect("it is there");
        let wanted = PATH_MAX - 50;
        while out.as_os_str().len() < wanted {
            let left = wanted - out.as_os_str().len() - 1;
            out.push("d".repeat(left.clamp(1, 200)));
        }
        let long = format!("{}.mp3", "b".repeat(36));
        converts_with(&world, &makes_an_mp3());
        world.put("no-tags.flac", "a.flac");
        world.put("no-tags.mp3", &long);
        world.put("no-tags.mp3", "c.mp3");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let output = world.aeri(&[
            "convert",
            "",
            "--to",
            out.to_str().expect("UTF-8"),
            "--format",
            "{filename}",
            "--write",
        ]);

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stdout}");
        assert!(
            stdout.ends_with("wrote 2 files: 1 converted, 1 copied\n"),
            "{stdout}"
        );
        assert!(
            stderr.contains("not copied: ") && stderr.contains(&long),
            "{stderr}"
        );
        assert!(stderr.contains("1 file could not be copied"), "{stderr}");
        assert!(!out.join(&long).exists());
        assert!(out.join("c.mp3").is_file());
    }

    #[test]
    fn a_file_that_states_no_length_stops_a_conversion() {
        let world = World::new();
        converts_with(&world, &makes_an_mp3());
        world.put("no-tags.flac", "a.flac");
        let path = world.music().join("a.flac");
        let mut bytes = fs_err::read(&path).expect("read");
        // The 36 bits of STREAMINFO that count the samples; zero is "unknown".
        bytes[21] &= 0xF0;
        bytes[22..26].fill(0);
        fs_err::write(&path, bytes).expect("written");
        world.stdout(&["scan", &world.music().display().to_string()]);
        let out = world.directory.path().join("out");

        let stderr = world.stderr_of_failure(&[
            "convert",
            "",
            "--to",
            out.to_str().expect("UTF-8"),
            "--format",
            "{filename}",
            "--write",
        ]);

        assert!(stderr.contains("cannot convert \""), "{stderr}");
        assert!(
            stderr.contains("cannot convert 1 file; nothing was written"),
            "{stderr}"
        );
        assert!(!out.exists());
    }

    #[test]
    fn an_unknown_profile_is_named() {
        let world = World::new();
        converts_with(&world, &makes_an_mp3());
        let out = world.directory.path().join("out");
        let to = out.to_str().expect("UTF-8");

        let unknown = world.stderr_of_failure(&["convert", "", "--to", to, "--profile", "opus"]);

        assert!(
            unknown.contains("no profile named \"opus\"; there are [\"mp3\"]"),
            "{unknown}"
        );
    }

    #[test]
    fn the_help_of_convert_says_what_to_install() {
        let output = aeri(&["convert", "--help"]);
        let help = String::from_utf8_lossy(&output.stdout);

        for needle in ["ffmpeg", "[convert]", "--profile", "--write"] {
            assert!(help.contains(needle), "{needle} is not in {help}");
        }
    }
}
