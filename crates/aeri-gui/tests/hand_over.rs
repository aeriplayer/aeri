//! `aeri-gui` as it is started. A start that hands over to an open aeri opens no window, so it is
//! the one a test can run to its end.

#[cfg(test)]
mod tests {
    use std::process::{Command, Output, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use aeri_player::{BringForward, Listener, Player, PlayerConfig, prepare_database};
    use tempfile::TempDir;
    use tokio::sync::mpsc::unbounded_channel;

    /// Starts `aeri-gui` with `arguments` under a home of its own, where an aeri is open, waits
    /// for it to end, and returns the home and what that aeri was asked forward with.
    fn started(arguments: &[&str]) -> (TempDir, Output, BringForward) {
        // A short path: a socket's must be, and the system's temporary directory is deep.
        let home = tempfile::tempdir_in("/tmp").expect("a directory");
        let data = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".local/share"
        };
        let database = prepare_database(home.path().join(data).join("aeri/library.db"))
            .expect("its directory");
        let settings = home.path().join(".config/aeri/config.toml");
        let player = Player::open(PlayerConfig::new(database, settings)).expect("a player");
        let (window, mut asked) = unbounded_channel();
        let _open = Listener::start_with_window(player, window).expect("listening");

        let mut aeri = Command::new(env!("CARGO_BIN_EXE_aeri-gui"))
            .args(arguments)
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_STATE_HOME")
            .stderr(Stdio::piped())
            .spawn()
            .expect("aeri-gui starts");
        let deadline = Instant::now() + Duration::from_secs(30);
        while aeri.try_wait().expect("its status").is_none() {
            if Instant::now() > deadline {
                aeri.kill().expect("killed");
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let ended = aeri.wait_with_output().expect("it ended");

        assert!(ended.status.success(), "{ended:?}");
        let asked = asked.try_recv().expect("the open aeri was asked forward");
        (home, ended, asked)
    }

    #[test]
    fn a_start_keeps_a_log_in_the_users_log_directory() {
        let (home, ended, _) = started(&[]);

        let logs = if cfg!(target_os = "macos") {
            "Library/Logs"
        } else {
            ".local/state"
        };
        let log = home.path().join(logs).join("aeri/aeri-gui.log");
        assert!(log.is_file(), "no {}: {ended:?}", log.display());
    }

    #[test]
    fn a_start_hands_the_paths_it_names_to_the_open_aeri() {
        // A file that is not there, so that nothing needs an audio device.
        let (_, _, asked) = started(&["/nowhere/gone.flac"]);

        assert!(
            asked.problems.iter().any(|said| said.contains("gone.flac")),
            "{:?}",
            asked.problems
        );
    }
}
