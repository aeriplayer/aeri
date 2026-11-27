//! Build-time code that `deny.toml`'s checksums of `build.rs` cannot pin (ADR 0034, ADR 0035).
//!
//! - A build script that reads other files (`include!`, `#[path]`, `mod name;`) has each of them
//!   pinned by SHA-256. The compiler says which files those are: rustc's dep-info for the script.
//! - Procedural macros and build-dependencies run code at compile time without a build script of
//!   their own. They are known by name and version: a new one, or a new version of one, fails the
//!   check until the change is read and the list updated.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result};
use cargo_metadata::{DependencyKind, Metadata};
use rustc_dep_info::Contents;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// `.config/build-time-code.toml`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) struct Config {
    #[serde(default)]
    proc_macros: BTreeSet<String>,
    #[serde(default)]
    build_dependencies: BTreeSet<String>,
    #[serde(default)]
    included: Vec<Included>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Included {
    #[serde(rename = "crate")]
    name: String,
    files: Vec<Pinned>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pinned {
    path: String,
    sha256: String,
}

/// A build script in the resolved graph: where it lives and how its crate compiles it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Script {
    name: String,
    root: PathBuf,
    path: PathBuf,
    edition: String,
    features: Vec<String>,
    /// Crate names as the script writes them, so `extern crate` finds something to resolve.
    build_dependencies: Vec<String>,
}

/// The compile-time code of one or more resolved graphs.
#[derive(Debug, Default)]
pub(crate) struct Observed {
    scripts: BTreeSet<Script>,
    proc_macros: BTreeSet<String>,
    build_dependencies: BTreeSet<String>,
}

impl Observed {
    /// Adds what `metadata`'s graph runs at compile time.
    pub(crate) fn extend(&mut self, metadata: &Metadata) {
        let nodes = metadata.resolve.iter().flat_map(|resolve| &resolve.nodes);
        let features: BTreeMap<_, _> = nodes
            .clone()
            .map(|node| (&node.id, &node.features))
            .collect();
        for package in &metadata.packages {
            let name = package.name.to_string();
            if let (Some(script), Some(root)) = (
                package
                    .targets
                    .iter()
                    .find(|target| target.is_custom_build()),
                package.manifest_path.parent(),
            ) {
                self.scripts.insert(Script {
                    name: name.clone(),
                    root: root.as_std_path().to_path_buf(),
                    path: script.src_path.as_std_path().to_path_buf(),
                    edition: package.edition.as_str().to_owned(),
                    features: features.get(&package.id).map_or_else(Vec::new, |enabled| {
                        enabled.iter().map(ToString::to_string).collect()
                    }),
                    build_dependencies: package
                        .dependencies
                        .iter()
                        .filter(|dependency| dependency.kind == DependencyKind::Build)
                        .map(|dependency| {
                            dependency
                                .rename
                                .as_deref()
                                .unwrap_or(&dependency.name)
                                .replace('-', "_")
                        })
                        .collect(),
                });
            }
            if package
                .targets
                .iter()
                .any(cargo_metadata::Target::is_proc_macro)
            {
                self.proc_macros
                    .insert(format!("{name}@{}", package.version));
            }
        }
        for dependency in nodes.flat_map(|node| &node.deps) {
            if dependency
                .dep_kinds
                .iter()
                .any(|kind| kind.kind == DependencyKind::Build)
            {
                let package = &metadata[&dependency.pkg];
                self.build_dependencies
                    .insert(format!("{}@{}", package.name, package.version));
            }
        }
    }
}

/// Every way `observed` disagrees with `config`. `read` returns a file's bytes; `closure` the
/// files, other than the script itself, that the compiler reads for a build script.
pub(crate) fn problems(
    config: &Config,
    observed: &Observed,
    read: &dyn Fn(&Path) -> Result<Vec<u8>>,
    closure: &dyn Fn(&Script) -> Result<BTreeSet<PathBuf>>,
) -> Vec<String> {
    let mut problems = name_problems("proc macro", &config.proc_macros, &observed.proc_macros);
    problems.extend(name_problems(
        "build-dependency",
        &config.build_dependencies,
        &observed.build_dependencies,
    ));
    problems.extend(included_problems(config, observed, read, closure));
    problems
}

fn name_problems(
    what: &str,
    listed: &BTreeSet<String>,
    observed: &BTreeSet<String>,
) -> Vec<String> {
    let unlisted = observed.difference(listed).map(|name| {
        format!("{name}: a {what} not in .config/build-time-code.toml; read it (or what changed in it), then list it")
    });
    let gone = listed.difference(observed).map(|name| {
        format!("{name}: listed as a {what} in .config/build-time-code.toml but not in the graph; remove or update it")
    });
    unlisted.chain(gone).collect()
}

