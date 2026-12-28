//! The application bundle (`cargo xtask bundle`): `target/bundle/aeri.app`, assembled from the
//! files in `crates/aeri-gui/bundle/macos/`, signed ad hoc, which is enough for the machine that
//! built it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail, ensure};
use cargo_metadata::{Message, MetadataCommand};

use crate::{cargo, run, workspace_root};

/// The files the bundle is assembled from, under the repository root.
const SOURCES: &str = "crates/aeri-gui/bundle/macos";

/// Shipped inside the bundle, from the repository root.
const NOTICES: [&str; 3] = ["LICENSE-APACHE", "LICENSE-MIT", "THIRD-PARTY-NOTICES.md"];

/// The first Xcode whose `actool` compiles an Icon Composer `.icon`.
const OLDEST_ACTOOL: u32 = 26;

/// Points `actool`, and nothing else, at another Xcode: CI's macOS runner selects an older one.
const ACTOOL_DEVELOPER_DIR: &str = "AERI_ACTOOL_DEVELOPER_DIR";

/// Builds `aeri-gui` in the profile `args` names and assembles the application around it.
pub(crate) fn run_task(args: &[String]) -> Result<()> {
    let profile = profile(args)?;
    ensure!(
        cfg!(target_os = "macos"),
        "`bundle` builds only the macOS application so far; run it on macOS"
    );
    // Before the build, which takes minutes in the release profile.
    check_actool(&actool_version()?)?;
    let binary = build(profile)?;

    let root = workspace_root()?;
    let target = MetadataCommand::new()
        .current_dir(root)
        .no_deps()
        .exec()
        .context("could not find the target directory")?
        .target_directory;
    let app = target.as_std_path().join("bundle/aeri.app");
    assemble(root, &binary, &app)?;
    sign(&app)?;
    writeln!(std::io::stdout(), "built {}", app.display())?;
    Ok(())
}

/// The Cargo profile `args` asks for; `release` without a flag.
fn profile(args: &[String]) -> Result<&str> {
    match args {
        [] => Ok("release"),
        [flag, name] if flag == "--profile" => Ok(name),
        _ => bail!("usage: cargo xtask bundle [--profile <name>]"),
    }
}

/// `xcrun actool`, under the Xcode [`ACTOOL_DEVELOPER_DIR`] names, if it names one.
fn actool() -> Command {
    let mut command = Command::new("xcrun");
    command.arg("actool");
    if let Some(dir) = std::env::var_os(ACTOOL_DEVELOPER_DIR) {
        command.env("DEVELOPER_DIR", dir);
    }
    command
}

/// What `actool --version` prints, or, when it does not run, what `xcrun` said about it.
fn actool_version() -> Result<Result<String, String>> {
    let output = actool()
        .arg("--version")
        .output()
        .context("failed to start `xcrun`")?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    Ok(if output.status.success() {
        Ok(text(&output.stdout))
    } else {
        Err(text(&output.stderr))
    })
}

/// Fails, saying what to install, unless `version` is that of an `actool` new enough for the
/// icon. `version` is the property list `actool --version` prints.
fn check_actool(version: &Result<String, String>) -> Result<()> {
    let install = format!(
        "install Xcode {OLDEST_ACTOOL} or later, then select it with \
         `sudo xcode-select --switch /Applications/Xcode.app`"
    );
    let text = match version {
        Ok(text) => text,
        Err(said) => bail!("`actool`, which compiles aeri's icon, did not run: {install}\n{said}"),
    };
    let number = text
        .split_once("<key>short-bundle-version</key>")
        .and_then(|(_, rest)| rest.split_once("<string>"))
        .and_then(|(_, rest)| rest.split_once("</string>"))
        .map(|(number, _)| number)
        .context("could not read the version from `actool --version`")?;
    let major: u32 = number
        .split('.')
        .next()
        .and_then(|major| major.parse().ok())
        .with_context(|| format!("`actool` gave a version that is not a number: `{number}`"))?;
    ensure!(
        major >= OLDEST_ACTOOL,
        "`actool` {number} is too old for aeri's icon: {install}"
    );
    Ok(())
}

/// Builds `aeri-gui` and returns where Cargo put it.
fn build(profile: &str) -> Result<PathBuf> {
    let output = cargo()
        .current_dir(workspace_root()?)
        .args([
            "build",
            "--locked",
            "--package",
            "aeri-gui",
            "--bin",
            "aeri-gui",
        ])
        .args(["--profile", profile])
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit())
        .output()
        .context("failed to start `cargo`")?;
    ensure!(output.status.success(), "`cargo build` failed");
    for message in Message::parse_stream(output.stdout.as_slice()) {
        if let Message::CompilerArtifact(artifact) = message?
            && artifact.target.name == "aeri-gui"
            && let Some(binary) = artifact.executable
        {
            return Ok(binary.into_std_path_buf());
        }
    }
    bail!("`cargo build` did not say where it put aeri-gui")
}

