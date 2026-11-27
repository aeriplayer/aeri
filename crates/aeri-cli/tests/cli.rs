//! Runs the built `aeri` binary as a user would.

#[cfg(test)]
mod tests {
    use std::process::{Command, Output};

    fn aeri(args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_aeri"))
            .args(args)
            .output()
            .expect("the aeri binary starts")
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

    #[test]
    fn play_without_a_path_is_a_usage_error() {
        let output = aeri(&["play"]);

        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("Usage"));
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
}
