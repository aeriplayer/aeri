//! How a test acts at a known point of a scan or a check of the files.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Watch = Arc<dyn Fn(&Path) + Send + Sync>;

/// What to run before each read of a file under a folder.
static WATCHES: Mutex<Vec<(PathBuf, Watch)>> = Mutex::new(Vec::new());

fn watches() -> MutexGuard<'static, Vec<(PathBuf, Watch)>> {
    WATCHES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `watch` as each file under `folder` is about to be read, with its path, on the thread
/// reading it.
pub fn on_read_under(folder: &Path, watch: impl Fn(&Path) + Send + Sync + 'static) {
    watches().push((folder.to_owned(), Arc::new(watch)));
}

/// Called by the reader as it starts on `path`.
pub(crate) fn before_read(path: &Path) {
    // The lock is released before a watch runs.
    let watching: Vec<Watch> = watches()
        .iter()
        .filter(|(folder, _)| path.starts_with(folder))
        .map(|(_, watch)| Arc::clone(watch))
        .collect();
    for watch in watching {
        watch(path);
    }
}
