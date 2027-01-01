//! What the library tree, the filter panels, the search box and the health tab choose together,
//! and the tracks that are. It is held in memory and not stored.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::combine;
use aeri_player::Snapshot;
use aeri_script::{Fallbacks, ParseError, Query, search};
use gpui_kit::{App, AppContext as _, Context, Entity, EntityId, Task};

use crate::models::Viewed;

/// How the chosen tracks are ordered: by artist, album, disc and track, as an album is heard.
const ORDER: &str = "sort:albumartist sort:album sort:discnumber sort:tracknumber";

/// The query that keeps what searching for `typed` shows: `typed` itself when it has a `sort:`,
/// else with the order of what is shown added. What the tree and the filters choose is left out.
///
/// # Errors
///
/// [`ParseError`] when `typed` is not a query.
pub(crate) fn saved_query(typed: &str, fallbacks: &Fallbacks) -> Result<Query, ParseError> {
    let query = Query::parse(typed, fallbacks)?;
    if query.is_sorted() {
        Ok(query)
    } else {
        Query::parse(&format!("{typed} {ORDER}"), fallbacks)
    }
}

/// Files that a part chooses by name.
pub(crate) type Files = Arc<BTreeSet<PathBuf>>;

/// What one part chooses.
enum Choice {
    Query(Query),
    Files(Files),
}

/// What some of the parts choose together: the tracks in all of their `files` that match
/// `query`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) query: Option<Query>,
    files: Vec<Files>,
}

impl Scope {
    /// The tracks of `all` that are among every chosen set of files.
    pub(crate) fn of<'a>(&self, all: &'a [Arc<Track>]) -> Cow<'a, [Arc<Track>]> {
        if self.files.is_empty() {
            return Cow::Borrowed(all);
        }
        let chosen = |track: &&Arc<Track>| {
            let path = track.source.file();
            path.is_some_and(|path| self.files.iter().all(|files| files.contains(path)))
        };
        Cow::Owned(all.iter().filter(chosen).cloned().collect())
    }
}

/// Who chose a part, and the view it chose from. Every tree shares one part and so does every
/// search box, while each filter panel and health tab has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Tree(EntityId),
    Filter(EntityId),
    Search(EntityId),
    Health(EntityId),
}

impl Part {
    /// The view that chose.
    const fn by(self) -> EntityId {
        match self {
            Self::Tree(view) | Self::Filter(view) | Self::Search(view) | Self::Health(view) => view,
        }
    }

    /// Whether the two choose the same part, so that one takes the other's place.
    fn is_same_part(self, other: Self) -> bool {
        match (self, other) {
            (Self::Tree(_), Self::Tree(_)) | (Self::Search(_), Self::Search(_)) => true,
            _ => self == other,
        }
    }
}

/// The tracks chosen, and what they were chosen by and from.
struct Chosen {
    /// The count of choices when they were found.
    choice: u64,
    tracks: Arc<[Arc<Track>]>,
    /// The library they were found in, which has their ids.
    library: Arc<Snapshot>,
}

pub(crate) struct Browse {
    library: Entity<Arc<Snapshot>>,
    viewed: Entity<Viewed>,
    order: Option<Query>,
    parts: Vec<(Part, Choice)>,
    chosen: Option<Chosen>,
    /// How many times a part has chosen. `chosen` holds it too, so that the tracks of a new
    /// choice are told apart from the same choice found again in a changed library.
    choices: u64,
    /// The view when a part last chose. The new choice is shown only if the view is still there
    /// when its tracks are found; `None` once the user has asked for what is on screen.
    asked_from: Option<Viewed>,
    /// The search that is running; replacing it cancels the one before, so the newest answer
    /// wins.
    running: Option<Task<()>>,
}

