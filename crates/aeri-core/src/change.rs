//! Planned changes to files, as plain values: what would change is built and shown in full
//! before anything is written.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::iter;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::convert::Conversion;
use crate::fold::name_key;
use crate::stamp::FileStamp;
use crate::tags::{FieldName, Tags};

/// One planned change to one file.
///
/// The stamp is that of the file as `before` was read from it, so a file edited since is noticed
/// rather than overwritten. Take both from the same reading, never from the disk at planning
/// time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    path: PathBuf,
    stamp: FileStamp,
    change: Change,
    along: bool,
}

impl FileChange {
    /// Changes the tags of the file at `path` from `before` to `after`.
    ///
    /// `None` when `before` equals `after`.
    #[must_use]
    pub fn tags(path: PathBuf, stamp: FileStamp, before: Tags, after: Tags) -> Option<Self> {
        (before != after).then_some(Self {
            path,
            stamp,
            change: Change::Tags(TagChange { before, after }),
            along: false,
        })
    }

    /// Moves the file at `path` to `to`.
    ///
    /// `None` when `to` equals `path`. A change of case alone is a move.
    #[must_use]
    pub fn moved(path: PathBuf, stamp: FileStamp, to: PathBuf) -> Option<Self> {
        (path.as_os_str() != to.as_os_str()).then_some(Self {
            path,
            stamp,
            change: Change::Move { to },
            along: false,
        })
    }

    /// Copies the file at `path` to `to`, and leaves the original as it is.
    ///
    /// `None` when `to` equals `path`.
    #[must_use]
    pub fn copied(path: PathBuf, stamp: FileStamp, to: PathBuf) -> Option<Self> {
        (path.as_os_str() != to.as_os_str()).then_some(Self {
            path,
            stamp,
            change: Change::Copy { to },
            along: false,
        })
    }

    /// As [`copied`](Self::copied), for a file that a conversion takes as it is. As with
    /// [`converted`](Self::converted), a failure of it stops no other change.
    ///
    /// `None` when `to` equals `path`.
    #[must_use]
    pub fn copied_unchanged(path: PathBuf, stamp: FileStamp, to: PathBuf) -> Option<Self> {
        (path.as_os_str() != to.as_os_str()).then_some(Self {
            path,
            stamp,
            change: Change::CopyUnchanged { to },
            along: false,
        })
    }

    /// Makes a converted copy of the file at `path` at `to`, and leaves the original as it is.
    ///
    /// `None` when `to` equals `path`.
    #[must_use]
    pub fn converted(
        path: PathBuf,
        stamp: FileStamp,
        to: PathBuf,
        conversion: Conversion,
    ) -> Option<Self> {
        (path.as_os_str() != to.as_os_str()).then_some(Self {
            path,
            stamp,
            change: Change::Convert {
                to,
                conversion: Box::new(conversion),
            },
            along: false,
        })
    }

    /// Moves the file at `path` to the system's Trash.
    #[must_use]
    pub fn trashed(path: PathBuf, stamp: FileStamp) -> Self {
        Self {
            path,
            stamp,
            change: Change::Trash,
            along: false,
        }
    }

    /// Moves the folder at `path` to the system's Trash, as one item. `files` are all there is
    /// in it and below it, each with its stamp, but for what the Finder keeps: they must still
    /// be all there is, each as it was, when the folder moves.
    #[must_use]
    pub fn trashed_folder(
        path: PathBuf,
        stamp: FileStamp,
        files: impl IntoIterator<Item = (PathBuf, FileStamp)>,
    ) -> Self {
        Self {
            path,
            stamp,
            change: Change::TrashFolder {
                files: files.into_iter().collect(),
            },
            along: false,
        }
    }

    /// Gives the folder at `path` the name `to` has, which differs from it in case or Unicode
    /// form alone. `tracks` are the audio files in it and below it: all of them must still be
    /// all there are when the name changes, so that no other file gets another path.
    ///
    /// Where a folder around it changes too, `to` spells that one the new way, and `path` and
    /// `tracks` the old way. The change of the outer folder comes first, which path order gives.
    ///
    /// `None` unless `to` is `path` under another case or form.
    #[must_use]
    pub fn folder_name(
        path: PathBuf,
        stamp: FileStamp,
        to: PathBuf,
        tracks: impl IntoIterator<Item = PathBuf>,
    ) -> Option<Self> {
        let respelled = path.file_name() != to.file_name()
            && path.components().count() == to.components().count()
            && path
                .components()
                .zip(to.components())
                .all(|(one, other)| same_name(one.as_os_str(), other.as_os_str()));
        respelled.then(|| Self {
            path,
            stamp,
            change: Change::FolderName {
                to,
                tracks: tracks.into_iter().collect(),
            },
            along: false,
        })
    }

    /// As [`moved`](Self::moved), for a file nobody chose that goes along with its folder's
    /// tracks, such as a cover.
    #[must_use]
    pub fn moved_along(path: PathBuf, stamp: FileStamp, to: PathBuf) -> Option<Self> {
        Self::moved(path, stamp, to).map(|file| Self {
            along: true,
            ..file
        })
    }

