//! What a layout is called, and the layouts aeri ships.

use std::fmt;

use crate::DEFAULT_LAYOUT;

/// How long a name may be, in bytes: with `.toml`, and what a temporary file beside it adds, it
/// stays within the 255 bytes a file name may have.
const MAX_BYTES: usize = 200;

/// A layout's name, which is also the name of its file in `layouts/`, without `.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutName(String);

/// Why a text cannot name a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LayoutNameError {
    /// Nothing but space.
    #[error("a layout needs a name")]
    Empty,
    /// Space around the name, which no menu would show.
    #[error("a layout's name does not start or end with a space")]
    Padded,
    /// A hidden file, or `.` or `..`.
    #[error("a layout's name does not start with a dot")]
    Dot,
    /// A path separator, or a control character.
    #[error("a layout's name has no `/` and no control characters")]
    Character,
    /// Too long for a file name.
    #[error("a layout's name is at most {MAX_BYTES} bytes")]
    Long,
}

impl LayoutName {
    /// `name` as a layout's name.
    ///
    /// # Errors
    ///
    /// [`LayoutNameError`], saying what about it cannot be a file name.
    pub fn new(name: &str) -> Result<Self, LayoutNameError> {
        if name.trim().is_empty() {
            Err(LayoutNameError::Empty)
        } else if name.trim() != name {
            Err(LayoutNameError::Padded)
        } else if name.starts_with('.') {
            Err(LayoutNameError::Dot)
        } else if name.contains(|character: char| character == '/' || character.is_control()) {
            Err(LayoutNameError::Character)
        } else if name.len() > MAX_BYTES {
            Err(LayoutNameError::Long)
        } else {
            Ok(Self(name.to_owned()))
        }
    }

    /// The name's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `other` names the same layout: names differ in more than their case, as two files
    /// on macOS must.
    #[must_use]
    pub fn matches(&self, other: &str) -> bool {
        self.0.to_lowercase() == other.to_lowercase()
    }
}

/// What a layout file with no `name` is called.
impl Default for LayoutName {
    fn default() -> Self {
        Self("My layout".to_owned())
    }
}

impl fmt::Display for LayoutName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A layout aeri ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltIn {
    /// What it is called.
    pub name: &'static str,
    /// Its file, whole.
    pub text: &'static str,
}

/// The layouts aeri ships, in the order the menu lists them.
pub const BUILT_IN: [BuiltIn; 3] = [
    BuiltIn {
        name: "Default",
        text: DEFAULT_LAYOUT,
    },
    BuiltIn {
        name: "Columns",
        text: include_str!("columns-layout.toml"),
    },
    BuiltIn {
        name: "Compact",
        text: include_str!("compact-layout.toml"),
    },
];

/// The layout aeri ships under `name`.
#[must_use]
pub fn built_in(name: &LayoutName) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|built_in| name.matches(built_in.name))
}

/// Every layout there is, each once: the built-in ones, then by name those that `stored` files
/// hold and the `current` one.
#[must_use]
pub fn listed(stored: &[LayoutName], current: &LayoutName) -> Vec<LayoutName> {
    let mut own: Vec<&LayoutName> = stored.iter().chain([current]).collect();
    own.sort_by_cached_key(|name| (name.0.to_lowercase(), name.0.clone()));
    let mut names: Vec<LayoutName> = BUILT_IN
        .iter()
        .map(|built_in| LayoutName(built_in.name.to_owned()))
        .collect();
    for name in own {
        if !names.iter().any(|listed| listed.matches(&name.0)) {
            names.push(name.clone());
        }
    }
    names
}

#[cfg(test)]
mod tests;
