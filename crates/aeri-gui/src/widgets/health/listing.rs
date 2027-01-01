//! The rows of the health tab: the findings under a heading for each kind, with the words for
//! each and the tracks each one chooses.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_player::{AlbumField, FileProblem, Finding, FindingKind, Snapshot};
use gpui_kit::SharedString;

use crate::browse::Files;
use crate::preview::one_line;

/// One row of the list.
pub(super) enum Row {
    /// A kind, and how many findings are of it.
    Heading(SharedString),
    Finding(Listed),
}

/// One finding as the list shows it.
#[derive(Clone)]
pub(super) struct Listed {
    pub(super) finding: Finding,
    pub(super) label: SharedString,
    /// What a screen reader calls it: the label and the kind it is listed under.
    pub(super) name: SharedString,
    /// The label and every path, for the tooltip.
    pub(super) whole: SharedString,
    /// The files of the finding that are tracks of the library, if any is.
    pub(super) files: Option<Files>,
}

/// The rows of `findings`, grouped by kind and in the order given within each.
pub(super) fn listing<'a>(
    findings: impl IntoIterator<Item = &'a Finding>,
    library: &Snapshot,
) -> Vec<Row> {
    let tracks: HashSet<&Path> = library
        .tracks()
        .iter()
        .filter_map(|track| track.source.file())
        .collect();
    let mut kinds: BTreeMap<(u8, String), Vec<Listed>> = BTreeMap::new();
    for finding in findings {
        let files: BTreeSet<PathBuf> = finding
            .paths
            .iter()
            .filter(|path| tracks.contains(path.as_path()))
            .cloned()
            .collect();
        let label = one_line(&label(finding, !files.is_empty()));
        let paths = finding
            .paths
            .iter()
            .map(|path| one_line(&path.display().to_string()));
        let whole = std::iter::once(label.clone())
            .chain(paths)
            .collect::<Vec<_>>()
            .join("\n");
        let (rank, title) = heading(&finding.kind);
        let name = format!("{label}, {title}");
        kinds.entry((rank, title)).or_default().push(Listed {
            finding: finding.clone(),
            name: name.into(),
            label: label.into(),
            whole: whole.into(),
            files: (!files.is_empty()).then(|| Arc::new(files)),
        });
    }
    kinds
        .into_iter()
        .flat_map(|((_, title), listed)| {
            let heading = Row::Heading(format!("{title} ({})", listed.len()).into());
            std::iter::once(heading).chain(listed.into_iter().map(Row::Finding))
        })
        .collect()
}

/// Where the kind stands in the list, and what it is called.
fn heading(kind: &FindingKind) -> (u8, String) {
    let (rank, title) = match kind {
        FindingKind::Missing(field) => return (0, format!("Missing {field}")),
        FindingKind::Unwritable(_) => (1, "Tags aeri cannot write"),
        FindingKind::AboveTotal { .. } => (2, "Number above its total"),
        FindingKind::Differs { field, .. } => match field {
            AlbumField::Name => (3, "One album, its name spelled in several ways"),
            AlbumField::Artist => (4, "One album, several album artists"),
            AlbumField::Date => (5, "One album, several dates"),
            AlbumField::TrackTotal { .. } => (6, "One disc, several track totals"),
            AlbumField::DiscTotal => (7, "One album, several disc totals"),
        },
        FindingKind::NoAlbumArtist { .. } => (8, "Several artists and no album artist"),
        FindingKind::SharedNumber { .. } => (9, "Two titles with one number"),
        FindingKind::Duplicates { .. } => (10, "Duplicate tracks"),
        FindingKind::File(problem) => match problem {
            FileProblem::CannotReadFile { .. } => (11, "Files that cannot be read"),
            FileProblem::CannotReadFolder { .. } => (12, "Folders that cannot be read"),
            FileProblem::FolderGone => (13, "Library folders that are not there"),
            FileProblem::NotAudio => (14, "Not FLAC or MP3"),
            FileProblem::Damaged { .. } => (15, "Damaged files"),
            FileProblem::Refused(_) => (16, "Tags cannot be saved to the file"),
            FileProblem::Leftover => (17, "Left by a write that did not finish"),
            FileProblem::Panicked { .. } => (18, "Files the check failed on"),
            _ => (19, "Other problems"),
        },
    };
    (rank, title.to_owned())
}

/// What the row says of `finding`, under its heading. A finding about no track of the library
/// gives its whole path.
fn label(finding: &Finding, of_tracks: bool) -> String {
    let first = finding
        .paths
        .first()
        .map_or_else(|| Path::new(""), PathBuf::as_path);
    let track = || {
        if of_tracks {
            in_folder(first)
        } else {
            first.display().to_string()
        }
    };
    let folder = || {
        first
            .parent()
            .and_then(Path::file_name)
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    };
    match &finding.kind {
        FindingKind::Missing(_) => track(),
        FindingKind::Unwritable(problem) => format!("{}: {problem}", track()),
        FindingKind::AboveTotal {
            field,
            number,
            total,
        } => format!("{}: {field} {number} of {total}", track()),
        FindingKind::Differs { field, versions } => match field {
            AlbumField::TrackTotal { disc } => {
                format!("{}, disc {disc}: {}", folder(), quoted(versions))
            }
            _ => format!("{}: {}", folder(), quoted(versions)),
        },
        FindingKind::NoAlbumArtist { artists } => format!("{}: {}", folder(), quoted(artists)),
        FindingKind::SharedNumber {
            disc,
            track,
            titles,
        } => format!(
            "{}, disc {disc}, track {track}: {}",
            folder(),
            quoted(titles)
        ),
        FindingKind::Duplicates {
            artists,
            titles,
            albums,
        } => format!(
            "{} — {} on {}, {} files",
            artists.join("; "),
            titles.join("; "),
            albums.join("; "),
            finding.paths.len()
        ),
        FindingKind::File(problem) => match problem {
            FileProblem::FolderGone | FileProblem::NotAudio | FileProblem::Leftover => track(),
            _ => format!("{}: {problem}", track()),
        },
    }
}

/// A path as its folder's name and its own, which tells one `01.flac` from another.
fn in_folder(path: &Path) -> String {
    let folder = path.parent().and_then(Path::file_name);
    let name = path.file_name().unwrap_or(path.as_os_str());
    folder
        .map_or_else(PathBuf::new, PathBuf::from)
        .join(name)
        .display()
        .to_string()
}

fn quoted(versions: &[Box<[Arc<str>]>]) -> String {
    versions
        .iter()
        .map(|values| format!("“{}”", values.join("; ")))
        .collect::<Vec<_>>()
        .join(", ")
}
