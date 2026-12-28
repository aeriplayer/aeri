//! The log, for finding out afterwards what went wrong. `tests/logging.rs` compiles this file too.

use std::cell::Cell;
use std::io::{self, Write};
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread;

use aeri_core::{Printable, caught};
use file_rotate::compression::Compression;
use file_rotate::suffix::AppendCount;
use file_rotate::{ContentLimit, FileRotate};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::{SubscriberInitExt as _, TryInitError};

/// How many full files are kept beside the one being written.
const OLDER_FILES: usize = 3;

/// Where GPUI says which GPU it chose, at info level. Read from GPUI's source: an update of it
/// can move the lines, and no test here would notice.
const GPU_CHOICE: &str = "gpui_renderer_wgpu::wgpu_context";

/// Why there is no log.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LogError {
    #[error("cannot open the log")]
    Open(#[from] io::Error),
    #[error("cannot start logging")]
    Start(#[from] TryInitError),
}

/// Sends every warning and error, and every panic, to the log at `path` from now on. A file of it
/// holds `limit` bytes.
///
/// # Errors
///
/// When the log cannot be written, or something else is already logging for this process.
pub(crate) fn install(path: &Path, limit: usize) -> Result<(), LogError> {
    subscriber(LogFile::open(path, limit)?).try_init()?;
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |panic| {
        let thread = thread::current();
        tracing::error!("thread '{}' {panic}", thread.name().unwrap_or("<unnamed>"));
        previous(panic);
    }));
    Ok(())
}

fn subscriber(file: LogFile) -> impl tracing::Subscriber + Send + Sync {
    let wanted = Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target(GPU_CHOICE, LevelFilter::INFO)
        // lofty warns about each odd value it reads past, which the engine never hears of.
        .with_target("lofty", LevelFilter::OFF);
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(file))
        .with(wanted)
}

/// The log's files: the one being written and the full ones before it.
struct LogFile {
    path: PathBuf,
    limit: usize,
    // Written from whichever thread has something to say, which is rare.
    file: Mutex<FileRotate<AppendCount>>,
}

thread_local! {
    /// Whether this thread is in the middle of a line.
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

impl LogFile {
    fn open(path: &Path, limit: usize) -> io::Result<Self> {
        // `file-rotate` panics when it cannot make or read the directory, and says nothing when it
        // cannot open the file, so each is tried here first.
        if let Some(directory) = path.parent() {
            fs_err::create_dir_all(directory)?;
            fs_err::read_dir(directory)?;
        }
        fs_err::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        Ok(Self {
            path: path.to_owned(),
            limit,
            file: Mutex::new(rotating(path, limit)),
        })
    }

    fn append(&self, line: &[u8]) -> io::Result<()> {
        // `file-rotate` panics when an old file it knows of is gone. The panic hook then logs on
        // this thread, which holds the lock, so that line is dropped rather than waited for.
        if WRITING.replace(true) {
            return Ok(());
        }
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let written = caught(|| file.write_all(line)).or_else(|_| {
            // Looking at the directory again makes it forget what is gone.
            caught(|| {
                *file = rotating(&self.path, self.limit);
                file.write_all(line)
            })
        });
        drop(file);
        WRITING.set(false);
        written.unwrap_or_else(|reason| Err(io::Error::other(String::from(reason))))
    }
}

fn rotating(path: &Path, limit: usize) -> FileRotate<AppendCount> {
    FileRotate::new(
        path,
        AppendCount::new(OLDER_FILES),
        ContentLimit::Bytes(limit),
        Compression::None,
        None,
    )
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = Line<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        Line(self)
    }
}

/// One event on its way to the log.
struct Line<'a>(&'a LogFile);

impl Write for Line<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // An event comes in one piece, so but for the end of the line a control character is from
        // what is logged, such as a file name.
        let text = String::from_utf8_lossy(buf);
        let (line, end) = text
            .strip_suffix('\n')
            .map_or((&*text, ""), |line| (line, "\n"));
        self.0
            .append(format!("{}{end}", Printable(line)).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