    /// Whether nobody chose this file: it goes along with its folder's tracks, and stays when
    /// one of them does.
    #[must_use]
    pub fn is_along(&self) -> bool {
        self.along
    }

    /// The file to change.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file's stamp when the change was planned.
    #[must_use]
    pub fn stamp(&self) -> FileStamp {
        self.stamp
    }

    /// What to change.
    #[must_use]
    pub fn change(&self) -> &Change {
        &self.change
    }
}

/// Whether two names are one on a disk that ignores case and Unicode form.
fn same_name(one: &OsStr, other: &OsStr) -> bool {
    match (one.to_str(), other.to_str()) {
        (Some(one), Some(other)) => name_key(one) == name_key(other),
        _ => one == other,
    }
}

/// What a [`FileChange`] does to its file.
///
/// Deliberately not `#[non_exhaustive]`: a new kind of change must fail to compile wherever a
/// change set is checked, written or drawn, until that place handles it. Match it without a
/// wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Rewrites the file's tags.
    Tags(TagChange),
    /// Gives the file another path. Its contents stay as they are.
    Move {
        /// The absolute path the file is to have, name and all.
        to: PathBuf,
    },
    /// Puts a copy of the file at another path. The file itself stays as it is.
    Copy {
        /// The absolute path the copy is to have, name and all.
        to: PathBuf,
    },
    /// A [`Copy`](Self::Copy) that is part of a conversion: the file is lossy, or already in
    /// the profile's format, so encoding it would gain nothing. Unlike a `Copy`, one that fails
    /// does not stop the write.
    CopyUnchanged {
        /// The absolute path the copy is to have, name and all.
        to: PathBuf,
    },
    /// Makes a copy of the file in another format, by a program. The file itself stays as it
    /// is.
    Convert {
        /// The absolute path the copy is to have, name and all.
        to: PathBuf,
        /// What the copy is made from and by.
        conversion: Box<Conversion>,
    },
    /// Moves the file to the system's Trash, where it stays until the user empties it.
    Trash,
    /// Moves a whole folder to the system's Trash, as one item. Made by
    /// [`FileChange::trashed_folder`].
    TrashFolder {
        /// Every file in it and below it but what the Finder keeps, with its stamp.
        files: BTreeMap<PathBuf, FileStamp>,
    },
    /// Changes the case or Unicode form of a folder's name, on a disk that has one folder for
    /// both. Made by [`FileChange::folder_name`], and written before any [`Move`](Self::Move)
    /// of its set.
    FolderName {
        /// The absolute path the folder is to have.
        to: PathBuf,
        /// The audio files in it and below it, as they are named before any folder changes.
        tracks: Box<[PathBuf]>,
    },
}

/// A file's tags before and after a change, which always differ.
///
/// Only [`FileChange::tags`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagChange {
    before: Tags,
    after: Tags,
}

impl TagChange {
    /// The tags the change was planned from.
    #[must_use]
    pub fn before(&self) -> &Tags {
        &self.before
    }

    /// The tags the file is to have.
    #[must_use]
    pub fn after(&self) -> &Tags {
        &self.after
    }

    /// Each field whose values differ, in name order. Never empty.
    ///
    /// Values are compared as [`Tags`] compares them, so putting them in another order is a
    /// change.
    pub fn fields(&self) -> impl Iterator<Item = FieldChange<'_>> {
        let mut before = self.before.iter().peekable();
        let mut after = self.after.iter().peekable();
        iter::from_fn(move || {
            let name = match (before.peek(), after.peek()) {
                (Some(&(old, _)), Some(&(new, _))) => old.min(new),
                (Some(&(name, _)), None) | (None, Some(&(name, _))) => name,
                (None, None) => return None,
            };
            Some(FieldChange {
                name,
                before: before
                    .next_if(|&(next, _)| next == name)
                    .map_or(&[], |(_, values)| values),
                after: after
                    .next_if(|&(next, _)| next == name)
                    .map_or(&[], |(_, values)| values),
            })
        })
        .filter(|field| field.before != field.after)
    }
}

/// One field that a [`TagChange`] changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldChange<'a> {
    /// The field.
    pub name: &'a FieldName,
    /// Its values now. Empty when the field is added.
    pub before: &'a [Arc<str>],
    /// Its values after the change. Empty when the field is removed.
    pub after: &'a [Arc<str>],
}

/// How many of some changes are to files, and how many are to a folder, which is not a file:
/// a new name, or the move of a whole one to the Trash.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// The changes to files.
    pub files: usize,
    /// The folders changed.
    pub folders: usize,
}

