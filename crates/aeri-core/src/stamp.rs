//! What a file looked like when it was read.

use std::fs::Metadata;
use std::io;
use std::time::SystemTime;

/// A file's size and modification time.
///
/// A change to a file is planned against the stamp of what was read, so a file that was edited
/// since is noticed rather than overwritten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// The length in bytes.
    pub size: u64,
    /// When the contents were last modified.
    pub modified: SystemTime,
}

impl FileStamp {
    /// The stamp in `metadata`.
    ///
    /// # Errors
    ///
    /// When the platform or filesystem keeps no modification time.
    pub fn of(metadata: &Metadata) -> io::Result<Self> {
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn a_stamp_holds_the_size_and_modification_time_of_a_file() {
        let metadata = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.toml")
            .metadata()
            .expect("the manifest exists");

        let stamp = FileStamp::of(&metadata).expect("this filesystem keeps a modification time");

        assert_eq!(stamp.size, include_bytes!("../Cargo.toml").len() as u64);
        assert_eq!(stamp.modified, metadata.modified().expect("as above"));
    }
}
