//! Dependency policy that cargo-deny cannot express (`cargo xtask check-deps`).
//!
//! Every external dependency a workspace crate declares turns default features off and names
//! the features it uses, so nothing is compiled that the code did not ask for. Read from
//! `cargo metadata` for each platform in `deny.toml`'s `[graph]`, the graph cargo-deny checks.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use cargo_metadata::{CargoOpt, Metadata, MetadataCommand};
use serde::Deserialize;

use crate::workspace_root;

/// The parts of `deny.toml` this check reads; cargo-deny owns the rest.
#[derive(Debug, Deserialize)]
struct DenyConfig {
    graph: Graph,
}

#[derive(Debug, Deserialize)]
struct Graph {
    targets: Vec<String>,
}

/// A dependency as a workspace crate declares it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Declared {
    dependent: String,
    dependency: String,
    external: bool,
    default_features: bool,
}

/// Runs the check and reports every violation at once.
pub(crate) fn check() -> Result<()> {
    let root = workspace_root()?;
    let deny_path = root.join("deny.toml");
    let deny: DenyConfig = toml::from_str(&fs_err::read_to_string(&deny_path)?)
        .with_context(|| format!("could not parse {}", deny_path.display()))?;

    let mut declared = BTreeSet::new();
    for target in &deny.graph.targets {
        declared.extend(declared_dependencies(&metadata_for(root, target)?));
    }
    let problems: Vec<String> = default_feature_violations(&declared).collect();
    if problems.is_empty() {
        return Ok(());
    }
    bail!("dependency policy violated:\n  {}", problems.join("\n  "));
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
                dependent: package.name.to_string(),
                dependency: dependency.name.clone(),
                external: dependency.path.is_none(),
                default_features: dependency.uses_default_features,
            })
        })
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
                d.dependent, d.dependency
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(dependency: &str, external: bool, default_features: bool) -> Declared {
        Declared {
            dependent: "member".into(),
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

    #[test]
    fn the_repository_deny_config_names_the_platforms() {
        let config: DenyConfig = toml::from_str(include_str!("../../deny.toml")).unwrap();
        assert!(
            config
                .graph
                .targets
                .iter()
                .any(|t| t == "aarch64-apple-darwin")
        );
    }
}