/// What the moves of a [`ChangeSet`] mean for a folder they take files from.
///
/// Deliberately not `#[non_exhaustive]`, as [`Change`] is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderNote {
    /// The moves leave the folder empty, and it is removed. A `.DS_Store` counts as nothing.
    Emptied(PathBuf),
    /// The folder's other files, such as a cover, stay: not all its audio files move with their
    /// subfolders kept. A folder that is renamed, or is in one that is, has no such note, since
    /// those files go with the folder.
    OthersStay(PathBuf),
    /// The moves spell the folder another way, in case or Unicode form alone, but it keeps its
    /// name. Its files may still move within it.
    KeepsName(PathBuf, KeepReason),
}

/// Why a folder keeps its name.
///
/// Deliberately not `#[non_exhaustive]`, as [`Change`] is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepReason {
    /// An audio file in it or below it does not move, so it would get another path.
    NotAllMove,
    /// The tracks that are to be in it do not agree on the new name.
    Disagree,
    /// It is a library folder, or in none.
    NotInALibrary,
}

impl fmt::Display for KeepReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAllMove => "keeps its name: not every audio file in it moves",
            Self::Disagree => "keeps its name: its tracks do not agree on the new one",
            Self::NotInALibrary => "keeps its name: only folders inside a library folder change",
        })
    }
}

/// A file that would go along with a move, such as a cover, but cannot, and stays where it is;
/// or a folder that cannot be listed, for which its own files and those around it stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StayingFile {
    /// The file or folder.
    pub path: PathBuf,
    /// Why it stays.
    pub reason: StayReason,
}

/// Why a [`StayingFile`] stays. Its [`Display`](fmt::Display) form escapes its path.
///
/// Deliberately not `#[non_exhaustive]`, as [`Change`] is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StayReason {
    /// Its destination, this path, is taken by something that does not move out of the way.
    Taken(PathBuf),
    /// Another file of the same move would also go to this path.
    SharedDestination(PathBuf),
    /// It is a symlink.
    Symlink,
    /// It is read-only.
    ReadOnly,
    /// This folder, the one it is in or one it would go into, is read-only.
    ReadOnlyFolder(PathBuf),
    /// The system would not say what it is, for this reason, as in a folder that cannot be
    /// searched.
    Unreadable(io::ErrorKind),
}

impl fmt::Display for StayReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Clippy refuses `{:?}` on a path, but its `display()` would not escape it.
            Self::Taken(to) => {
                f.write_str("stays: there is already something at ")?;
                fmt::Debug::fmt(to, f)
            }
            Self::SharedDestination(to) => {
                f.write_str("stays: another file would also move to ")?;
                fmt::Debug::fmt(to, f)
            }
            Self::Symlink => f.write_str("stays: it is a link"),
            Self::ReadOnly => f.write_str("stays: it is read-only"),
            Self::ReadOnlyFolder(folder) => {
                f.write_str("stays: this folder is read-only: ")?;
                fmt::Debug::fmt(folder, f)
            }
            Self::Unreadable(error) => write!(f, "stays: it cannot be looked at: {error}"),
        }
    }
}

impl Change {
    /// Whether this is a change a conversion makes: a converted copy, or a copy taken
    /// unchanged. Either leaves the file as it is.
    #[must_use]
    pub const fn is_of_a_conversion(&self) -> bool {
        matches!(self, Self::Convert { .. } | Self::CopyUnchanged { .. })
    }
}

/// Planned changes, one per path, in path order, what stays behind, and what their moves mean
/// for folders.
///
/// Its [`Display`](fmt::Display) form lists each file's path and then its changed fields, or the
/// path it moves or is copied to, saying of a conversion's files whether each is converted or
/// copied unchanged, then each file that stays and why, and then each folder and
/// what happens to it, one line each, with every line ended. Paths, names and values come from
/// outside aeri, so they are escaped and can send no control character to a terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeSet {
    files: Box<[FileChange]>,
    staying: Box<[StayingFile]>,
    folders: Box<[FolderNote]>,
}

impl ChangeSet {
    /// Puts `changes` in path order.
    ///
    /// # Errors
    ///
    /// [`DuplicatePathError`] when two changes have the same path: the first such path in path
    /// order.
    pub fn new(changes: impl IntoIterator<Item = FileChange>) -> Result<Self, DuplicatePathError> {
        let mut changes: Box<[FileChange]> = changes.into_iter().collect();
        changes.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        if let Some([first, _]) = changes.array_windows().find(|[a, b]| a.path == b.path) {
            return Err(DuplicatePathError {
                path: first.path.clone(),
            });
        }
        Ok(Self {
            files: changes,
            staying: Box::default(),
            folders: Box::default(),
        })
    }

    /// This set with `staying` as the files that cannot go along with its moves.
    #[must_use]
    pub fn with_staying(mut self, staying: impl IntoIterator<Item = StayingFile>) -> Self {
        self.staying = staying.into_iter().collect();
        self
    }

    /// This set with `folders` as what its moves mean for folders.
    #[must_use]
    pub fn with_folders(mut self, folders: impl IntoIterator<Item = FolderNote>) -> Self {
        self.folders = folders.into_iter().collect();
        self
    }

    /// The change to each file, in path order.
    #[must_use]
    pub fn files(&self) -> &[FileChange] {
        &self.files
    }

