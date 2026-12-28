//! Reading, changing and reloading `config.toml` through [`Player`], over a real file.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::Future as _;
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};
    use std::pin::pin;
    use std::task::{Context, Waker};
    use std::time::Duration;

    use aeri_player::{
        ConfigEditError, FakeSink, FileAction, Player, PlayerError, SettingsChange, SettingsError,
    };

    const FILE: &str = "\
    # mine
    [playback]
    fade_ms = 100 # short
    ";

    /// A player on a settings file of its own, and the directory holding both.
    struct Fixture {
        player: Player,
        path: PathBuf,
        _directory: tempfile::TempDir,
    }

    fn player_on(database: &Path, settings: &Path) -> Player {
        let sink = FakeSink::new(NonZeroUsize::new(4096).expect("not zero"));
        Player::with_fake_sink_and_settings(sink, 7, database, settings).expect("the player opens")
    }

    fn fixture(text: &str) -> Fixture {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("config.toml");
        fs_err::write(&path, text).expect("the file is written");
        let player = player_on(&directory.path().join("library.db"), &path);
        Fixture {
            player,
            path,
            _directory: directory,
        }
    }

    fn read(path: &Path) -> String {
        fs_err::read_to_string(path).expect("the file reads")
    }

    #[tokio::test]
    async fn a_changed_or_reloaded_playback_setting_is_the_running_one_at_once() {
        let Fixture { player, path, .. } = &fixture(FILE);
        let running = || {
            let state = player.settings().borrow().clone();
            assert_eq!(state.running.fade_ms, state.saved.fade_ms);
            assert_eq!(
                state.running.crossfade_seconds,
                state.saved.crossfade_seconds
            );
            (player.fade(), player.crossfade())
        };

        for change in [
            SettingsChange::FadeMs(20),
            SettingsChange::CrossfadeSeconds(3),
        ] {
            player.change_setting(change).await.expect("it is saved");
        }
        assert_eq!(
            running(),
            (Duration::from_millis(20), Duration::from_secs(3))
        );

        fs_err::write(path, "[playback]\nfade_ms = 0\n").expect("the file is written");
        player.reload_settings().await.expect("it reloads");
        assert_eq!(running(), (Duration::ZERO, Duration::ZERO));
    }

    #[tokio::test]
    async fn a_change_is_in_the_file_with_its_comments_and_in_the_published_settings() {
        let Fixture { player, path, .. } = &fixture(FILE);

        player
            .change_setting(SettingsChange::FadeMs(20))
            .await
            .expect("it is saved");

        assert_eq!(read(path), FILE.replace("100", "20"));
        let published = player.settings().borrow().clone();
        assert_eq!(published.saved.fade_ms, 20);
        assert_eq!(published.running.fade_ms, 20);
        assert!(published.problem.is_none());
    }

    fn chains(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, chain)| {
                (
                    (*name).to_owned(),
                    chain.iter().map(|&entry| entry.to_owned()).collect(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn every_setting_can_be_changed() {
        let Fixture { player, path, .. } = &fixture(FILE);
        let fallbacks = chains(&[("Genre", &["Style"])]);

        for change in [
            SettingsChange::CrossfadeSeconds(3),
            SettingsChange::FilesFormat(r"{album}/\[{title}\]".to_owned()),
            SettingsChange::Fallbacks(fallbacks.clone()),
        ] {
            player.change_setting(change).await.expect("it is saved");
        }

        let saved = player.settings().borrow().saved.clone();
        assert_eq!(saved.fade_ms, 100);
        assert_eq!(saved.crossfade_seconds, 3);
        assert_eq!(saved.files_format, r"{album}/\[{title}\]");
        assert_eq!(saved.fallbacks, fallbacks);
        let text = read(path);
        assert!(text.starts_with("# mine\n"), "{text}");
        assert!(text.contains("fade_ms = 100 # short\n"), "{text}");
        let reopened = player_on(&path.with_file_name("other.db"), path);
        assert_eq!(reopened.settings().borrow().running, saved);
    }

    #[tokio::test]
    async fn a_change_of_one_fallback_leaves_the_others_as_the_user_spelled_them() {
        let text = "[fallbacks]\nArtist = [\"AlbumArtist\"] # theirs\ntitle = [\"filename\"]\n";
        let Fixture { player, path, .. } = &fixture(text);
        let mut fallbacks = player.settings().borrow().saved.fallbacks.clone();
        fallbacks.insert("title".to_owned(), vec!["subtitle".to_owned()]);

        player
            .change_setting(SettingsChange::Fallbacks(fallbacks))
            .await
            .expect("it is saved");

        assert_eq!(read(path), text.replace("filename", "subtitle"));
    }

    #[tokio::test]
    async fn saved_and_running_fallbacks_differ_after_a_change_and_the_players_stay() {
        let Fixture { player, .. } = &fixture(FILE);
        let before = player.fallbacks();

        player
            .change_setting(SettingsChange::Fallbacks(BTreeMap::new()))
            .await
            .expect("it is saved");

        let published = player.settings().borrow().clone();
        assert_eq!(published.saved.fallbacks, BTreeMap::new());
        assert_ne!(published.running.fallbacks, BTreeMap::new());
        assert_eq!(player.fallbacks(), before);
    }

    #[tokio::test]
    async fn a_change_that_would_not_be_valid_is_refused_and_nothing_changes() {
        let Fixture { player, path, .. } = &fixture(FILE);
        let before = player.settings().borrow().clone();

        for change in [
            SettingsChange::FadeMs(151),
            SettingsChange::CrossfadeSeconds(13),
            SettingsChange::FilesFormat("{title".to_owned()),
            SettingsChange::Fallbacks(chains(&[("", &["artist"])])),
            SettingsChange::Fallbacks(chains(&[("artist", &[""])])),
        ] {
            let error = player
                .change_setting(change.clone())
                .await
                .expect_err("it is not valid");

            assert!(
                matches!(
                    error,
                    PlayerError::SettingsNotSaved(ConfigEditError::Rejected { .. })
                ),
                "{change:?}: {error:?}"
            );
            assert_eq!(read(path), FILE);
            assert_eq!(player.settings().borrow().saved, before.saved);
            assert_eq!(player.files_format_text(), before.running.files_format);
        }
    }

    #[tokio::test]
    async fn after_an_outside_edit_a_change_is_refused_until_a_reload() {
        let Fixture { player, path, .. } = &fixture(FILE);
        let edited = "[playback]\nfade_ms = 50\n[files]\nformat = 'theirs/{title}'\n";
        fs_err::write(path, edited).expect("the file is written");

        let error = player
            .change_setting(SettingsChange::CrossfadeSeconds(2))
            .await
            .expect_err("the file changed");

        assert!(
            matches!(
                error,
                PlayerError::SettingsNotSaved(ConfigEditError::Changed { .. })
            ),
            "{error:?}"
        );
        assert_eq!(read(path), edited);

        player.reload_settings().await.expect("it reloads");

        let published = player.settings().borrow().clone();
        assert_eq!(published.saved.fade_ms, 50);
        assert_eq!(published.running.fade_ms, 50);
        assert_eq!(player.files_format_text(), "theirs/{title}");
        player
            .change_setting(SettingsChange::CrossfadeSeconds(2))
            .await
            .expect("it is saved");
        assert!(read(path).contains("crossfade_seconds = 2\n"));
    }

    #[tokio::test]
    async fn a_reload_of_a_file_that_is_not_valid_publishes_the_line_and_keeps_the_settings() {
        let Fixture { player, path, .. } = &fixture(FILE);
        let before = player.settings().borrow().clone();
        let broken = "[playback]\n\nfade_ms = 200\n";
        fs_err::write(path, broken).expect("the file is written");

        player.reload_settings().await.expect("it reloads");

        let published = player.settings().borrow().clone();
        let problem = published.problem.expect("the file is not valid");
        assert!(
            matches!(*problem, SettingsError::Parse { line: 3, .. }),
            "{problem:?}"
        );
        assert_eq!(published.saved, before.saved);
        assert_eq!(published.running, before.running);
        let error = player
            .change_setting(SettingsChange::FadeMs(10))
            .await
            .expect_err("nothing can be changed");
        assert!(
            matches!(error, PlayerError::SettingsProblem(_)),
            "{error:?}"
        );
        assert_eq!(read(path), broken);

        fs_err::write(path, FILE).expect("the file is fixed");
        player.reload_settings().await.expect("it reloads");
        assert!(player.settings().borrow().problem.is_none());
    }

    #[tokio::test]
    async fn a_change_asked_for_is_saved_before_the_last_player_is_dropped() {
        let Fixture {
            player,
            path,
            _directory,
        } = fixture(FILE);

        // Each save waits for the disk, so the last is far from written when the player goes.
        for millis in 1..=50 {
            let mut change = pin!(player.change_setting(SettingsChange::FadeMs(millis)));
            // Polled once, which asks; dropped without waiting for the answer.
            let _ = change
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
        }
        drop(player);

        assert_eq!(read(&path), FILE.replace("100", "50"));
    }

    #[tokio::test]
    async fn a_planned_rename_uses_the_new_format_without_a_restart() {
        let Fixture {
            player,
            _directory: directory,
            ..
        } = &fixture(FILE);
        let music = directory.path().join("music");
        fs_err::create_dir(&music).expect("a directory");
        let music = fs_err::canonicalize(music).expect("its full path");
        let file = music.join("old.flac");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../aeri-decode/tests/fixtures/sine.flac");
        fs_err::copy(fixture, &file).expect("the fixture is copied");
        player.scan(music.clone()).await.expect("scans");

        player
            .change_setting(SettingsChange::FilesFormat("new".to_owned()))
            .await
            .expect("it is saved");

        let snapshot = player.library().borrow().clone();
        let plan = player
            .plan_files(
                snapshot,
                vec![file],
                FileAction::Rename,
                player.files_format(),
            )
            .await
            .expect("it is planned");
        let planned = format!("{:?}", plan.changes);
        assert!(planned.contains("new.flac"), "{planned}");
    }
}
