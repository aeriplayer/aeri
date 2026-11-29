//! Measures a library of 100,000 tracks and a scan of 100,000 files (ADR 0038):
//!
//! ```sh
//! cargo run --release -p aeri-library --example measure -- <empty directory>
//! ```
//!
//! It writes a database of generated rows, loads it and reports the time and the memory the
//! snapshot holds, then copies one fixture 100,000 times into the directory and scans it twice.

#[path = "../measure/generate.rs"]
mod generate;

use std::error::Error;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use aeri_library::Library;

const TRACKS: u32 = 100_000;
const FILES_PER_DIRECTORY: u32 = 1_000;

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::args().nth(1).ok_or("give an empty directory")?);
    let mut out = std::io::stdout().lock();

    let database = root.join("rows.db");
    let started = Instant::now();
    generate::generate_database(&database, TRACKS)?;
    writeln!(
        out,
        "generated {TRACKS} tracks of rows in {:?}",
        started.elapsed()
    )?;

    let before = resident_kilobytes().unwrap_or(0);
    let started = Instant::now();
    let library = Library::open(
        &database,
        tokio::sync::mpsc::unbounded_channel::<aeri_library::LibraryEvent>().0,
    )?;
    let load = started.elapsed();
    let after = resident_kilobytes().unwrap_or(0);
    writeln!(
        out,
        "start-up load of {} tracks: {load:?}; resident {} MB -> {} MB (+{} MB)",
        library.snapshot().borrow().tracks().len(),
        before / 1024,
        after / 1024,
        after.saturating_sub(before) / 1024,
    )?;
    drop(library);

    let tree = root.join("tree");
    let started = Instant::now();
    copy_fixture(&tree, TRACKS)?;
    writeln!(
        out,
        "copied the fixture {TRACKS} times in {:?}",
        started.elapsed()
    )?;

    let scanned = Library::open(
        &root.join("scan.db"),
        tokio::sync::mpsc::unbounded_channel::<aeri_library::LibraryEvent>().0,
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    for pass in ["first scan", "second scan"] {
        let started = Instant::now();
        let report = runtime.block_on(scanned.scan(tree.clone()))?;
        writeln!(
            out,
            "{pass}: {:?}; {report:?}; resident {} MB",
            started.elapsed(),
            resident_kilobytes().unwrap_or(0) / 1024
        )?;
    }
    Ok(())
}

fn copy_fixture(tree: &Path, files: u32) -> Result<(), Box<dyn Error>> {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/id3v24-multi-artist.mp3");
    for index in 0..files {
        let directory = tree.join(format!("{:03}", index / FILES_PER_DIRECTORY));
        if index % FILES_PER_DIRECTORY == 0 {
            fs_err::create_dir_all(&directory)?;
        }
        fs_err::copy(&fixture, directory.join(format!("{index:06}.mp3")))?;
    }
    Ok(())
}

/// The resident set of this process, in kilobytes, as `ps` reports it on macOS and Linux.
fn resident_kilobytes() -> Option<u64> {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}
