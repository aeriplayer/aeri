//! `layouts/` beside the layout file: the layouts that are not in use, a whole file for each, by
//! its name. A layout's file is written as the layout is left and goes as it is taken into use,
//! so that a file there for the one in use is the user's own. A built-in layout that is as aeri
//! ships it gets none.
//!
//! All of this reads and writes the disk: it is the writer's, off the drawing thread.

use std::path::{Path, PathBuf};

use aeri_layout::{LayoutName, built_in};
use aeri_player::ConfigFile;

use crate::load::LoadError;
use crate::startup::chain;

/// The directory of the layouts.
const DIRECTORY: &str = "layouts";

/// The one of the `stored` names that names what `name` does: of files that differ in case
/// alone, the one spelled as asked.
fn chosen(name: &LayoutName, stored: Vec<LayoutName>) -> Option<LayoutName> {
    stored
        .into_iter()
        .filter(|stored| name.matches(stored.as_str()))
        .min_by_key(|stored| stored != name)
}

pub(super) struct Shelf {
    directory: PathBuf,
}

impl Shelf {
    /// The shelf beside the layout file at `layout`.
    pub(super) fn beside(layout: &Path) -> Self {
        Self {
            directory: layout.with_file_name(DIRECTORY),
        }
    }

    /// The names of the files here that can name a layout.
    pub(super) fn names(&self) -> Result<Vec<LayoutName>, String> {
        let stems = ConfigFile::names_in(&self.directory).map_err(|error| chain(&error))?;
        Ok(stems
            .iter()
            .filter_map(|stem| LayoutName::new(stem).ok())
            .collect())
    }

    /// Where the file of `name` is, or would be.
    fn path(&self, name: &LayoutName) -> PathBuf {
        self.directory.join(format!("{name}.toml"))
    }

    /// The file holding `name`, whatever the case its own name is in, if there is one.
    pub(super) fn stored(
        &self,
        name: &LayoutName,
    ) -> Result<Option<(LayoutName, PathBuf)>, String> {
        Ok(chosen(name, self.names()?).map(|stored| {
            let path = self.path(&stored);
            (stored, path)
        }))
    }

    /// Keeps `text` as what the layout `name` holds, checked by `check`. A built-in layout that
    /// is as aeri ships it is not written, so that a later aeri's still arrives; a symbolic link
    /// for one is the user's, and is kept up to date.
    pub(super) fn keep(
        &self,
        name: &LayoutName,
        text: &str,
        check: impl FnOnce(&str) -> Result<(), LoadError>,
    ) -> Result<(), String> {
        let path = self
            .stored(name)?
            .map_or_else(|| self.path(name), |(_, path)| path);
        if built_in(name).is_some_and(|built_in| built_in.text == text) && !path.is_symlink() {
            return Ok(());
        }
        ConfigFile::open(&path, text)
            .map_err(|error| chain(&error))?
            .replace(text, check)
            .map_err(|error| chain(&error))
    }

    /// Takes the file of `name` off the shelf, now that the layout file holds its `text`. One
    /// that holds something else stays, and so does a symbolic link, which the user made. A
    /// failure is only logged: what is left is a copy, which leaving the layout writes over.
    pub(super) fn take(&self, name: &LayoutName, text: &str) {
        let taken = self.stored(name).and_then(|stored| {
            let Some((_, path)) = stored else {
                return Ok(());
            };
            let file = ConfigFile::read(&path).map_err(|error| chain(&error))?;
            if file.text() != text || path.is_symlink() {
                return Ok(());
            }
            ConfigFile::delete(&path).map_err(|error| error.to_string())
        });
        if let Err(problem) = taken {
            tracing::warn!("the copy of the layout {name} stays: {problem}");
        }
    }

    /// Removes the file of `name`. A failure is only logged: what is left is a copy of a layout
    /// that is gone, which the menu goes on listing.
    pub(super) fn forget(&self, name: &LayoutName) {
        let removed = self.stored(name).and_then(|stored| match stored {
            Some((_, path)) => ConfigFile::delete(&path).map_err(|error| error.to_string()),
            None => Ok(()),
        });
        if let Err(problem) = removed {
            tracing::warn!("the copy of the layout {name} stays: {problem}");
        }
    }
}

#[cfg(test)]
mod tests {
    use aeri_layout::LayoutName;

    use super::chosen;

    // Of names, not files: macOS cannot hold two that differ in case alone.
    #[test]
    fn of_two_that_differ_in_case_alone_the_one_spelled_as_asked_is_chosen() {
        let named = |name| LayoutName::new(name).expect("a name");
        let stored = || vec![named("jazz"), named("Rock"), named("Jazz"), named("JAZZ")];

        assert_eq!(chosen(&named("Jazz"), stored()), Some(named("Jazz")));
        assert_eq!(chosen(&named("jaZZ"), stored()), Some(named("jazz")));
        assert_eq!(chosen(&named("Pop"), stored()), None);
    }
}