impl Browse {
    pub(crate) fn new(
        library: Entity<Arc<Snapshot>>,
        viewed: Entity<Viewed>,
        fallbacks: &Fallbacks,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&library, |this, _, cx| this.refresh(cx))
            .detach();
        Self {
            library,
            viewed,
            order: Query::parse(ORDER, fallbacks).ok(),
            parts: Vec::new(),
            chosen: None,
            choices: 0,
            asked_from: None,
            running: None,
        }
    }

    /// The tracks chosen, or `None` when nothing is.
    pub(crate) fn chosen(&self) -> Option<&Arc<[Arc<Track>]>> {
        self.chosen.as_ref().map(|chosen| &chosen.tracks)
    }

    /// The library the chosen tracks were found in, which has their ids.
    pub(crate) fn chosen_in(&self) -> Option<&Arc<Snapshot>> {
        self.chosen.as_ref().map(|chosen| &chosen.library)
    }

    /// Which choice the chosen tracks answer: it changes when a part chooses, and not when the
    /// library does.
    pub(crate) fn choice(&self) -> Option<u64> {
        self.chosen.as_ref().map(|chosen| chosen.choice)
    }

    /// What every part but `except` chooses together: the scope a filter panel counts in.
    pub(crate) fn scope_without(&self, except: Part) -> Scope {
        self.scope(Some(except))
    }

    fn scope(&self, except: Option<Part>) -> Scope {
        let others = || {
            self.parts
                .iter()
                .filter(move |(part, _)| !except.is_some_and(|except| part.is_same_part(except)))
        };
        Scope {
            query: combine(others().map(|(_, choice)| match choice {
                Choice::Query(query) => Some(query.clone()),
                Choice::Files(_) => None,
            })),
            files: others()
                .filter_map(|(_, choice)| match choice {
                    Choice::Query(_) => None,
                    Choice::Files(files) => Some(Arc::clone(files)),
                })
                .collect(),
        }
    }

    /// The tracks that `part` choosing `query` would leave, found on the background executor:
    /// the whole library when neither it nor any other part narrows anything. Nothing is chosen
    /// for it.
    pub(crate) fn tracks_if(
        &self,
        part: Part,
        query: Option<Query>,
        cx: &App,
    ) -> Task<Arc<[Arc<Track>]>> {
        let mut scope = self.scope_without(part);
        scope.query = combine([scope.query, query]);
        self.find(scope, cx)
    }

    /// The tracks in `scope`, in the order they are chosen in.
    fn find(&self, scope: Scope, cx: &App) -> Task<Arc<[Arc<Track>]>> {
        let query = combine([scope.query.clone(), self.order.clone()]);
        let library = Arc::clone(self.library.read(cx));
        cx.background_spawn(async move {
            let tracks = scope.of(library.tracks());
            match query {
                Some(query) => search(&query, &tracks).into(),
                None => tracks.into(),
            }
        })
    }

    /// Keeps the view on screen when the running search ends. For a click on the playlist
    /// already shown, which leaves the view as it was.
    pub(crate) fn keep_view(&mut self) {
        self.asked_from = None;
    }

    /// Makes `query` what `part` chooses, or nothing when it is `None`.
    pub(crate) fn set(&mut self, part: Part, query: Option<Query>, cx: &mut Context<Self>) {
        self.replace(part, query.map(Choice::Query), cx);
    }

    /// Makes `files` what `part` chooses, or nothing when it is `None`.
    pub(crate) fn choose_files(
        &mut self,
        part: Part,
        files: Option<Files>,
        cx: &mut Context<Self>,
    ) {
        self.replace(part, files.map(Choice::Files), cx);
    }

    /// Takes back what the views `gone` chose, and nothing that another chose. The view on
    /// screen stays, except that a selection with nothing left to choose it gives way to the
    /// playlist.
    pub(crate) fn forget(&mut self, gone: &[EntityId], cx: &mut Context<Self>) {
        let held = self.parts.len();
        self.parts.retain(|(part, _)| !gone.contains(&part.by()));
        if self.parts.len() != held {
            self.choices += 1;
            self.asked_from = None;
            self.refresh(cx);
        }
    }

    fn replace(&mut self, part: Part, choice: Option<Choice>, cx: &mut Context<Self>) {
        self.parts.retain(|(held, _)| !held.is_same_part(part));
        if let Some(choice) = choice {
            self.parts.push((part, choice));
        }
        self.choices += 1;
        self.asked_from = Some(*self.viewed.read(cx));
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let scope = self.scope(None);
        if scope.query.is_none() && scope.files.is_empty() {
            self.running = None;
            self.chosen = None;
            self.viewed.update(cx, |viewed, _| {
                if *viewed == Viewed::Selection {
                    *viewed = Viewed::default();
                }
            });
            cx.notify();
            return;
        }
        let library = Arc::clone(self.library.read(cx));
        let found = self.find(scope, cx);
        let choice = self.choices;
        self.running = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                // A new choice is shown unless another view was opened meanwhile; a changed
                // library leaves the view where it is.
                if this.choice() != Some(choice) && this.asked_from == Some(*this.viewed.read(cx)) {
                    this.viewed
                        .update(cx, |viewed, _| *viewed = Viewed::Selection);
                }
                this.chosen = Some(Chosen {
                    choice,
                    tracks: found,
                    library,
                });
                cx.notify();
            })
            .ok();
        }));
    }
}

#[cfg(test)]
mod tests;
