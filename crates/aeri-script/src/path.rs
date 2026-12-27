//! A format as the place of a track's file: folders and a name that every common disk takes.
//!
//! A `/` typed in the format separates folders. A `/` that comes from anything inside braces is
//! replaced, so a tag never makes a folder. Each folder and the file are then made safe to name:
//! in composed Unicode (NFC), with `_` for what a disk refuses, and cut to 255 bytes. The file
//! keeps its own extension.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use aeri_core::{Source, Track, nfc};

use crate::eval::eval;
use crate::format::Format;
use crate::render::shown;
use crate::tree::Node;
use crate::value::put;

/// The most bytes a folder or file name may have on the disks aeri writes to.
const MAX_NAME_BYTES: usize = 255;

/// Why a track has no path under a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EmptyName {
    /// A folder has no name.
    #[error("the format gives an empty folder name")]
    Folder,
    /// The file has no name.
    #[error("the format gives an empty file name")]
    File,
}

impl Format {
    /// The path this format gives the file of `track`, relative to a folder it never leaves.
    ///
    /// # Errors
    ///
    /// [`EmptyName`] when a folder or the file would have no name.
    pub fn render_path(&self, track: &Track) -> Result<PathBuf, EmptyName> {
        let (folders, file) = self.parts(track);
        let mut path = PathBuf::new();
        for folder in folders {
            path.push(name(&folder, None).ok_or(EmptyName::Folder)?);
        }
        path.push(name(&file, extension(track)).ok_or(EmptyName::File)?);
        Ok(path)
    }

    /// The last part of [`render_path`](Self::render_path), for a file that stays in its
    /// folder: the folders before it need no names.
    ///
    /// # Errors
    ///
    /// [`EmptyName::File`] when the file would have no name.
    pub fn render_file_name(&self, track: &Track) -> Result<OsString, EmptyName> {
        let (_, file) = self.parts(track);
        name(&file, extension(track)).ok_or(EmptyName::File)
    }

    /// The folders and the file as the format writes them, not yet safe to name.
    fn parts(&self, track: &Track) -> (Vec<String>, String) {
        let mut folders = Vec::new();
        let mut file = String::new();
        split(&self.nodes, track, &mut folders, &mut file);
        (folders, file)
    }
}

/// Renders `nodes` onto `last`, moving it into `folders` at each `/` of the format's own text.
fn split(nodes: &[Node], track: &Track, folders: &mut Vec<String>, last: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => {
                for (index, piece) in text.split('/').enumerate() {
                    if index > 0 {
                        folders.push(std::mem::take(last));
                    }
                    last.push_str(piece);
                }
            }
            Node::Expr(expr) => {
                if let Some(value) = eval(expr, track) {
                    let mut text = String::new();
                    put(&mut text, &value);
                    last.push_str(&text.replace('/', "_"));
                }
            }
            Node::Section(inside) => {
                if inside.iter().all(|node| shown(node, track)) {
                    split(inside, track, folders, last);
                }
            }
        }
    }
}

fn extension(track: &Track) -> Option<&OsStr> {
    let Source::File(path) = &track.source else {
        return None;
    };
    Path::extension(path).filter(|extension| !extension.is_empty())
}

/// `text`, followed by `extension`, as a name every common disk takes; `None` when nothing is
/// left to name it by. The extension stays as it is.
fn name(text: &str, extension: Option<&OsStr>) -> Option<OsString> {
    // Composed first: `<` and a combining mark after it are one other character.
    let mut name: String = nfc(text)
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            control if control.is_control() => '_',
            other => other,
        })
        .collect();
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    let taken = extension.map_or(0, |extension| extension.len() + 1);
    name.truncate(name.floor_char_boundary(MAX_NAME_BYTES.saturating_sub(taken)));
    let stem = name.find('.').unwrap_or(name.len());
    if is_reserved(name[..stem].trim_end_matches(' ')) {
        name.replace_range(..stem, "_");
    }
    // With an extension, the name ends with that.
    if extension.is_none() && name.ends_with(['.', ' ']) {
        name.pop();
        name.push('_');
    }
    if name.is_empty() {
        return None;
    }
    let mut name = OsString::from(name);
    if let Some(extension) = extension {
        name.push(".");
        name.push(extension);
    }
    Some(name)
}

/// Whether Windows keeps `stem` for a device, whatever follows its first dot.
fn is_reserved(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        device => device
            .strip_prefix("COM")
            .or_else(|| device.strip_prefix("LPT"))
            .is_some_and(|number| {
                let mut digits = number.chars();
                matches!(digits.next(), Some('0'..='9' | '¹' | '²' | '³'))
                    && digits.next().is_none()
            }),
    }
}

#[cfg(test)]
mod tests;