    /// How many of the changes are to files, and how many to a folder.
    #[must_use]
    pub fn tally(&self) -> Tally {
        self.tally_of(self.files.iter().map(FileChange::path))
    }

    /// The [`tally`](Self::tally) of the changes at `paths`, such as those a write made or could
    /// not make.
    #[must_use]
    pub fn tally_of<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) -> Tally {
        let folders: BTreeSet<&Path> = self
            .files
            .iter()
            .filter(|file| match file.change {
                Change::FolderName { .. } | Change::TrashFolder { .. } => true,
                Change::Tags(_)
                | Change::Move { .. }
                | Change::Copy { .. }
                | Change::CopyUnchanged { .. }
                | Change::Convert { .. }
                | Change::Trash => false,
            })
            .map(FileChange::path)
            .collect();
        let mut tally = Tally::default();
        for path in paths {
            if folders.contains(path) {
                tally.folders += 1;
            } else {
                tally.files += 1;
            }
        }
        tally
    }

    /// The files that would go along with a move but cannot, and why.
    #[must_use]
    pub fn staying(&self) -> &[StayingFile] {
        &self.staying
    }

    /// What the moves mean for the folders they take files from.
    #[must_use]
    pub fn folders(&self) -> &[FolderNote] {
        &self.folders
    }

    /// The changes `keep` accepts, with the same staying files and folder notes. It does not know
    /// that some moves only make sense together, as those of one folder do: `Player::leave_out`
    /// does.
    #[must_use]
    pub fn filtered(&self, mut keep: impl FnMut(&FileChange) -> bool) -> Self {
        Self {
            files: self
                .files
                .iter()
                .filter(|file| keep(file))
                .cloned()
                .collect(),
            staying: self.staying.clone(),
            folders: self.folders.clone(),
        }
    }

    /// Whether this is a conversion: at least one change, and none but those a conversion makes.
    #[must_use]
    pub fn is_conversion(&self) -> bool {
        !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|file| file.change.is_of_a_conversion())
    }

    /// Whether no file is to be changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl fmt::Display for ChangeSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for file in &self.files {
            // Clippy refuses `{:?}` on a path, but its `display()` would not escape it.
            fmt::Debug::fmt(&file.path, f)?;
            f.write_str("\n")?;
            match &file.change {
                Change::Tags(tags) => {
                    for field in tags.fields() {
                        write!(f, "  {}: ", field.name.as_str().escape_debug())?;
                        write_values(f, field.before)?;
                        f.write_str(" → ")?;
                        write_values(f, field.after)?;
                        f.write_str("\n")?;
                    }
                }
                Change::Move { to } | Change::Copy { to } | Change::FolderName { to, .. } => {
                    f.write_str("  → ")?;
                    fmt::Debug::fmt(to, f)?;
                    f.write_str("\n")?;
                }
                Change::Trash => f.write_str("  → Trash\n")?,
                Change::TrashFolder { files } => {
                    f.write_str("  → Trash, with everything in it:\n")?;
                    for within in files.keys() {
                        f.write_str("    ")?;
                        fmt::Debug::fmt(within.strip_prefix(&file.path).unwrap_or(within), f)?;
                        f.write_str("\n")?;
                    }
                }
                Change::CopyUnchanged { to } => {
                    f.write_str("  → ")?;
                    fmt::Debug::fmt(to, f)?;
                    f.write_str(", copied unchanged\n")?;
                }
                Change::Convert { to, conversion } => {
                    f.write_str("  → ")?;
                    fmt::Debug::fmt(to, f)?;
                    writeln!(f, ", converted to {}", conversion.converter.codec().name())?;
                }
            }
        }
        for file in &self.staying {
            fmt::Debug::fmt(&file.path, f)?;
            writeln!(f, "\n  {}", file.reason)?;
        }
        for note in &self.folders {
            let (folder, what): (_, &dyn fmt::Display) = match note {
                FolderNote::Emptied(folder) => (folder, &"removed, left empty"),
                FolderNote::OthersStay(folder) => (folder, &"its other files stay"),
                FolderNote::KeepsName(folder, reason) => (folder, reason),
            };
            fmt::Debug::fmt(folder, f)?;
            writeln!(f, "\n  {what}")?;
        }
        Ok(())
    }
}

/// Quotes each value, which also keeps an absent field apart from the value `(none)`.
fn write_values(f: &mut fmt::Formatter<'_>, values: &[Arc<str>]) -> fmt::Result {
    let Some((first, rest)) = values.split_first() else {
        return f.write_str("(none)");
    };
    write!(f, "{first:?}")?;
    rest.iter().try_for_each(|value| write!(f, ", {value:?}"))
}

/// Two changes in one [`ChangeSet`] had the same path.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DuplicatePathError {
    /// The path with more than one change.
    pub path: PathBuf,
}

impl fmt::Display for DuplicatePathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("two changes for ")?;
        fmt::Debug::fmt(&self.path, f)?;
        f.write_str("; plan one change per file")
    }
}

