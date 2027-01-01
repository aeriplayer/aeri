//! What whoever started aeri asked of the signals sent to it.

use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// SIGHUP's number, the same on every Unix.
const SIGHUP: i32 = 1;

/// Whether SIGHUP is ignored, as `nohup` starts a program. Such a program must not listen for it:
/// listening would end the ignoring. Ask before listening, since a handled signal reads as not
/// ignored.
///
/// A shell answers: a process it inherits the ignoring from can be sent the signal and live, and
/// asking the system directly takes `unsafe`. It takes a few milliseconds.
///
/// # Errors
///
/// When the shell cannot be run or does not answer. A caller that cannot tell should leave
/// SIGHUP as it is.
pub fn hangup_ignored() -> io::Result<bool> {
    answered_by(Path::new("/bin/sh"))
}

fn answered_by(shell: &Path) -> io::Result<bool> {
    let status = Command::new(shell)
        .args(["-c", "kill -HUP $$"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| {
            let what = format!("cannot run {}: {error}", shell.display());
            io::Error::new(error.kind(), what)
        })?;
    if status.success() {
        Ok(true)
    } else if status.signal() == Some(SIGHUP) {
        Ok(false)
    } else {
        let what = format!("{} ended with {status}", shell.display());
        Err(io::Error::other(what))
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    /// Marks the process the test starts with SIGHUP ignored.
    const IGNORING: &str = "AERI_TEST_IGNORING_SIGHUP";

    #[test]
    fn a_hangup_ignored_at_start_is_said_to_be_ignored() {
        if std::env::var_os(IGNORING).is_some() {
            assert!(hangup_ignored().expect("asked"));
            return;
        }
        let module = module_path!().split_once("::").expect("in the crate").1;
        let name = format!("{module}::a_hangup_ignored_at_start_is_said_to_be_ignored");
        let output = Command::new("/bin/sh")
            .args(["-c", "trap '' HUP; exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().expect("this test"))
            .args(["--exact", &name])
            .env(IGNORING, "1")
            .output()
            .expect("started");

        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{said}"
        );
    }

    /// Holds unless the tests are themselves run with SIGHUP ignored.
    #[test]
    fn a_hangup_not_ignored_is_said_not_to_be() {
        assert!(!hangup_ignored().expect("asked"));
    }

    #[test]
    fn a_shell_that_cannot_answer_is_an_error_that_names_it() {
        for shell in ["/nowhere/sh", "/usr/bin/false"] {
            let error = answered_by(Path::new(shell)).expect_err("no answer");

            assert!(error.to_string().contains(shell), "{error}");
        }
    }
}
