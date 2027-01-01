//! Which files go to the Trash.

use std::collections::HashSet;
use std::path::PathBuf;

use aeri_core::{ChangeSet, FileChange};
use aeri_library::Snapshot;

use crate::tag_edit::UnplannableError;

/// A change for each of the files at `paths`, as `snapshot` has them. A path given twice counts
/// once.
pub(crate) fn plan(
    snapshot: &Snapshot,
    paths: Vec<PathBuf>,
) -> Result<ChangeSet, UnplannableError> {
    let mut seen = HashSet::new();
    let mut changes = Vec::new();
    let mut unplannable = Vec::new();
    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        match (snapshot.get(&path), snapshot.stamp(&path)) {
            (Some(_), Some(stamp)) => changes.push(FileChange::trashed(path, stamp)),
            _ => unplannable.push(path),
        }
    }
    if !unplannable.is_empty() {
        return Err(UnplannableError {
            paths: unplannable.into(),
        });
    }
    // Each path was taken once.
    ChangeSet::new(changes).map_err(|duplicate| UnplannableError {
        paths: Box::new([duplicate.path]),
    })
}