impl Error for DuplicatePathError {}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;
    use std::time::{Duration, SystemTime};

    use proptest::prelude::*;

    use crate::convert::Converter;

    use super::*;

    const STAMP: FileStamp = FileStamp {
        size: 7,
        modified: SystemTime::UNIX_EPOCH,
    };

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|&(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
            .collect()
    }

    fn change(path: &str, before: &[(&str, &str)], after: &[(&str, &str)]) -> FileChange {
        FileChange::tags(PathBuf::from(path), STAMP, tags(before), tags(after))
            .expect("the tags differ")
    }

    #[test]
    fn a_conversion_is_a_set_of_nothing_but_converted_and_unchanged_copies() {
        let unchanged = |path: &str| {
            FileChange::copied_unchanged(path.into(), STAMP, "/out/a.mp3".into())
                .expect("another path")
        };
        let set = |files: Vec<FileChange>| ChangeSet::new(files).expect("each path once");

        assert!(set(vec![unchanged("/a.mp3")]).is_conversion());
        assert!(!set(vec![unchanged("/a.mp3"), retitle("/b.flac")]).is_conversion());
        assert!(!set(Vec::new()).is_conversion());
    }

    fn retitle(path: &str) -> FileChange {
        change(path, &[("TITLE", "a")], &[("TITLE", "b")])
    }

    fn tag_change(file: &FileChange) -> &TagChange {
        match file.change() {
            Change::Tags(tags) => tags,
            Change::Move { .. }
            | Change::Copy { .. }
            | Change::CopyUnchanged { .. }
            | Change::Convert { .. }
            | Change::FolderName { .. }
            | Change::Trash
            | Change::TrashFolder { .. } => {
                panic!("{file:?} moves")
            }
        }
    }

    fn strs(values: &[Arc<str>]) -> Vec<&str> {
        values.iter().map(|value| &**value).collect()
    }

    /// Each changed field as its name and both sides' values.
    fn fields(file: &FileChange) -> Vec<(&str, Vec<&str>, Vec<&str>)> {
        tag_change(file)
            .fields()
            .map(|field| (field.name.as_str(), strs(field.before), strs(field.after)))
            .collect()
    }

    #[test]
    fn equal_tags_make_no_change() {
        let same = tags(&[("TITLE", "a")]);

        let file = FileChange::tags(PathBuf::from("a.flac"), STAMP, same.clone(), same);

        assert_eq!(file, None);
    }

    #[test]
    fn a_copy_of_a_conversion_says_it_is_unchanged() {
        let onto_itself = FileChange::copied_unchanged("/m/a".into(), STAMP, "/m/a".into());
        let file = FileChange::copied_unchanged("/m/a".into(), STAMP, "/n/a".into())
            .expect("another path");

        let set = ChangeSet::new([file]).expect("one path");

        assert_eq!(onto_itself, None);
        assert_eq!(
            set.to_string(),
            "\"/m/a\"\n  → \"/n/a\", copied unchanged\n"
        );
    }

    #[test]
    fn a_folder_name_changes_in_case_or_unicode_form_alone() {
        for (from, to, changes) in [
            ("/m/nails", "/m/Nails", true),
            ("/m/Mo\u{308}l", "/m/M\u{f6}l", true),
            ("/m/nails/old", "/m/Nails/Old", true),
            ("/m/nails", "/m/nails", false),
            ("/m/nails", "/m/Nail", false),
            ("/m/nails", "/n/Nails", false),
            ("/m/nails/old", "/m/Nails/old", false),
            ("/m/a/nails", "/m/Nails", false),
        ] {
            let change = FileChange::folder_name(from.into(), STAMP, to.into(), ["/m/t".into()]);

            assert_eq!(change.is_some(), changes, "{from} {to}");
        }
    }

    #[test]
    fn a_folder_changes_its_name_below_one_that_is_not_text() {
        let path = |name: &[u8]| PathBuf::from(OsString::from_vec(name.to_vec()));

        let change = FileChange::folder_name(path(b"/\xff/a"), STAMP, path(b"/\xff/A"), []);

        assert!(change.is_some());
    }

    #[test]
    fn a_folders_rename_is_tallied_apart_from_the_files() {
        let folder = FileChange::folder_name("/m/a".into(), STAMP, "/m/A".into(), []);
        let moved = FileChange::moved("/m/b".into(), STAMP, "/m/c".into());
        let set = ChangeSet::new(folder.into_iter().chain(moved)).expect("each path once");

        assert_eq!(
            set.tally(),
            Tally {
                files: 1,
                folders: 1
            }
        );
        assert_eq!(
            set.tally_of([Path::new("/m/a")]),
            Tally {
                files: 0,
                folders: 1
            }
        );
    }

    #[test]
    fn a_folder_change_and_a_folder_that_keeps_its_name_are_shown() {
        let change =
            FileChange::folder_name("/m/a".into(), STAMP, "/m/A".into(), []).expect("another case");
        let set = ChangeSet::new([change]).expect("one change").with_folders([
            FolderNote::KeepsName("/m/b".into(), KeepReason::NotAllMove),
            FolderNote::KeepsName("/m/c".into(), KeepReason::Disagree),
            FolderNote::KeepsName("/m/d".into(), KeepReason::NotInALibrary),
        ]);

        assert_eq!(
            set.to_string(),
            "\"/m/a\"\n  → \"/m/A\"\n\
             \"/m/b\"\n  keeps its name: not every audio file in it moves\n\
             \"/m/c\"\n  keeps its name: its tracks do not agree on the new one\n\
             \"/m/d\"\n  keeps its name: only folders inside a library folder change\n"
        );
    }

    #[test]
    fn a_change_keeps_what_it_was_planned_from() {
        let stamp = FileStamp {
            size: 42,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(9),
        };
        let before = tags(&[("TITLE", "a")]);
        let after = tags(&[("TITLE", "b")]);

        let file = FileChange::tags(
            PathBuf::from("a.flac"),
            stamp,
            before.clone(),
            after.clone(),
        )
        .expect("the tags differ");

        assert_eq!(file.path(), Path::new("a.flac"));
        assert_eq!(file.stamp(), stamp);
        assert_eq!(tag_change(&file).before(), &before);
        assert_eq!(tag_change(&file).after(), &after);
    }

    #[test]
    fn reordered_values_are_a_change() {
        let file = change(
            "a.flac",
            &[("ARTIST", "A"), ("ARTIST", "B")],
            &[("ARTIST", "B"), ("ARTIST", "A")],
        );

        assert_eq!(fields(&file), [("ARTIST", vec!["A", "B"], vec!["B", "A"])]);
    }

    #[test]
    fn an_added_or_removed_field_is_empty_on_the_other_side() {
        let file = change(
            "a.flac",
            &[("COMMENT", "old"), ("TITLE", "t")],
            &[("MOOD", "new"), ("TITLE", "t")],
        );

        assert_eq!(
            fields(&file),
            [
                ("COMMENT", vec!["old"], vec![]),
                ("MOOD", vec![], vec!["new"]),
            ]
        );
    }

    #[test]
    fn two_changes_for_one_path_are_an_error_that_names_it() {
        let error = ChangeSet::new([retitle("/m/b"), retitle("/m/a"), retitle("/m/b")])
            .expect_err("one path twice");

        assert_eq!(error.path, Path::new("/m/b"));
        assert_eq!(
            error.to_string(),
            "two changes for \"/m/b\"; plan one change per file"
        );
    }

    #[test]
    fn the_first_repeated_path_in_path_order_is_the_one_reported() {
        let error = ChangeSet::new([
            retitle("z"),
            retitle("z"),
            retitle("a"),
            retitle("m"),
            retitle("m"),
        ])
        .expect_err("two paths twice");

        assert_eq!(error.path, Path::new("m"));
    }

    #[test]
    fn a_file_that_goes_along_is_a_move_nobody_chose() {
        let along = FileChange::moved_along("/m/c.jpg".into(), STAMP, "/n/c.jpg".into())
            .expect("another path");
        let chosen = FileChange::moved("/m/a".into(), STAMP, "/n/a".into()).expect("another path");

        assert_eq!(
            along.change(),
            &Change::Move {
                to: "/n/c.jpg".into()
            }
        );
        assert!(along.is_along());
        assert!(!chosen.is_along());
        assert!(!retitle("a").is_along());
    }

    #[test]
    fn what_happens_to_a_folder_is_kept_and_shown_after_the_files() {
        let file = FileChange::moved("/m/a".into(), STAMP, "/n/a".into()).expect("another path");
        let notes = [
            FolderNote::Emptied("/m/x\n".into()),
            FolderNote::OthersStay("/m".into()),
        ];
        let changes = ChangeSet::new([file])
            .expect("one file")
            .with_folders(notes.clone());

        assert_eq!(changes.folders(), notes);
        assert_eq!(changes.filtered(|_| false).folders(), notes);
        assert_eq!(
            changes.to_string(),
            "\"/m/a\"\n  → \"/n/a\"\n\"/m/x\\n\"\n  removed, left empty\n\"/m\"\n  its other files stay\n"
        );
    }

    #[test]
    fn what_stays_is_kept_and_shown_with_its_reason_before_the_folders() {
        let file = FileChange::moved("/m/a".into(), STAMP, "/n/a".into()).expect("another path");
        let staying = [
            ("/m/c\n", StayReason::Taken("/n/c\n".into())),
            ("/m/d", StayReason::SharedDestination("/n/d".into())),
            ("/m/e", StayReason::Symlink),
            ("/m/f", StayReason::ReadOnly),
            ("/m/g", StayReason::ReadOnlyFolder("/n\n".into())),
            (
                "/m/h",
                StayReason::Unreadable(io::ErrorKind::PermissionDenied),
            ),
        ]
        .map(|(path, reason)| StayingFile {
            path: path.into(),
            reason,
        });
        let changes = ChangeSet::new([file])
            .expect("one file")
            .with_staying(staying.clone())
            .with_folders([FolderNote::Emptied("/m/x".into())]);

        assert_eq!(changes.staying(), staying);
        assert_eq!(changes.filtered(|_| false).staying(), staying);
        assert_eq!(
            changes.to_string(),
            "\"/m/a\"\n  → \"/n/a\"\n\
             \"/m/c\\n\"\n  stays: there is already something at \"/n/c\\n\"\n\
             \"/m/d\"\n  stays: another file would also move to \"/n/d\"\n\
             \"/m/e\"\n  stays: it is a link\n\
             \"/m/f\"\n  stays: it is read-only\n\
             \"/m/g\"\n  stays: this folder is read-only: \"/n\\n\"\n\
             \"/m/h\"\n  stays: it cannot be looked at: permission denied\n\
             \"/m/x\"\n  removed, left empty\n"
        );
    }

    #[test]
    fn a_duplicate_path_message_escapes_the_path() {
        let error =
            ChangeSet::new([retitle("a\x1b\n"), retitle("a\x1b\n")]).expect_err("one path twice");

        assert_eq!(
            error.to_string(),
            "two changes for \"a\\u{1b}\\n\"; plan one change per file"
        );
    }

    #[test]
    fn files_are_ordered_by_path_components_not_by_bytes() {
        let set = ChangeSet::new([retitle("a-b"), retitle("a/b")]).expect("distinct paths");

        let paths: Vec<_> = set.files().iter().map(FileChange::path).collect();

        assert_eq!(paths, [Path::new("a/b"), Path::new("a-b")]);
        assert!(!set.is_empty());
    }

    #[test]
    fn a_filtered_set_holds_the_accepted_changes_in_path_order() {
        let set =
            ChangeSet::new([retitle("c"), retitle("a"), retitle("b")]).expect("distinct paths");

        let kept = set.filtered(|file| file.path() != Path::new("b"));

        let paths: Vec<_> = kept.files().iter().map(FileChange::path).collect();
        assert_eq!(paths, [Path::new("a"), Path::new("c")]);
    }

    #[test]
    fn an_empty_set_has_no_files_and_prints_nothing() {
        let set = ChangeSet::new([]).expect("no paths to repeat");

        assert!(set.is_empty());
        assert_eq!(set.files(), []);
        assert_eq!(set.to_string(), "");
        assert_eq!(set, ChangeSet::default());
    }

    #[test]
    fn a_set_prints_each_file_and_its_changed_fields() {
        let flac = change(
            "/music/a.flac",
            &[("ALBUM", "Abandon"), ("GENRE", "Metal"), ("TITLE", "t")],
            &[
                ("ALBUM", "Abandoned"),
                ("GENRE", "Metal"),
                ("GENRE", "Death Metal"),
                ("MOOD", "Bleak"),
                ("TITLE", "t"),
            ],
        );
        let mp3 = change("/music/b.mp3", &[("COMMENT", "(none)")], &[]);
        let set = ChangeSet::new([mp3, flac]).expect("distinct paths");

        assert_eq!(
            set.to_string(),
            concat!(
                "\"/music/a.flac\"\n",
                "  ALBUM: \"Abandon\" → \"Abandoned\"\n",
                "  GENRE: \"Metal\" → \"Metal\", \"Death Metal\"\n",
                "  MOOD: (none) → \"Bleak\"\n",
                "\"/music/b.mp3\"\n",
                "  COMMENT: \"(none)\" → (none)\n",
            )
        );
    }

    #[test]
    fn a_move_to_the_same_path_is_no_change() {
        let file = FileChange::moved("/m/a".into(), STAMP, "/m/a".into());

        assert_eq!(file, None);
    }

    #[test]
    fn a_move_of_case_or_spelling_alone_is_a_change() {
        for to in ["/m/A", "/m//a", "/m/./a"] {
            let file = FileChange::moved("/m/a".into(), STAMP, to.into()).expect("another path");

            assert_eq!(file.change(), &Change::Move { to: to.into() }, "{to}");
        }
    }

    #[test]
    fn a_copy_is_another_path_for_the_same_file_and_prints_like_a_move() {
        let copy = |to: &str| FileChange::copied("/m/a".into(), STAMP, to.into());
        assert_eq!(copy("/m/a"), None);
        let file = copy("/n/a").expect("another path");

        assert_eq!(file.change(), &Change::Copy { to: "/n/a".into() });
        assert!(!file.is_along());
        assert_eq!(
            ChangeSet::new([file]).expect("one path").to_string(),
            "\"/m/a\"\n  → \"/n/a\"\n"
        );
    }

    #[test]
    fn a_converted_copy_is_another_path_for_the_same_file() {
        let command = ["enc", "{in}", "{out}"].map(str::to_owned);
        let conversion = Conversion {
            tags: iter::empty::<(FieldName, Arc<str>)>().collect(),
            length: Duration::ZERO,
            sound: None,
            converter: Arc::new(Converter::new("mp3", &command).expect("a command")),
        };
        let converted =
            |to: &str| FileChange::converted("/m/a".into(), STAMP, to.into(), conversion.clone());
        assert_eq!(converted("/m/a"), None);
        let file = converted("/n/a").expect("another path");

        assert_eq!(
            ChangeSet::new([file]).expect("one path").to_string(),
            "\"/m/a\"\n  → \"/n/a\", converted to MP3\n"
        );
    }

    #[test]
    fn a_move_prints_the_old_path_and_the_new_one_escaped() {
        let file = FileChange::moved("/m/a.flac".into(), STAMP, "/m/\n\x1b.flac".into())
            .expect("another path");

        assert_eq!(
            ChangeSet::new([file]).expect("one path").to_string(),
            "\"/m/a.flac\"\n  → \"/m/\\n\\u{1b}.flac\"\n"
        );
    }

    #[test]
    fn hostile_text_is_printed_escaped() {
        let file = change(
            "/m/\n\x1b[2J.flac",
            &[("X\x1b\nY", "a\nb")],
            &[("X\x1b\nY", "\x1b[31m\u{9b}\u{202e}")],
        );
        let set = ChangeSet::new([file]).expect("one path");

        assert_eq!(
            set.to_string(),
            concat!(
                "\"/m/\\n\\u{1b}[2J.flac\"\n",
                "  X\\u{1b}\\nY: \"a\\nb\" → \"\\u{1b}[31m\\u{9b}\\u{202e}\"\n",
            )
        );
    }

    /// Tags over few names and values, so that two of them often share a field.
    fn any_tags() -> impl Strategy<Value = Tags> {
        let name = prop::sample::select(vec!["ALBUM", "ARTIST", "MOOD", "TITLE"]);
        prop::collection::vec((name, "[ab]{0,1}"), 0..8).prop_map(|pairs| {
            pairs
                .into_iter()
                .map(|(name, value)| (FieldName::from(name), Arc::<str>::from(value)))
                .collect()
        })
    }

    /// Text of any characters, with those a terminal acts on made common.
    fn any_text() -> impl Strategy<Value = String> {
        let hostile = prop::sample::select(vec!['\n', '\r', '\x1b', '\u{9b}', '\u{202e}', '"']);
        prop::collection::vec(prop_oneof![any::<char>(), hostile], 0..8).prop_map(String::from_iter)
    }

    proptest! {
        #[test]
        fn no_text_from_outside_can_control_a_terminal(
            path in prop::collection::vec(any::<u8>(), 0..8),
            name in any_text(),
            value in any_text(),
        ) {
            let field = (FieldName::from(name.as_str()), Arc::<str>::from(value));
            let once: Tags = iter::once(field.clone()).collect();
            let twice: Tags = [field.clone(), field].into_iter().collect();
            let path = PathBuf::from(OsString::from_vec(path));
            let file = FileChange::tags(path, STAMP, once, twice).expect("the tags differ");

            let printed = ChangeSet::new([file]).expect("one path").to_string();

            prop_assert_eq!(printed.matches('\n').count(), 2, "{:?}", printed);
            prop_assert!(
                printed
                    .chars()
                    .all(|c| c == '\n' || !(c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c))),
                "{:?}",
                printed
            );
        }

        #[test]
        fn fields_are_exactly_the_names_whose_values_differ(
            before in any_tags(),
            after in any_tags(),
        ) {
            let names: BTreeSet<&FieldName> =
                before.iter().chain(after.iter()).map(|(name, _)| name).collect();
            let expected: Vec<_> = names
                .into_iter()
                .map(|name| FieldChange {
                    name,
                    before: before.get(name.as_str()),
                    after: after.get(name.as_str()),
                })
                .filter(|field| field.before != field.after)
                .collect();

            let file = FileChange::tags(PathBuf::from("f"), STAMP, before.clone(), after.clone());

            prop_assert_eq!(file.is_none(), expected.is_empty());
            if let Some(file) = file {
                prop_assert_eq!(tag_change(&file).fields().collect::<Vec<_>>(), expected);
            }
        }

        #[test]
        fn files_are_sorted_by_path_and_each_kept_once(
            paths in prop::collection::btree_set("[a-c/.-]{0,5}", 0..8)
                .prop_map(|paths| paths.into_iter().map(PathBuf::from).collect::<BTreeSet<_>>())
                .prop_map(|paths| paths.into_iter().collect::<Vec<_>>())
                .prop_shuffle(),
        ) {
            let changes: BTreeMap<PathBuf, FileChange> = paths
                .iter()
                .map(|path| {
                    let before = tags(&[("TITLE", "a")]);
                    let after = tags(&[("TITLE", "b")]);
                    let file = FileChange::tags(path.clone(), STAMP, before, after)
                        .expect("the tags differ");
                    (path.clone(), file)
                })
                .collect();
            let shuffled = paths.iter().map(|path| changes[path].clone());

            let set = ChangeSet::new(shuffled).expect("distinct paths");

            prop_assert_eq!(set.files(), changes.into_values().collect::<Vec<_>>());
        }
    }
}
