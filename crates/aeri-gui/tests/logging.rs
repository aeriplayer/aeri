//! What reaches the log. The log is installed for the whole process, so one test does that.

#[path = "../src/logging.rs"]
mod logging;

use std::path::Path;

const LIMIT: usize = 2_000;

fn text(path: &Path) -> String {
    fs_err::read_to_string(path).unwrap_or_default()
}

/// Far more than all the files of the log hold.
fn flood(word: &str) {
    for number in 0..500 {
        tracing::warn!("{word} flood {number}");
    }
}

/// The files beside `path`, itself included, none of which is over the limit.
fn files(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs_err::read_dir(path.parent().expect("a directory"))
        .expect("a directory")
        .map(|entry| {
            let entry = entry.expect("an entry");
            let length = entry.metadata().expect("its length").len();
            assert!(length <= LIMIT as u64, "{entry:?} holds {length}");
            entry.file_name().into_string().expect("a name")
        })
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_that_cannot_be_opened_is_an_error() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("file");
        fs_err::write(&file, b"").expect("a file");

        // A file where the directory goes, and a directory where the file goes.
        for path in [file.join("aeri-gui.log"), directory.path().to_owned()] {
            let error = logging::install(&path, LIMIT).expect_err("no log there");

            assert!(matches!(error, logging::LogError::Open(_)), "{error:?}");
        }
    }

    #[test]
    fn the_installed_log_holds_what_it_should_and_no_more() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("logs/aeri-gui.log");

        logging::install(&path, LIMIT).expect("a log");
        log::warn!("a warning through log");
        tracing::warn!("a warning through tracing");
        log::info!(
            target: "gpui_renderer_wgpu::wgpu_context",
            "Selected GPU (passed configuration test): a card"
        );
        log::info!(target: "gpui", "chatter through log");
        tracing::info!("chatter through tracing");
        log::warn!(target: "lofty::probe", "a tag lofty dislikes");
        tracing::warn!("a name\x1b[2J\nwith controls");
        std::thread::Builder::new()
            .name("worker".into())
            .spawn(|| panic!("a panic on another thread"))
            .expect("a thread")
            .join()
            .expect_err("it panicked");

        let log = text(&path);
        assert!(log.contains("a warning through log"), "{log}");
        assert!(log.contains("a warning through tracing"), "{log}");
        assert!(log.contains("a panic on another thread"), "{log}");
        assert!(log.contains("worker"), "{log}");
        assert!(log.contains("Selected GPU"), "{log}");
        assert!(!log.contains("chatter"), "{log}");
        assert!(!log.contains("lofty"), "{log}");
        assert!(!log.contains('\x1b'), "{log}");
        assert!(
            log.lines()
                .any(|line| line.contains("with controls") && line.contains("a name")),
            "{log}"
        );

        flood("first");
        assert_eq!(
            files(&path),
            [
                "aeri-gui.log",
                "aeri-gui.log.1",
                "aeri-gui.log.2",
                "aeri-gui.log.3"
            ]
        );

        // Someone clears an old file away while aeri runs.
        fs_err::remove_file(path.with_extension("log.1")).expect("removed");
        flood("second");
        assert!(text(&path).contains("second flood 499"), "{}", text(&path));
        files(&path);
    }
}
