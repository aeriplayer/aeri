//! The system's Trash: the one place that moves a path there.
//!
//! On macOS that is the system's own call, `trashItemAtURL`. On a disk with no Trash it fails
//! and leaves the file where it is, and the system cannot say so before it is asked. Linux is
//! not supported yet.

use std::io;
use std::path::Path;

/// Where a trashed path goes.
#[derive(Debug, Clone)]
pub(crate) enum Trash {
    /// The system's Trash.
    System,
    /// A folder that stands in for it, so that a test leaves the tester's own Trash alone. It
    /// is made as needed, and takes no second file of one name.
    #[cfg(any(test, feature = "test-util"))]
    Folder(std::path::PathBuf),
}

impl Trash {
    /// The system's Trash. With the `test-util` feature, the folder `AERI_TEST_TRASH` names
    /// takes its place, for tests that run the `aeri` binary.
    pub(crate) fn system() -> Self {
        #[cfg(feature = "test-util")]
        if let Some(folder) = std::env::var_os("AERI_TEST_TRASH") {
            return Self::Folder(folder.into());
        }
        Self::System
    }

    /// Whether anything can be moved there at all.
    pub(crate) fn supported(&self) -> bool {
        match self {
            Self::System => cfg!(target_os = "macos"),
            #[cfg(any(test, feature = "test-util"))]
            Self::Folder(_) => true,
        }
    }

    /// Moves what is at `path` there. On an error it is still at `path`.
    pub(crate) fn put(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::System => system(path),
            #[cfg(any(test, feature = "test-util"))]
            Self::Folder(folder) => into(folder, path),
        }
    }
}

/// One function for every system, so that the test of it covers whichever is compiled.
fn system(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSFileManager, NSURL};

        let url = NSURL::from_file_path(path).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "the system takes no such path")
        })?;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(any(test, feature = "test-util"))]
fn into(folder: &Path, path: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    fs_err::create_dir_all(folder)?;
    renameat_with(CWD, path, CWD, folder.join(name), RenameFlags::NOREPLACE)?;
    Ok(())
}