fn included_problems(
    config: &Config,
    observed: &Observed,
    read: &dyn Fn(&Path) -> Result<Vec<u8>>,
    closure: &dyn Fn(&Script) -> Result<BTreeSet<PathBuf>>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for script in &observed.scripts {
        let entry = config
            .included
            .iter()
            .find(|entry| entry.name == script.name);
        let read_by_compiler = match closure(script) {
            Ok(files) => files,
            Err(error) => {
                problems.push(format!("{}: {error:#}", script.name));
                continue;
            }
        };
        match entry {
            None if read_by_compiler.is_empty() => {}
            None => problems.push(format!(
                "{}: its build script reads other files that deny.toml's checksum does not \
                 cover ({}); pin them under [[included]] in .config/build-time-code.toml",
                script.name,
                listing(&read_by_compiler)
            )),
            Some(_) if read_by_compiler.is_empty() => problems.push(format!(
                "{}: its build script reads no other files; remove its [[included]] entry",
                script.name
            )),
            Some(entry) => {
                problems.extend(closure_problems(script, entry, &read_by_compiler));
                problems.extend(pinned_problems(script, entry, read));
            }
        }
    }
    let with_scripts: BTreeSet<_> = observed.scripts.iter().map(|s| s.name.as_str()).collect();
    problems.extend(
        config
            .included
            .iter()
            .filter(|entry| !with_scripts.contains(entry.name.as_str()))
            .map(|entry| {
                format!(
                    "{}: has an [[included]] entry but no build script in the graph; remove it",
                    entry.name
                )
            }),
    );
    problems
}