/// Lays out `app` afresh: the binary, the property list, the icon and the licenses.
fn assemble(root: &Path, binary: &Path, app: &Path) -> Result<()> {
    if app.exists() {
        fs_err::remove_dir_all(app)?;
    }
    let contents = app.join("Contents");
    let executables = contents.join("MacOS");
    let resources = contents.join("Resources");
    fs_err::create_dir_all(&executables)?;
    fs_err::create_dir_all(&resources)?;

    fs_err::copy(binary, executables.join("aeri-gui"))?;
    for name in NOTICES {
        fs_err::copy(root.join(name), resources.join(name))?;
    }

    let plist = contents.join("Info.plist");
    fs_err::copy(root.join(SOURCES).join("Info.plist"), &plist)?;
    let version = env!("CARGO_PKG_VERSION");
    for (key, value) in [
        ("CFBundleShortVersionString", version),
        ("CFBundleVersion", version),
        // `.cargo/config.toml` sets it, and the binary is built for it.
        ("LSMinimumSystemVersion", env!("MACOSX_DEPLOYMENT_TARGET")),
    ] {
        run(Command::new("plutil")
            .args(["-insert", key, "-string", value])
            .arg(&plist))?;
    }
    run(Command::new("plutil").arg("-lint").arg(&plist))?;

    compile_icon(&root.join(SOURCES).join("aeri.icon"), &resources)
}

/// Compiles `icon` into `resources`: the asset catalog, and the `.icns` that macOS 15 uses.
fn compile_icon(icon: &Path, resources: &Path) -> Result<()> {
    let scratch = tempfile::tempdir().context("could not create a temporary directory")?;
    let output = actool()
        .arg(icon)
        .arg("--compile")
        .arg(resources)
        .args(["--app-icon", "aeri", "--platform", "macosx"])
        .args(["--target-device", "mac"])
        .args([
            "--minimum-deployment-target",
            env!("MACOSX_DEPLOYMENT_TARGET"),
        ])
        .arg("--output-partial-info-plist")
        .arg(scratch.path().join("partial.plist"))
        .args([
            "--errors",
            "--warnings",
            "--output-format",
            "human-readable-text",
        ])
        .output()
        .context("failed to start `xcrun`")?;
    // `actool` writes what went wrong to its standard output.
    let said = [output.stdout, output.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    ensure!(
        output.status.success(),
        "`actool` could not compile {}: {}\n{said}",
        icon.display(),
        output.status
    );
    for name in ["Assets.car", "aeri.icns"] {
        ensure!(
            resources.join(name).is_file(),
            "`actool` compiled no {name} from {}\n{said}",
            icon.display()
        );
    }
    Ok(())
}

/// Signs `app` ad hoc and checks the signature.
fn sign(app: &Path) -> Result<()> {
    run(Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(app))?;
    run(Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `actool --version` prints for `number`.
    fn printed(number: &str) -> String {
        format!(
            "<dict>\n<key>bundle-version</key>\n<string>25509</string>\n\
             <key>short-bundle-version</key>\n<string>{number}</string>\n</dict>"
        )
    }

    fn refusal(version: Result<&str, &str>) -> String {
        check_actool(&version.map(String::from).map_err(String::from))
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn the_profile_is_release_unless_a_flag_names_another() {
        assert_eq!(profile(&[]).unwrap(), "release");
        assert_eq!(profile(&["--profile".into(), "dev".into()]).unwrap(), "dev");
        assert!(profile(&["--profile".into()]).is_err());
        assert!(profile(&["--debug".into()]).is_err());
    }

    #[test]
    fn an_actool_from_xcode_26_or_later_is_accepted() {
        check_actool(&Ok(printed("26.0"))).unwrap();
        check_actool(&Ok(printed("27.3"))).unwrap();
    }

    #[test]
    fn a_missing_or_old_actool_says_what_to_install() {
        let missing = refusal(Err("unable to find utility \"actool\""));
        assert!(missing.contains("install Xcode 26 or later"), "{missing}");
        assert!(missing.contains("unable to find utility"), "{missing}");
        let old = refusal(Ok(&printed("16.4")));
        assert!(
            old.contains("16.4") && old.contains("install Xcode 26 or later"),
            "{old}"
        );
    }

    #[test]
    fn unreadable_actool_output_is_an_error() {
        assert!(refusal(Ok("<dict/>")).contains("could not read"));
        assert!(refusal(Ok(&printed("beta"))).contains("beta"));
    }

    #[test]
    fn every_file_the_bundle_is_assembled_from_is_in_the_repository() {
        let root = workspace_root().unwrap();
        for name in NOTICES {
            assert!(root.join(name).is_file(), "{name}");
        }
        for name in ["Info.plist", "aeri.icon/icon.json"] {
            assert!(root.join(SOURCES).join(name).is_file(), "{name}");
        }
    }
}
