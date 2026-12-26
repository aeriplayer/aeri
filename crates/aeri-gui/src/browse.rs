//! What the library tree, the filter panels and the search box choose together, and the tracks
//! that are. It is held in memory and not stored.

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

/// Who chose a part: the tree, a filter panel (by its view) or the search box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Tree,
    Filter(EntityId),
    Search,
}

pub(crate) struct Browse {
    library: Entity<Arc<Snapshot>>,
    viewed: Entity<Viewed>,
    order: Option<Query>,
    parts: Vec<(Part, Query)>,
    chosen: Option<(u64, Arc<[Arc<Track>]>)>,
    /// How many times a part has chosen. `chosen` holds it too, so that the tracks of a new
    /// choice are told apart from the same choice found again in a changed library.
    choices: u64,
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
            running: None,
        }
    }

    /// The tracks chosen, or `None` when nothing is.
    pub(crate) fn chosen(&self) -> Option<&Arc<[Arc<Track>]>> {
        self.chosen.as_ref().map(|(_, tracks)| tracks)
    }

    /// Which choice the chosen tracks answer: it changes when a part chooses, and not when the
    /// library does.
    pub(crate) fn choice(&self) -> Option<u64> {
        self.chosen.as_ref().map(|(choice, _)| *choice)
    }

    /// What every part but `except` chooses together: the scope a filter panel counts in.
    pub(crate) fn scope_without(&self, except: Part) -> Option<Query> {
        combine(
            self.parts
                .iter()
                .filter(|(part, _)| *part != except)
                .map(|(_, query)| Some(query.clone())),
        )
    }

    /// The tracks that would be chosen if `part` chose `query`, found on the background
    /// executor. Nothing is chosen for it. `None` when nothing would be.
    pub(crate) fn tracks_if(
        &self,
        part: Part,
        query: Option<Query>,
        cx: &App,
    ) -> Option<Task<Arc<[Arc<Track>]>>> {
        self.find(combine([self.scope_without(part), query]), cx)
    }

    /// The tracks `query` matches, in the order they are chosen in.
    fn find(&self, query: Option<Query>, cx: &App) -> Option<Task<Arc<[Arc<Track>]>>> {
        let query = query?;
        let query = match &self.order {
            Some(order) => query.and(order.clone()),
            None => query,
        };
        let library = Arc::clone(self.library.read(cx));
        Some(cx.background_spawn(async move { search(&query, library.tracks()).into() }))
    }

    /// Makes `query` what `part` chooses, or nothing when it is `None`.
    pub(crate) fn set(&mut self, part: Part, query: Option<Query>, cx: &mut Context<Self>) {
        self.parts.retain(|(held, _)| *held != part);
        if let Some(query) = query {
            self.parts.push((part, query));
        }
        self.choices += 1;
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = combine(self.parts.iter().map(|(_, query)| Some(query.clone())));
        let Some(found) = self.find(query, cx) else {
            self.running = None;
            self.chosen = None;
            self.viewed.update(cx, |viewed, _| {
                if *viewed == Viewed::Selection {
                    *viewed = Viewed::default();
                }
            });
            cx.notify();
            return;
        };
        let choice = self.choices;
        self.running = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                // A new choice is shown; a changed library leaves the view where it is.
                if this.choice() != Some(choice) {
                    this.viewed
                        .update(cx, |viewed, _| *viewed = Viewed::Selection);
                }
                this.chosen = Some((choice, found));
                cx.notify();
            })
            .ok();
        }));
    }
}

#[cfg(test)]
mod tests;