fn listing(files: &BTreeSet<PathBuf>) -> String {
    files
        .iter()
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Where the files an entry pins and the files the compiler reads differ.
fn closure_problems(
    script: &Script,
    entry: &Included,
    read_by_compiler: &BTreeSet<PathBuf>,
) -> Vec<String> {
    let pinned: BTreeSet<PathBuf> = entry.files.iter().map(|f| PathBuf::from(&f.path)).collect();
    let unpinned = read_by_compiler.difference(&pinned).map(|file| {
        format!(
            "{}: its build script reads {}, which .config/build-time-code.toml does not pin",
            script.name,
            file.display()
        )
    });
    let unread = pinned.difference(read_by_compiler).map(|file| {
        format!(
            "{}: .config/build-time-code.toml pins {}, which its build script no longer reads",
            script.name,
            file.display()
        )
    });
    unpinned.chain(unread).collect()
}

fn pinned_problems(
    script: &Script,
    entry: &Included,
    read: &dyn Fn(&Path) -> Result<Vec<u8>>,
) -> Vec<String> {
    entry
        .files
        .iter()
        .filter_map(|file| match read(&script.root.join(&file.path)) {
            Err(error) => Some(format!(
                "{}: could not read {}: {error:#}",
                script.name, file.path
            )),
            Ok(bytes) => {
                let found = sha256(&bytes);
                (found != file.sha256).then(|| {
                    format!(
                        "{}: {} is now {found}, not the {} that was read; read it again and \
                         update .config/build-time-code.toml",
                        script.name, file.path, file.sha256
                    )
                })
            }
        })
        .collect()
}

/// The files, relative to the crate root and other than the script, that rustc reads to
/// expand `script`: what it includes, what it names with `#[path]`, and its `mod` files.
///
/// rustc writes the dep-info once the script is expanded, which is before it fails on what the
/// script does with its build-dependencies or on its `env!` variables. It cannot expand
/// `extern crate` for a crate it cannot find, so each build-dependency is an empty stand-in.
pub(crate) fn closure_of(script: &Script) -> Result<BTreeSet<PathBuf>> {
    let scratch = tempfile::tempdir().context("could not create a temporary directory")?;
    let dep_info = scratch.path().join("script.d");
    let stand_in = scratch.path().join("libstand_in.rmeta");
    let empty = scratch.path().join("empty.rs");
    fs_err::write(&empty, "")?;
    let made = Command::new("rustc")
        .args(["--crate-type=lib", "--crate-name=stand_in"])
        .arg(format!("--emit=metadata={}", stand_in.display()))
        .arg(&empty)
        .output()
        .context("could not run rustc")?;
    anyhow::ensure!(
        made.status.success(),
        "rustc could not build a stand-in crate: {}",
        String::from_utf8_lossy(&made.stderr)
    );
    let mut rustc = Command::new("rustc");
    rustc
        .args(["--crate-type=bin", "--crate-name=build_script_build"])
        .args(["--cap-lints=allow", "--edition", &script.edition])
        .arg(format!("--emit=dep-info={}", dep_info.display()))
        .current_dir(&script.root);
    for feature in &script.features {
        rustc.arg("--cfg").arg(format!("feature=\"{feature}\""));
    }
    for name in &script.build_dependencies {
        rustc
            .arg("--extern")
            .arg(format!("{name}={}", stand_in.display()));
    }
    let output = rustc
        .arg(&script.path)
        .output()
        .context("could not run rustc")?;
    let contents = Contents::read_file(&dep_info).with_context(|| {
        format!(
            "rustc wrote no dep-info for the build script; it said: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })?;
    let own = script
        .path
        .strip_prefix(&script.root)
        .unwrap_or(&script.path);
    Ok(contents
        .sources
        .keys()
        .map(|source| {
            let path = Path::new(source.as_str());
            path.strip_prefix(&script.root)
                .unwrap_or(path)
                .to_path_buf()
        })
        .filter(|path| path != own)
        .collect())
}

/// The digest as 64 lower-case hex digits, the form `.config/build-time-code.toml` records.
fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    fn files<const N: usize>(entries: [(&str, &str); N]) -> BTreeMap<PathBuf, Vec<u8>> {
        entries
            .into_iter()
            .map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()))
            .collect()
    }

    fn script(name: &str) -> Script {
        Script {
            name: name.to_owned(),
            root: PathBuf::from(format!("/{name}")),
            path: PathBuf::from(format!("/{name}/build.rs")),
            edition: "2021".to_owned(),
            features: Vec::new(),
            build_dependencies: Vec::new(),
        }
    }

    /// `scripts` are `(crate, files the compiler reads besides the script)`; `disk` holds the
    /// bytes of every file by absolute path.
    fn problems_in(
        config: &str,
        scripts: &[(&str, &[&str])],
        disk: &BTreeMap<PathBuf, Vec<u8>>,
    ) -> Vec<String> {
        let config: Config = toml::from_str(config).unwrap();
        let observed = Observed {
            scripts: scripts.iter().map(|(name, _)| script(name)).collect(),
            ..Observed::default()
        };
        let reads: BTreeMap<&str, BTreeSet<PathBuf>> = scripts
            .iter()
            .map(|(name, read)| (*name, read.iter().map(PathBuf::from).collect()))
            .collect();
        problems(
            &config,
            &observed,
            &|path| {
                disk.get(path)
                    .cloned()
                    .ok_or_else(|| anyhow!("no such file"))
            },
            &|script| {
                reads
                    .get(script.name.as_str())
                    .cloned()
                    .ok_or_else(|| anyhow!("rustc wrote no dep-info"))
            },
        )
    }

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn pin(crate_name: &str, path: &str) -> String {
        format!(
            "[[included]]\ncrate = \"{crate_name}\"\nfiles = [{{ path = \"{path}\", sha256 = \"{ABC}\" }}]"
        )
    }

    #[test]
    fn sha256_matches_the_published_test_vector() {
        assert_eq!(sha256(b"abc"), ABC);
        assert_eq!(sha256(b"").len(), 64);
    }

    #[test]
    fn a_script_that_reads_nothing_else_needs_no_entry() {
        assert_eq!(
            problems_in("", &[("a", &[])], &BTreeMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_script_that_reads_a_file_without_an_entry_is_reported() {
        let found = problems_in("", &[("a", &["x.rs", "y.rs"])], &BTreeMap::new());
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("a: its build script reads other files"));
        assert!(found[0].contains("x.rs, y.rs"));
    }

    #[test]
    fn a_pinned_file_that_matches_passes_and_one_that_changed_is_reported() {
        let config = pin("a", "x.rs");
        let mut disk = files([("/a/x.rs", "abc")]);
        assert_eq!(
            problems_in(&config, &[("a", &["x.rs"])], &disk),
            Vec::<String>::new()
        );

        disk.insert(PathBuf::from("/a/x.rs"), b"xyz".to_vec());
        let found = problems_in(&config, &[("a", &["x.rs"])], &disk);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("x.rs is now"));
        assert!(found[0].contains(ABC));
    }

    #[test]
    fn a_file_the_compiler_reads_but_the_entry_lacks_is_reported_and_so_is_the_reverse() {
        let config = pin("a", "x.rs");
        let disk = files([("/a/x.rs", "abc"), ("/a/y.rs", "abc")]);

        let found = problems_in(&config, &[("a", &["x.rs", "y.rs"])], &disk);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("reads y.rs, which"));

        let found = problems_in(&config, &[("a", &["y.rs"])], &disk);
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|p| p.contains("reads y.rs, which")));
        assert!(found.iter().any(|p| p.contains("pins x.rs, which")));
    }

    #[test]
    fn an_unreadable_pinned_file_or_a_script_rustc_cannot_expand_is_reported() {
        let found = problems_in(&pin("a", "x.rs"), &[("a", &["x.rs"])], &BTreeMap::new());
        assert!(found[0].starts_with("a: could not read x.rs"));

        let config: Config = toml::from_str("").unwrap();
        let observed = Observed {
            scripts: BTreeSet::from([script("a")]),
            ..Observed::default()
        };
        let found = problems(&config, &observed, &|_| Ok(Vec::new()), &|_| {
            Err(anyhow!("rustc wrote no dep-info"))
        });
        assert_eq!(found, ["a: rustc wrote no dep-info"]);
    }

    #[test]
    fn an_entry_that_no_longer_applies_is_stale() {
        let config = pin("a", "x.rs");

        let found = problems_in(&config, &[("a", &[])], &BTreeMap::new());
        assert!(found[0].starts_with("a: its build script reads no other files"));

        let found = problems_in(&config, &[], &BTreeMap::new());
        assert!(found[0].starts_with("a: has an [[included]] entry but no build script"));
    }

    #[test]
    fn crates_that_run_code_at_compile_time_are_known_by_name() {
        let config: Config = toml::from_str(
            "proc-macros = [\"known@1.0.0\", \"gone@1.0.0\"]\nbuild-dependencies = [\"cc@1.0.0\"]",
        )
        .unwrap();
        let observed = Observed {
            proc_macros: BTreeSet::from(["known@1.0.0".to_owned(), "known@1.0.1".to_owned()]),
            build_dependencies: BTreeSet::from(["cc@1.0.0".to_owned()]),
            ..Observed::default()
        };

        let found = problems(&config, &observed, &|_| Err(anyhow!("unused")), &|_| {
            Err(anyhow!("unused"))
        });

        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("known@1.0.1: a proc macro not in"));
        assert!(found[1].starts_with("gone@1.0.0: listed as a proc macro"));
    }

    #[test]
    fn rustc_names_the_files_a_script_includes_even_when_it_cannot_compile_it() {
        let root = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| fs_err::write(root.path().join(name), text).unwrap();
        fs_err::create_dir(root.path().join("sub")).unwrap();
        write(
            "build.rs",
            "extern crate missing_build_dependency;\n\
             include!(\"data.rs\");\n\
             #[path = \"sub/helper.rs\"]\nmod helper;\n\
             mod sibling;\n\
             #[cfg(feature = \"on\")]\nmod gated;\n\
             #[cfg(feature = \"off\")]\nmod absent;\n\
             fn main() { let _ = env!(\"CARGO_PKG_NAME\"); }\n",
        );
        for name in ["data.rs", "sub/helper.rs", "sibling.rs", "gated.rs"] {
            write(name, "");
        }
        let script = Script {
            name: "demo".to_owned(),
            root: root.path().to_path_buf(),
            path: root.path().join("build.rs"),
            edition: "2021".to_owned(),
            features: vec!["on".to_owned()],
            build_dependencies: vec!["missing_build_dependency".to_owned()],
        };

        let read = closure_of(&script).unwrap();

        let expected: BTreeSet<PathBuf> = ["data.rs", "gated.rs", "sibling.rs", "sub/helper.rs"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(read, expected);
    }

    #[test]
    fn a_script_that_rustc_cannot_even_parse_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        fs_err::write(root.path().join("build.rs"), "fn main( {").unwrap();
        let script = Script {
            path: root.path().join("build.rs"),
            root: root.path().to_path_buf(),
            ..script("broken")
        };

        assert!(closure_of(&script).is_err());
    }

    #[test]
    fn the_repository_config_parses_with_every_pinned_digest_well_formed() {
        let config: Config =
            toml::from_str(include_str!("../../.config/build-time-code.toml")).unwrap();
        assert!(!config.proc_macros.is_empty());
        assert!(!config.build_dependencies.is_empty());
        for file in config.included.iter().flat_map(|entry| &entry.files) {
            assert_eq!(file.sha256.len(), 64, "{}", file.path);
            assert!(
                file.sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            );
        }
    }
}
