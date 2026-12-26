//! What the tag editor decides: what a selection's fields hold, and which files an edit changes.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::{ChangeSet, FieldName, FileChange, FileStamp, Tags, Track};
use aeri_library::{Snapshot, other_names};

/// The fields offered whether or not a file has them, in the order they are shown.
const USUAL: [&str; 14] = [
    "TITLE",
    "ARTIST",
    "ALBUM",
    "ALBUMARTIST",
    "DATE",
    "GENRE",
    "TRACKNUMBER",
    "TOTALTRACKS",
    "DISCNUMBER",
    "TOTALDISCS",
    "DISCSUBTITLE",
    "COMPOSER",
    "PERFORMER",
    "COMMENT",
];

/// Tracks chosen for editing, one per file, as one snapshot of the library has them.
#[derive(Debug, Clone)]
pub struct TagSelection {
    files: Box<[Chosen]>,
    fields: Box<[(FieldName, FieldState)]>,
}

/// One file, with the tags and the stamp that the same snapshot gave for it.
#[derive(Debug, Clone)]
struct Chosen {
    path: PathBuf,
    stamp: FileStamp,
    track: Arc<Track>,
}

impl TagSelection {
    /// The files at `paths` as `snapshot` has them. A path given twice counts once.
    ///
    /// # Errors
    ///
    /// [`UnplannableError`] when the snapshot lacks a track or a stamp for any of the paths.
    pub fn new(
        snapshot: &Snapshot,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, UnplannableError> {
        let mut seen = HashSet::new();
        let mut files = Vec::new();
        let mut unplannable = Vec::new();
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            match (snapshot.get(&path), snapshot.stamp(&path)) {
                (Some(track), Some(stamp)) => files.push(Chosen {
                    track: Arc::clone(track),
                    path,
                    stamp,
                }),
                _ => unplannable.push(path),
            }
        }
        if !unplannable.is_empty() {
            return Err(UnplannableError {
                paths: unplannable.into(),
            });
        }
        Ok(Self {
            fields: field_states(&files),
            files: files.into(),
        })
    }

    /// How many files there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether there are no files.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The usual fields first, present or not, then every other field a file has, by name.
    #[must_use]
    pub fn fields(&self) -> &[(FieldName, FieldState)] {
        &self.fields
    }

    /// The changes `edits` makes to these files. A file that would not change has no entry.
    ///
    /// Where an edit changes a file's field, the file's [other names](other_names) for it that
    /// held the same values, in the same order, are removed too, unless they have an edit of
    /// their own. One that held other values is kept.
    ///
    /// Whether a file can hold the new tags is not judged here.
    ///
    /// # Panics
    ///
    /// Never: [`new`](Self::new) keeps each path once, which is all a [`ChangeSet`] asks.
    #[must_use]
    pub fn plan(&self, edits: &TagEdits) -> ChangeSet {
        let changes = self.files.iter().filter_map(|file| {
            let before = &file.track.tags;
            FileChange::tags(
                file.path.clone(),
                file.stamp,
                before.clone(),
                edits.applied(before),
            )
        });
        ChangeSet::new(changes).expect("a selection holds each path once")
    }
}

fn field_states(files: &[Chosen]) -> Box<[(FieldName, FieldState)]> {
    let usual = USUAL.map(FieldName::from);
    let others: BTreeSet<&FieldName> = files
        .iter()
        .flat_map(|file| file.track.tags.iter().map(|(name, _)| name))
        .filter(|name| !usual.contains(name))
        .collect();
    usual
        .iter()
        .chain(others)
        .map(|name| (name.clone(), FieldState::of(files, name)))
        .collect()
}

/// What one field holds across the files of a [`TagSelection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldState {
    /// Every file has these values, in this order. Empty: no file has the field.
    Same(Box<[Arc<str>]>),
    /// The files differ, or only some have the field.
    Mixed,
}

