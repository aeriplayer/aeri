//! The third-party license notices shipped with every release (`cargo xtask notices`).
//!
//! `cargo about` reads the dependency graph of the workspace, which is that of the two shipped
//! binaries and a few crates of `xtask`, and writes the license texts and the crates under each.
//! The icons `aeri-gui` embeds are added here. The result is committed as
//! `THIRD-PARTY-NOTICES.md`, listed in `dist-workspace.toml` and copied into the application
//! bundle; `--check` fails when it is stale.

use anyhow::{Context as _, Result, ensure};
use cargo_metadata::MetadataCommand;

use crate::{cargo, run, workspace_root};

/// The generated file, at the repository root.
const NOTICES: &str = "THIRD-PARTY-NOTICES.md";

/// Writes the notices, or with `check` fails when the committed file differs from what they
/// would now say.
pub(crate) fn run_task(check: bool) -> Result<()> {
    let root = workspace_root()?;
    // Crates are fetched first so the generation itself can run offline, and so give the same
    // answer wherever it runs: a crate packaged without its license file would otherwise be
    // looked up on the network.
    run(cargo().current_dir(root).args(["fetch", "--locked"]))?;

    let scratch = tempfile::tempdir().context("could not create a temporary directory")?;
    let generated = scratch.path().join(NOTICES);
    run(cargo()
        .current_dir(root)
        .args(["about", "generate", "--frozen", "--fail"])
        .arg("--workspace")
        .arg("--output-file")
        .arg(&generated)
        .arg("about.hbs"))
    .context("could not generate the notices; is cargo-about installed? (`cargo xtask install-tools cargo-about`)")?;
    let mut fresh = fs_err::read(&generated)?;
    fresh.extend_from_slice(icon_notices()?.as_bytes());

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

/// The notices for the icons `gpui-kit-assets` embeds in `aeri-gui`: Lucide's, some of them from
/// Feather. The crate declares only its own license, so `cargo about` cannot see theirs.
fn icon_notices() -> Result<String> {
    let metadata = MetadataCommand::new()
        .current_dir(workspace_root()?)
        .other_options(["--frozen".to_owned()])
        .exec()
        .context("could not read the dependency graph")?;
    let assets = metadata
        .packages
        .iter()
        .find(|package| package.name == "gpui-kit-assets")
        .context("`gpui-kit-assets` is no longer a dependency: drop its icons' notices")?;
    let license = assets.manifest_path.with_file_name("LICENSE-LUCIDE");
    let text = fs_err::read_to_string(&license)?;
    Ok(format!(
        "## Lucide and Feather icons\n\nEmbedded in `aeri-gui`.\n\n```text\n{}\n```\n",
        text.trim_end()
    ))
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
