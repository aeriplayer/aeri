//! Dependency policy that cargo-deny cannot express (`cargo xtask check-deps`).
//!
//! - Every external dependency a workspace crate declares turns default features off and
//!   names the features it uses, so nothing is compiled that the code did not ask for.
//! - `deny.toml` allows build scripts only through checksummed `bans.build.bypass` entries
//!   (ADR 0034): `allow-build-scripts` stays empty, and every entry still names a crate with
//!   a build script, so the list cannot accumulate stale permissions.
//!
//! - Build-time code that `deny.toml` cannot pin: files a build script includes, procedural
//!   macros and build-dependencies (`build_time`, ADR 0034).
//!
//! All are read from `cargo metadata` for each platform in `deny.toml`'s `[graph]`, the
//! same dependency graph cargo-deny checks.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use cargo_metadata::{CargoOpt, Metadata, MetadataCommand};
use serde::Deserialize;

use crate::build_time;
use crate::workspace_root;

/// The parts of `deny.toml` this check reads; cargo-deny owns the rest.
#[derive(Debug, Deserialize)]
struct DenyConfig {
    graph: Graph,
    #[serde(default)]
    bans: Bans,
}

#[derive(Debug, Deserialize)]
struct Graph {
    targets: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Bans {
    #[serde(default)]
    build: Build,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Build {
    /// Any entry form cargo-deny accepts; this check only needs to know whether it is empty.
    #[serde(default)]
    allow_build_scripts: Vec<toml::Value>,
    #[serde(default)]
    bypass: Vec<Bypass>,
}

#[derive(Debug, Deserialize)]
struct Bypass {
    #[serde(rename = "crate")]
    name: String,
}

/// A dependency as a workspace crate declares it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Declared {
    dependant: String,
    dependency: String,
    external: bool,
    default_features: bool,
}

/// Runs both checks and reports every violation at once.
pub(crate) fn check() -> Result<()> {
    let root = workspace_root()?;
    let deny_path = root.join("deny.toml");
    let deny: DenyConfig = toml::from_str(&fs_err::read_to_string(&deny_path)?)
        .with_context(|| format!("could not parse {}", deny_path.display()))?;

    let mut declared = BTreeSet::new();
    let mut build_time_code = build_time::Observed::default();
    for target in &deny.graph.targets {
        let metadata = metadata_for(root, target)?;
        declared.extend(declared_dependencies(&metadata));
        build_time_code.extend(&metadata);
    }
    // cargo-deny reads the graph without combining platforms: a macOS-only crate under a
    // Linux-only dependency is in its graph, so a bypass entry for it is needed and not stale.
    let with_build_scripts: BTreeSet<String> =
        build_script_crates(&metadata_everywhere(root)?).collect();

    let allowed_by_name = allowed_by_name(&deny.bans.build.allow_build_scripts);
    let stale = stale_entries(&deny.bans.build.bypass, &with_build_scripts).map(|name| {
        format!(
            "deny.toml: `{name}` has a bypass entry but no crate of that name has a build \
             script; remove it"
        )
    });
    let build_time_path = root.join(".config/build-time-code.toml");
    let build_time_config: build_time::Config =
        toml::from_str(&fs_err::read_to_string(&build_time_path)?)
            .with_context(|| format!("could not parse {}", build_time_path.display()))?;
    let build_time_problems = build_time::problems(
        &build_time_config,
        &build_time_code,
        &|path| fs_err::read(path).map_err(Into::into),
        &build_time::closure_of,
    );
    let problems: Vec<String> = default_feature_violations(&declared)
        .chain(allowed_by_name)
        .chain(stale)
        .chain(build_time_problems)
        .collect();
    if problems.is_empty() {
        return Ok(());
    }
    bail!("dependency policy violated:\n  {}", problems.join("\n  "));
}

/// The resolved graph for every platform at once, with every feature on.
fn metadata_everywhere(root: &Path) -> Result<Metadata> {
    MetadataCommand::new()
        .current_dir(root)
        .features(CargoOpt::AllFeatures)
        .other_options(["--locked"].map(String::from))
        .exec()
        .context("cargo metadata failed for the whole graph")
}

/// The resolved graph for one platform, with every feature on, as cargo-deny sees it.
fn metadata_for(root: &Path, target: &str) -> Result<Metadata> {
    MetadataCommand::new()
        .current_dir(root)
        .features(CargoOpt::AllFeatures)
        .other_options(["--locked", "--filter-platform", target].map(String::from))
        .exec()
        .with_context(|| format!("`cargo metadata` failed for {target}"))
}

fn declared_dependencies(metadata: &Metadata) -> impl Iterator<Item = Declared> {
    metadata
        .workspace_packages()
        .into_iter()
        .flat_map(|package| {
            package.dependencies.iter().map(|dependency| Declared {
                dependant: package.name.to_string(),
                dependency: dependency.name.clone(),
                external: dependency.path.is_none(),
                default_features: dependency.uses_default_features,
            })
        })
}

fn build_script_crates(metadata: &Metadata) -> impl Iterator<Item = String> {
    metadata
        .packages
        .iter()
        .filter(|package| {
            package
                .targets
                .iter()
                .any(cargo_metadata::Target::is_custom_build)
        })
        .map(|package| package.name.to_string())
}

/// External dependencies declared with their default features left on.
fn default_feature_violations(declared: &BTreeSet<Declared>) -> impl Iterator<Item = String> {
    declared
        .iter()
        .filter(|d| d.external && d.default_features)
        .map(|d| {
            format!(
                "{}: `{}` keeps its default features; set `default-features = false` and \
                 list the features the code uses",
                d.dependant, d.dependency
            )
        })
}

/// A non-empty `allow-build-scripts` trusts a crate by name, which ADR 0034 replaces with a
/// checksum.
fn allowed_by_name(allowed: &[toml::Value]) -> impl Iterator<Item = String> {
    (!allowed.is_empty())
        .then(|| {
            "deny.toml: allow-build-scripts must stay empty; record the build script's checksum in \
         a [[bans.build.bypass]] entry instead (ADR 0034)"
                .to_owned()
        })
        .into_iter()
}

/// Bypass entries that name no crate with a build script. An entry may carry a version, as
/// `name@1`, when two versions of a crate have scripts that differ.
fn stale_entries<'a>(
    bypass: &'a [Bypass],
    with_build_scripts: &'a BTreeSet<String>,
) -> impl Iterator<Item = &'a str> {
    bypass
        .iter()
        .map(|entry| entry.name.as_str())
        .filter(|name| !with_build_scripts.contains(name.split_once('@').map_or(*name, |(n, _)| n)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(dependency: &str, external: bool, default_features: bool) -> Declared {
        Declared {
            dependant: "member".into(),
            dependency: dependency.into(),
            external,
            default_features,
        }
    }

    #[test]
    fn only_external_dependencies_with_defaults_are_reported() {
        let all = BTreeSet::from([
            declared("lean", true, false),
            declared("heavy", true, true),
            declared("sibling", false, true),
        ]);
        let violations: Vec<_> = default_feature_violations(&all).collect();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].starts_with("member: `heavy`"));
    }

    fn bypass(name: &str) -> Bypass {
        Bypass { name: name.into() }
    }

    #[test]
    fn bypass_entries_without_a_build_script_are_stale() {
        let present = BTreeSet::from(["heavy".to_owned()]);
        let entries = [bypass("heavy"), bypass("gone")];
        assert_eq!(
            stale_entries(&entries, &present).collect::<Vec<_>>(),
            ["gone"]
        );
    }

    #[test]
    fn a_bypass_entry_with_a_version_is_stale_only_when_its_crate_has_no_build_script() {
        let present = BTreeSet::from(["heavy".to_owned()]);
        let entries = [bypass("heavy@1"), bypass("gone@2")];
        assert_eq!(
            stale_entries(&entries, &present).collect::<Vec<_>>(),
            ["gone@2"]
        );
    }

    #[test]
    fn an_allow_list_of_any_form_is_reported_and_an_empty_one_is_not() {
        let by_name = [toml::Value::String("heavy".into())];
        let by_table: [toml::Value; 1] = [toml::from_str("name = \"heavy\"").unwrap()];

        assert_eq!(allowed_by_name(&by_name).count(), 1);
        assert_eq!(allowed_by_name(&by_table).count(), 1);
        assert_eq!(allowed_by_name(&[]).count(), 0);
    }

    #[test]
    fn a_deny_config_without_a_build_section_has_no_bypass_entries() {
        let config: DenyConfig =
            toml::from_str("[graph]\ntargets = [\"a\"]\n[bans]\nwildcards = \"deny\"").unwrap();
        assert_eq!(config.graph.targets, ["a"]);
        assert_eq!(
            config.bans.build.allow_build_scripts,
            Vec::<toml::Value>::new()
        );
        assert!(config.bans.build.bypass.is_empty());
    }

    #[test]
    fn bypass_entries_are_read_by_crate_name() {
        let config: DenyConfig = toml::from_str(
            "[graph]\ntargets = [\"a\"]\n[[bans.build.bypass]]\ncrate = \"heavy\"\n\
             build-script = \"00\"",
        )
        .unwrap();
        assert_eq!(config.bans.build.bypass[0].name, "heavy");
    }

    #[test]
    fn the_repository_deny_config_parses_and_trusts_no_build_script_by_name() {
        let config: DenyConfig = toml::from_str(include_str!("../../deny.toml")).unwrap();
        assert_eq!(
            config.bans.build.allow_build_scripts,
            Vec::<toml::Value>::new()
        );
        assert!(!config.bans.build.bypass.is_empty());
        assert!(
            config
                .graph
                .targets
                .iter()
                .any(|t| t == "aarch64-apple-darwin")
        );
    }
}
