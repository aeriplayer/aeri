//! Says which FLAC and MP3 files under a folder cannot be written, and why:
//!
//! ```sh
//! cargo run --release -p aeri-library --example strict -- <folder>
//! ```
//!
//! Each file is checked against its own tags, so a refusal is about the file alone. Nothing is
//! written.

use std::collections::BTreeMap;
use std::error::Error;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use aeri_core::FileStamp;
use aeri_library::{WritableTags, check, read_track};

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::args_os().nth(1).ok_or("give a folder")?);
    let mut files = Vec::new();
    collect(&root, &mut files)?;
    files.sort();
    let mut out = std::io::stdout().lock();

    // Files and refusals of each format.
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for path in &files {
        let format = path.extension().unwrap_or_default().to_ascii_lowercase();
        let count = counts.entry(format.to_string_lossy().into()).or_default();
        count.0 += 1;
        if let Err(error) = own_tags(path) {
            count.1 += 1;
            writeln!(out, "{}: {error}", path.display())?;
        }
    }
    for (format, (files, refused)) in counts {
        writeln!(out, "{format}: {refused} of {files} refused")?;
    }
    Ok(())
}

fn own_tags(path: &Path) -> Result<(), Box<dyn Error>> {
    let planned = FileStamp::of(&fs_err::metadata(path)?)?;
    let tags = WritableTags::try_from(&read_track(path)?.track.tags)?;
    check(path, planned, &tags)?;
    Ok(())
}

fn collect(folder: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs_err::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(&path, files)?;
        } else if path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("flac") || extension.eq_ignore_ascii_case("mp3")
        }) {
            files.push(path);
        }
    }
    Ok(())
}