impl FieldState {
    fn of(files: &[Chosen], name: &FieldName) -> Self {
        let mut values = files.iter().map(|file| file.track.tags.get(name.as_str()));
        let first = values.next().unwrap_or_default();
        if values.all(|other| other == first) {
            Self::Same(first.into())
        } else {
            Self::Mixed
        }
    }
}

/// What to do to each field. A field with no edit is left as each file has it.
///
/// A later edit of a field replaces the earlier one, so give all of a field's values in one
/// call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagEdits(BTreeMap<FieldName, FieldEdit>);

/// One field's edit. [`TagEdits`] never holds a `Set` or an `Add` of no values.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FieldEdit {
    Set(Vec<Arc<str>>),
    Add(Vec<Arc<str>>),
    Remove,
}

impl TagEdits {
    /// Gives every file exactly these values. No values removes the field.
    pub fn set(&mut self, field: FieldName, values: Vec<Arc<str>>) {
        let edit = if values.is_empty() {
            FieldEdit::Remove
        } else {
            FieldEdit::Set(values)
        };
        self.0.insert(field, edit);
    }

    /// Appends each of these values that a file's field does not already have.
    ///
    /// Values are compared exactly, case included. Adding no values is no edit, so it forgets
    /// an earlier edit of the field.
    pub fn add(&mut self, field: FieldName, values: Vec<Arc<str>>) {
        if values.is_empty() {
            self.keep(&field);
        } else {
            self.0.insert(field, FieldEdit::Add(values));
        }
    }

    /// Removes the field from every file.
    pub fn remove(&mut self, field: FieldName) {
        self.0.insert(field, FieldEdit::Remove);
    }

    /// Forgets the edit of this field.
    pub fn keep(&mut self, field: &FieldName) {
        self.0.remove(field);
    }

    /// The fields with an edit, in name order.
    pub fn fields(&self) -> impl Iterator<Item = &FieldName> {
        self.0.keys()
    }

    /// Whether no field has an edit.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn applied(&self, before: &Tags) -> Tags {
        let edited: Vec<(&FieldName, Vec<Arc<str>>)> = self
            .0
            .iter()
            .map(|(name, edit)| (name, edit.applied(before.get(name.as_str()))))
            .collect();
        // A copy of a field's old values under another name would now contradict it.
        let outdated: BTreeSet<FieldName> = edited
            .iter()
            .filter(|(name, after)| before.get(name.as_str()) != after.as_slice())
            .flat_map(|(name, _)| {
                let old = before.get(name.as_str());
                other_names(name.as_str()).filter(move |other| before.get(other) == old)
            })
            .map(FieldName::from)
            .collect();
        let kept = before
            .iter()
            .filter(|(name, _)| !self.0.contains_key(*name) && !outdated.contains(*name))
            .flat_map(|(name, values)| {
                values
                    .iter()
                    .map(move |value| (name.clone(), Arc::clone(value)))
            });
        let edited = edited
            .into_iter()
            .flat_map(|(name, after)| after.into_iter().map(move |value| (name.clone(), value)));
        kept.chain(edited).collect()
    }
}

impl FieldEdit {
    /// The values of a field that had `before`.
    fn applied(&self, before: &[Arc<str>]) -> Vec<Arc<str>> {
        match self {
            Self::Set(values) => values.clone(),
            Self::Add(values) => {
                let mut after = before.to_vec();
                for value in values {
                    if !after.contains(value) {
                        after.push(Arc::clone(value));
                    }
                }
                after
            }
            Self::Remove => Vec::new(),
        }
    }
}

/// Files the library cannot plan a change to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub struct UnplannableError {
    /// Each such path once, in the order given.
    pub paths: Box<[PathBuf]>,
}

impl fmt::Display for UnplannableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the library has not read ")?;
        if let Some((first, rest)) = self.paths.split_first() {
            // Clippy refuses `{:?}` on a path, but its `display()` would not escape it.
            fmt::Debug::fmt(first, f)?;
            if !rest.is_empty() {
                write!(f, " and {} more", rest.len())?;
            }
        }
        f.write_str("; if the file is still there, scan its folder and try again")
    }
}
