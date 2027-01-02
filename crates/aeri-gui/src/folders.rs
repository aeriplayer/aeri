//! The library's folders as the window manages them: adding them through the system's dialog,
//! rescanning and removing them, and what is said of that.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_player::Snapshot;
use gpui_kit::{App, AppContext as _, Context, Entity, PathPromptOptions, SharedString};

use crate::actions::AddFolder;
use crate::commands::{Commands, LastError};
use crate::models::Models;
use crate::playlist_files::no_dialog;
use crate::preview::one_line;
use crate::startup::chain;

/// One library folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folder {
    pub(crate) path: PathBuf,
    /// The tracks in the library that are under it.
    pub(crate) tracks: usize,
    /// Whether its last scan found it not there.
    pub(crate) absent: bool,
}

/// The library folders, and what went otherwise than asked since the last thing asked of them.
pub(crate) struct Folders {
    commands: Commands,
    library: Entity<Arc<Snapshot>>,
    error: Entity<LastError>,
    rows: Arc<[Folder]>,
    said: Vec<String>,
}

/// Makes [`AddFolder`] ask for folders and add them, whichever window asks.
pub(crate) fn install(models: &Models, cx: &mut App) {
    let folders = models.folders.clone();
    cx.on_action(move |_: &AddFolder, cx| add(&folders, cx));
}

/// Asks for folders with the system's dialog, and adds them to the library.
pub(crate) fn add(folders: &Entity<Folders>, cx: &App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: true,
        prompt: Some("Add".into()),
    });
    let folders = folders.clone();
    cx.spawn(async move |cx| {
        let picked = match picked.await {
            Ok(Ok(Some(picked))) => Ok(picked),
            Ok(Err(failed)) => Err(no_dialog(&failed)),
            // Canceled, or closed with the app.
            Ok(Ok(None)) | Err(_) => return,
        };
        folders.update(cx, |folders, cx| folders.picked(picked, cx));
    })
    .detach();
}

impl Folders {
    pub(crate) fn new(
        commands: Commands,
        library: Entity<Arc<Snapshot>>,
        error: Entity<LastError>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&library, |this, library, cx| {
            let rows = rows(library.read(cx));
            if rows != this.rows {
                this.rows = rows;
                cx.notify();
            }
        })
        .detach();
        Self {
            rows: rows(library.read(cx)),
            commands,
            library,
            error,
            said: Vec::new(),
        }
    }

    /// The folders, in the order they were added.
    pub(crate) fn rows(&self) -> &Arc<[Folder]> {
        &self.rows
    }

    /// What to say of the last things asked, if anything.
    pub(crate) fn said(&self) -> Option<SharedString> {
        (!self.said.is_empty()).then(|| self.said.join("; ").into())
    }

    /// Rescans `folder`, one of the library's.
    pub(crate) fn rescan(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.forget_said(cx);
        self.scan(folder, cx);
    }

    /// Takes `folder` out of the library.
    pub(crate) fn remove(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.forget_said(cx);
        let answer = self.commands.remove_folder(folder, cx);
        cx.spawn(async move |this, cx| {
            if let Some(Err(error)) = answer.await {
                // Gone only with the app.
                drop(this.update(cx, |this, cx| this.say(chain(&error), cx)));
            }
        })
        .detach();
    }

    /// Scans each folder the dialog answered with, saying first which of them adds no folder,
    /// or says why there was no dialog.
    pub(crate) fn picked(&mut self, picked: Result<Vec<PathBuf>, String>, cx: &mut Context<Self>) {
        self.forget_said(cx);
        let picked = match picked {
            Ok(picked) => picked,
            Err(problem) => return self.say(problem, cx),
        };
        // Resolved as the library resolves them, away from the window: a disk can be slow.
        let resolved = cx.background_spawn(async move {
            picked
                .into_iter()
                .map(|directory| {
                    // One that cannot be resolved is for its scan to say why.
                    let resolved = fs_err::canonicalize(&directory).ok();
                    (directory, resolved)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let resolved = resolved.await;
            // Gone only with the app.
            drop(this.update(cx, |this, cx| {
                let library = Arc::clone(this.library.read(cx));
                for (directory, resolved) in resolved {
                    if let Some(folder) = resolved
                        .as_deref()
                        .and_then(|directory| holding(library.folders(), directory))
                    {
                        this.say(already_in(&directory, folder), cx);
                    }
                    this.scan(directory, cx);
                }
            }));
        })
        .detach();
    }

    fn scan(&self, directory: PathBuf, cx: &Context<Self>) {
        let answer = self.commands.scan(directory, cx);
        cx.spawn(async move |this, cx| {
            if let Some(Err(error)) = answer.await {
                drop(this.update(cx, |this, cx| this.say(chain(&error), cx)));
            }
        })
        .detach();
    }

    /// Says `problem` here, and where a command's error is said, which is seen with the
    /// settings window closed.
    fn say(&mut self, problem: String, cx: &mut Context<Self>) {
        self.said.push(problem);
        let said = self.said();
        self.error.update(cx, |error, cx| {
            *error = said;
            cx.notify();
        });
        cx.notify();
    }

    /// Takes back what was said, and from where a command's error is said if it still is.
    fn forget_said(&mut self, cx: &mut Context<Self>) {
        let Some(said) = self.said() else {
            return;
        };
        self.said.clear();
        self.error.update(cx, |error, cx| {
            if error.take_if(|held| *held == said).is_some() {
                cx.notify();
            }
        });
        cx.notify();
    }
}

/// Each folder of `library` with what is to be shown of it.
fn rows(library: &Snapshot) -> Arc<[Folder]> {
    let mut rows: Vec<Folder> = library
        .folders()
        .iter()
        .map(|path| Folder {
            path: path.clone(),
            tracks: 0,
            absent: library.is_absent(path),
        })
        .collect();
    // Folders never overlap, so a track is under one at most.
    for file in library
        .tracks()
        .iter()
        .filter_map(|track| track.source.file())
    {
        if let Some(row) = rows.iter_mut().find(|row| file.starts_with(&row.path)) {
            row.tracks += 1;
        }
    }
    rows.into()
}

/// The library folder that `directory` is inside, which one of `folders` itself is not.
fn holding<'a>(folders: &'a [PathBuf], directory: &Path) -> Option<&'a PathBuf> {
    folders
        .iter()
        .find(|folder| directory != *folder && directory.starts_with(folder))
}

fn already_in(directory: &Path, folder: &Path) -> String {
    one_line(&format!(
        "{} is inside the library folder {}, so it is rescanned and no folder is added",
        directory.display(),
        folder.display()
    ))
}
