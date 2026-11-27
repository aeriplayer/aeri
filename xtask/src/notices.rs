//! The third-party licence notices shipped with every release (`cargo xtask notices`, docs/TOOLING.md).
//!
//! `cargo about` reads the dependency graph of the shipped binary and writes the licence texts
//! and the crates under each. The result is committed as `THIRD-PARTY-NOTICES.md` and listed in
//! `dist-workspace.toml`, so it travels in every archive; `--check` fails when it is stale.

use anyhow::{Context as _, Result, ensure};

use crate::{cargo, run, workspace_root};

/// The generated file, at the repository root.
const NOTICES: &str = "THIRD-PARTY-NOTICES.md";

/// Writes the notices, or with `check` fails when the committed file differs from what they
/// would now say.
pub(crate) fn run_task(check: bool) -> Result<()> {
    let root = workspace_root()?;
    // Crates are fetched first so the generation itself can run offline, and so give the same
    // answer wherever it runs: a crate packaged without its licence file would otherwise be
    // looked up on the network.
    run(cargo().current_dir(root).args(["fetch", "--locked"]))?;

    let scratch = tempfile::tempdir().context("could not create a temporary directory")?;
    let generated = scratch.path().join(NOTICES);
    run(cargo()
        .current_dir(root)
        .args(["about", "generate", "--frozen", "--fail"])
        .args(["--manifest-path", "crates/aeri-cli/Cargo.toml"])
        .arg("--output-file")
        .arg(&generated)
        .arg("about.hbs"))
    .context("could not generate the notices; is cargo-about installed? (`cargo xtask install-tools cargo-about`)")?;
    let fresh = fs_err::read(&generated)?;

    let committed_path = root.join(NOTICES);
    if check {
        let committed = fs_err::read(&committed_path).ok();
        ensure!(
            is_current(committed.as_deref(), &fresh),
            "{NOTICES} is out of date; run `cargo xtask notices` and commit it"
        );
        return Ok(());
    }
    fs_err::write(committed_path, fresh)?;
    Ok(())
}

/// Whether the committed notices are exactly the fresh ones; a missing file is not current.
fn is_current(committed: Option<&[u8]>, fresh: &[u8]) -> bool {
    committed == Some(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_bytes_are_current() {
        assert!(is_current(Some(b"notices\n"), b"notices\n"));
    }

    #[test]
    fn any_difference_or_a_missing_file_is_stale() {
        assert!(!is_current(Some(b"notices\n"), b"notices\n\n"));
        assert!(!is_current(Some(b""), b"notices\n"));
        assert!(!is_current(None, b""));
    }
}
