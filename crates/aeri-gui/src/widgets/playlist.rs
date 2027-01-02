//! `playlist`: the playlist on screen, as rows of columns under group headers. Files dropped
//! on an ordinary playlist are added where they land. Rows can be dragged onto a playlist's tab,
//! and an ordinary playlist's also among themselves, which moves them, as its keys do.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::{Drop, Row, Selection, row_of, rows, ungrouped};
use aeri_player::{EntryId, Item, PlayerState, PlaylistId, Position, Snapshot, TrackId};
use aeri_script::{Direction, Fallbacks, Format, SortKey};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, ExternalPaths, FontWeight, InteractiveElement,
    IntoElement, ParentElement as _, Render, Role, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div,
    uniform_list,
};
use serde::Deserialize;

use super::add_folder;
use super::add_to::{self, AddTracks, Destination, DraggedTracks, Rearranged, SELECTION_NAME};
use super::list::{self, Drawing, ListState, ListView, RowMenu};
use super::track_rows::{self, Column, ColumnFile, Listed, TrackRows, drag_label, script};
use crate::actions::{
    Activate, AddToQueue, MoveSelectedDown, MoveSelectedUp, MoveToTrash, PlayNext, RemoveSelected,
};
use crate::browse::Browse;
use crate::commands::{Command, Commands};
use crate::file_drop::{self, Onto};
use crate::models::{Models, Viewed, shown_playlist};
use crate::preview;
use crate::startup::chain;
use crate::tokens;
use crate::widget::{self, Field, Kind, SettingsError, Widget};

mod columns;

pub(crate) use columns::bindings as column_bindings;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    group: Option<String>,
    columns: Vec<ColumnFile>,
}

/// What the playlist view reads from its settings.
pub(crate) struct Settings {
    group: Option<Format>,
    columns: Vec<Column>,
}

/// One entry's row: where it is in the list, which entry it shows, and whether it is playing.
#[derive(Clone, Copy)]
struct Place {
    index: usize,
    at: usize,
    marked: bool,
}

/// What the rows are of: a playlist, or the tracks the library browser chose.
#[derive(Clone)]
enum Source {
    Playlist(Arc<aeri_player::Playlist>),
    Selection(Arc<[Arc<Track>]>),
}

impl Source {
    fn len(&self) -> usize {
        match self {
            Self::Playlist(playlist) => playlist.len(),
            Self::Selection(tracks) => tracks.len(),
        }
    }

    fn track(&self, at: usize) -> Option<&Arc<Track>> {
        match self {
            Self::Playlist(playlist) => playlist.entries().get(at).map(|entry| &entry.track),
            Self::Selection(tracks) => tracks.get(at),
        }
    }

    fn playlist(&self) -> Option<&Arc<aeri_player::Playlist>> {
        match self {
            Self::Playlist(playlist) => Some(playlist),
            Self::Selection(_) => None,
        }
    }

    /// Whether the entries can be moved, sorted and removed: only a playlist that is not filled
    /// by a query.
    fn is_editable(&self) -> bool {
        self.playlist()
            .is_some_and(|playlist| !playlist.is_autoplaylist())
    }

    /// Where files dropped before the row's entry at `at` go, the length for the end; `None`
    /// when they cannot be added here.
    fn files_onto(&self, at: usize) -> Option<Onto> {
        let playlist = self.playlist().filter(|_| self.is_editable())?;
        Some(Onto::Playlist {
            playlist: playlist.id(),
            before: playlist.entries().get(at).map(|entry| entry.id),
        })
    }

    fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Playlist(a), Self::Playlist(b)) => Arc::ptr_eq(a, b),
            (Self::Selection(a), Self::Selection(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// Whether `now` is what `was` already is: the same playlist or selection, or still nothing.
fn unchanged(was: Option<&Source>, now: Option<&Source>) -> bool {
    match (was, now) {
        (Some(was), Some(now)) => was.same_as(now),
        (None, None) => true,
        _ => false,
    }
}

struct Shown {
    source: Source,
    rows: Vec<Row>,
}

impl Shown {
    fn playlist(&self) -> Option<&Arc<aeri_player::Playlist>> {
        self.source.playlist()
    }
}

pub(crate) struct PlaylistView {
    settings: Settings,
    session: Entity<PlayerState>,
    viewed: Entity<Viewed>,
    browse: Entity<Browse>,
    commands: Commands,
    models: Models,
    list: ListState,
    scroll: UniformListScrollHandle,
    shown: Option<Shown>,
    /// The browser's choice the selection of the library's tracks was last shown for.
    choice: Option<u64>,
    /// The library that the library's tracks shown were found in, which has their ids.
    found_in: Option<Arc<Snapshot>>,
    selection: Selection,
    sorted: Option<(usize, Direction)>,
    titles: columns::Titles,
    /// Whether a key has moved rows, so that the list scrolls to where they land.
    follow_move: bool,
    /// The plan of a move to the Trash that has yet to be previewed. Asking again replaces it,
    /// so that one preview opens.
    trashing: Task<()>,
    scratch: String,
}

impl Widget for PlaylistView {
    const ID: &'static str = "playlist";
    const NAME: &'static str = "Playlist";
    const DEFAULTS: &'static str = r##"
group = "[{albumartist} — ][{date} — ]{album}"
columns = [
    { title = "#", format = "{tracknumber}", width = 40, align = "right" },
    { title = "Title", format = "{title}" },
    { title = "Artist", format = "{artist}" },
    { title = "Length", format = "{length}", width = 64, align = "right" },
]
"##;
    const FIELDS: &'static [Field] = &[
        Field {
            key: "group",
            name: "Group header",
            kind: Kind::OptionalFormat,
        },
        Field {
            key: "columns",
            name: "Columns",
            kind: Kind::Columns {
                sorts: true,
                absent: Vec::new,
            },
        },
    ];
    type File = File;
    type Settings = Settings;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Settings, SettingsError> {
        let File { group, columns } = widget::read::<Self>(table)?;
        let group = group
            .map(|source| Format::parse(&source, fallbacks))
            .transpose()
            .map_err(script("group"))?;
        let columns = Column::parse_all(columns, |column| Column::parse(column, fallbacks))?;
        Ok(Settings { group, columns })
    }

    fn new(settings: Settings, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.session, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.viewed, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.browse, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.folders, |_, _, cx| cx.notify()).detach();
        let titles = columns::Titles::new(settings.columns.len(), cx);
        Self {
            titles,
            follow_move: false,
            settings,
            session: models.session.clone(),
            viewed: models.viewed.clone(),
            browse: models.browse.clone(),
            commands: models.commands.clone(),
            models: models.clone(),
            list: ListState::new(cx),
            scroll: UniformListScrollHandle::new(),
            shown: None,
            choice: None,
            found_in: None,
            selection: Selection::default(),
            sorted: None,
            trashing: Task::ready(()),
            scratch: String::new(),
        }
    }
}

/// Tracks of the library, and the library they were found in.
type Found<'a> = (&'a [Arc<Track>], Option<&'a Snapshot>);

/// Where the track at a position of `was` is in `now`. It is followed by its id, so that a moved
/// file takes its row's selection with it. A track that another has taken in, as when a moved
/// file is accepted, is found at its path, unless what has that path now was listed beside it.
fn follow<'a>(was: Found<'a>, now: Found<'a>) -> impl Fn(usize) -> Option<usize> + 'a {
    let id = |library: Option<&Snapshot>, track: &Track| library?.id(track.source.file()?);
    let (was, was_in) = was;
    let (now, now_in) = now;
    let listed: HashSet<TrackId> = was.iter().filter_map(|track| id(was_in, track)).collect();
    let ids: Vec<Option<TrackId>> = now.iter().map(|track| id(now_in, track)).collect();
    let by_id: HashMap<TrackId, usize> = ids
        .iter()
        .enumerate()
        .filter_map(|(at, id)| Some(((*id)?, at)))
        .collect();
    let by_path: HashMap<&aeri_core::Source, usize> = now
        .iter()
        .enumerate()
        .map(|(at, track)| (&track.source, at))
        .collect();
    move |at| {
        let track = was.get(at)?;
        if let Some(&place) = id(was_in, track).and_then(|id| by_id.get(&id)) {
            return Some(place);
        }
        let place = *by_path.get(&track.source)?;
        let other = ids.get(place).copied().flatten();
        other
            .is_none_or(|other| !listed.contains(&other))
            .then_some(place)
    }
}

impl ListView for PlaylistView {
    fn list(&self) -> &ListState {
        &self.list
    }

    fn list_mut(&mut self) -> &mut ListState {
        &mut self.list
    }

    fn sync(&mut self, cx: &App) {
        self.sync_shown(cx);
    }

    fn len(&self) -> usize {
        self.shown.as_ref().map_or(0, |shown| shown.source.len())
    }

    fn current(&self) -> Option<usize> {
        self.selection.current(ListView::len(self))
    }

    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        track_rows::go_to(self, position, cx);
    }

    fn reveal(&self, position: usize) {
        if let Some(shown) = &self.shown {
            self.scroll
                .scroll_to_item(row_of(&shown.rows, position), ScrollStrategy::Nearest);
        }
    }

    /// A page is the rows in view, headers among them.
    fn page_from(&self, from: usize, forward: bool) -> usize {
        let Some(shown) = &self.shown else {
            return from;
        };
        let (row, page) = (row_of(&shown.rows, from), list::rows_per_page(&self.scroll));
        let row = if forward {
            (row + page).min(shown.rows.len().saturating_sub(1))
        } else {
            row.saturating_sub(page)
        };
        match shown.rows.get(row) {
            Some(&(Row::Header(at) | Row::Entry(at))) => at,
            None => from,
        }
    }

    fn context_row(&mut self, position: usize) {
        track_rows::context_row(self, position);
    }

    fn menu(&self, cx: &Context<Self>) -> Option<RowMenu> {
        Some(self.row_menu(cx))
    }
}

impl TrackRows for PlaylistView {
    fn selection(&mut self) -> &mut Selection {
        &mut self.selection
    }

    fn selected_files(&self, _: &App) -> Vec<PathBuf> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        self.selection
            .positions()
            .filter_map(|at| shown.source.track(at)?.source.file().map(Path::to_path_buf))
            .collect()
    }

    fn models(&self) -> &Models {
        &self.models
    }

    /// Plays the row: the entry, or for the selection, a new playlist of all of it from there.
    fn activate_at(&self, position: usize, cx: &mut App) {
        match self.shown.as_ref().map(|shown| &shown.source) {
            Some(Source::Playlist(_)) => {
                if let Some((playlist, entry)) = self.entry_at(position) {
                    self.commands
                        .send(Command::PlayEntry { playlist, entry }, cx);
                }
            }
            Some(Source::Selection(tracks)) => self.commands.send(
                Command::SendToNewPlaylist {
                    name: SELECTION_NAME.to_owned(),
                    tracks: Arc::clone(tracks),
                    play: Some(position),
                },
                cx,
            ),
            None => {}
        }
    }
}

impl PlaylistView {
    /// The menu of a row, for a right click and for the keys alike.
    fn row_menu(&self, cx: &Context<Self>) -> RowMenu {
        let view = cx.entity().downgrade();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add_selected(to, cx)).ok();
        });
        let session = self.session.clone();
        Rc::new(move |menu, window, cx| {
            let add = Rc::clone(&add);
            let menu = add_to::submenu(menu, &session, window, cx, move |to, cx| add(to, cx));
            track_rows::menu_items(menu)
                .separator()
                .menu("Move to Trash…", Box::new(MoveToTrash))
        })
    }

    /// What to show: the selection while that is chosen, else the playlist chosen, else the
    /// active one, else the first.
    fn source_to_show(&self, cx: &App) -> Option<Source> {
        let viewed = *self.viewed.read(cx);
        if viewed == Viewed::Selection {
            return self
                .browse
                .read(cx)
                .chosen()
                .map(|tracks| Source::Selection(Arc::clone(tracks)));
        }
        let state = self.session.read(cx);
        let id = shown_playlist(state, viewed)?;
        state
            .playlists
            .iter()
            .find(|playlist| playlist.id() == id)
            .cloned()
            .map(Source::Playlist)
    }

    /// Makes what is shown what there is to show, grouping it again only when it is not the same
    /// `Arc` as before, and keeping the selection on the entries it was on, or for the library's
    /// tracks on the tracks it was on, wherever their files have moved.
    fn sync_shown(&mut self, cx: &App) {
        let now = self.source_to_show(cx);
        if unchanged(self.shown.as_ref().map(|shown| &shown.source), now.as_ref()) {
            return;
        }
        let choice = self.browse.read(cx).choice();
        let same_choice = std::mem::replace(&mut self.choice, choice) == choice;
        let found_in = self.browse.read(cx).chosen_in().cloned();
        let was_found_in = std::mem::replace(&mut self.found_in, found_in);
        match (self.shown.as_ref().map(|shown| &shown.source), now.as_ref()) {
            (Some(Source::Playlist(was)), Some(Source::Playlist(now))) if was.id() == now.id() => {
                let places: HashMap<EntryId, usize> = now
                    .entries()
                    .iter()
                    .enumerate()
                    .map(|(at, entry)| (entry.id, at))
                    .collect();
                self.selection.remap(|at| {
                    let entry = was.entries().get(at)?;
                    places.get(&entry.id).copied()
                });
            }
            (Some(Source::Selection(was)), Some(Source::Selection(now))) if same_choice => {
                // Looking ids up sorts the library by path, which an untouched list is not worth.
                let selected = self.selection.focus().is_some();
                let ids = |library: &Option<Arc<Snapshot>>| library.clone().filter(|_| selected);
                let was_found_in = ids(&was_found_in);
                let found_in = ids(&self.found_in);
                self.selection.remap(follow(
                    (was, was_found_in.as_deref()),
                    (now, found_in.as_deref()),
                ));
            }
            _ => {
                self.selection.clear();
                self.sorted = None;
            }
        }
        self.shown = now.map(|source| {
            let rows = self.rows_of(&source);
            Shown { source, rows }
        });
        if std::mem::take(&mut self.follow_move)
            && let Some(current) = self.current()
        {
            self.reveal(current);
        }
    }

    fn rows_of(&self, source: &Source) -> Vec<Row> {
        self.settings.group.as_ref().map_or_else(
            || ungrouped(source.len()),
            |group| {
                rows(source.len(), |at, out| {
                    if let Some(track) = source.track(at) {
                        group.render_into(track, out);
                    }
                })
            },
        )
    }

    fn entry_at(&self, position: usize) -> Option<(PlaylistId, EntryId)> {
        let playlist = self.shown.as_ref()?.playlist()?;
        Some((playlist.id(), playlist.entries().get(position)?.id))
    }

    fn selected_entries(&self) -> Vec<EntryId> {
        self.selection
            .positions()
            .filter_map(|at| self.entry_at(at).map(|(_, entry)| entry))
            .collect()
    }

    /// Adds the tracks of the selected rows to `to`.
    fn add_selected(&mut self, to: Destination, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(shown) = &self.shown else {
            return;
        };
        // A playlist's own entries are queued as entries, so the order can go on from them.
        if let Destination::Queue { before } = to
            && let Some(playlist) = shown.playlist()
        {
            let playlist = playlist.id();
            let entries = self.selected_entries();
            if !entries.is_empty() {
                let command = Command::Enqueue {
                    playlist,
                    entries,
                    before,
                };
                self.commands.send(command, cx);
            }
            return;
        }
        let tracks: Arc<[_]> = self
            .selection
            .positions()
            .filter_map(|at| shown.source.track(at).cloned())
            .collect();
        if !tracks.is_empty() {
            let command = to.take(SELECTION_NAME.to_owned(), tracks);
            self.commands.send(command, cx);
        }
    }

    fn is_editable(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| shown.source.is_editable())
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        if let Some(focus) = self.current() {
            self.activate_at(focus, cx);
        }
    }

    fn remove_selected(&mut self, _: &RemoveSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let entries = self.selected_entries();
        if let Some(playlist) = self.shown.as_ref().and_then(Shown::playlist)
            && !entries.is_empty()
        {
            let playlist = playlist.id();
            self.commands
                .send(Command::Remove { playlist, entries }, cx);
        }
    }

    /// Plans the move of the selected files to the Trash, and opens its preview.
    fn move_to_trash(&mut self, _: &MoveToTrash, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let files = self.selected_files(cx);
        if files.is_empty() {
            return;
        }
        let library = Arc::clone(self.models.library.read(cx));
        let planned = self.commands.plan_trash(library, files, cx);
        self.trashing = cx.spawn_in(window, async move |this, cx| {
            // `None` once the player is released: aeri is quitting.
            let Some(planned) = planned.await else {
                return;
            };
            // There is no one to tell once the window has gone.
            let _gone = this.update_in(cx, |this, window, cx| {
                let error = planned.as_ref().err().map(|error| chain(error).into());
                this.models.error.update(cx, |last, cx| {
                    *last = error;
                    cx.notify();
                });
                // A dialog opened meanwhile has the user's keys, and Enter in it must not
                // come to accept this.
                if let Ok(changes) = planned
                    && !window.has_active_dialog(cx)
                {
                    let (commands, jobs) = (&this.commands, &this.models.jobs);
                    preview::open_trash(changes, commands, jobs, window, cx);
                }
            });
        });
    }

    fn add_to_queue(&mut self, _: &AddToQueue, _: &mut Window, cx: &mut Context<Self>) {
        self.add_selected(Destination::Queue { before: None }, cx);
    }

    fn play_next(&mut self, _: &PlayNext, _: &mut Window, cx: &mut Context<Self>) {
        let to = Destination::play_next(self.session.read(cx));
        self.add_selected(to, cx);
    }

    fn sort_by(&mut self, column: usize, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(playlist) = self
            .shown
            .as_ref()
            .filter(|shown| shown.source.is_editable())
            .and_then(Shown::playlist)
        else {
            return;
        };
        let Some(key) = self
            .settings
            .columns
            .get(column)
            .and_then(|c| c.sort.clone())
        else {
            return;
        };
        let direction = match self.sorted {
            Some((sorted, direction)) if sorted == column => direction.reversed(),
            _ => Direction::Ascending,
        };
        self.sorted = Some((column, direction));
        self.commands.send(
            Command::Sort {
                playlist: playlist.id(),
                keys: vec![SortKey::new(key, direction)],
            },
            cx,
        );
        cx.notify();
    }

    fn move_selected_up(&mut self, _: &MoveSelectedUp, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let to = self.selection.drop_up();
        self.follow_move = self.move_selected(to, cx);
    }

    fn move_selected_down(&mut self, _: &MoveSelectedDown, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let to = self.selection.drop_down(ListView::len(self));
        self.follow_move = self.move_selected(to, cx);
    }

    /// Moves the selected entries of an ordinary playlist `to`, as one edit, and says whether
    /// that was asked of the player.
    fn move_selected(&mut self, to: Drop, cx: &mut Context<Self>) -> bool {
        let Some(playlist) = self
            .shown
            .as_ref()
            .filter(|shown| shown.source.is_editable())
            .and_then(Shown::playlist)
        else {
            return false;
        };
        let before = match to {
            Drop::Nothing => return false,
            Drop::Before(at) => Some(playlist.entries()[at].id),
            Drop::End => None,
        };
        let playlist = playlist.id();
        self.sorted = None;
        let command = Command::MoveEntriesBefore {
            playlist,
            entries: self.selected_entries(),
            before,
        };
        self.commands.send(command, cx);
        true
    }

    /// The selection dropped just before the entry at `at`, which is the length for the end.
    fn dropped(&mut self, drag: &DraggedTracks, at: usize, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(playlist) = self.shown.as_ref().and_then(Shown::playlist) else {
            return;
        };
        if !drag.moves_within(Rearranged::Playlist(playlist.id())) {
            return;
        }
        let to = self.selection.drop_before(at, playlist.len());
        self.move_selected(to, cx);
    }

    /// `row` as a place where the dragged selection of an ordinary playlist, or files, can be
    /// dropped before the entry at `at`. A row that takes neither shows nothing.
    fn drop_zone(
        &self,
        row: Stateful<Div>,
        source: &Source,
        at: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let Some(onto) = source.files_onto(at) else {
            return row;
        };
        let Onto::Playlist { playlist, .. } = onto else {
            return row;
        };
        let row = row
            .drag_over::<DraggedTracks>(move |style, drag, _, cx| {
                if drag.moves_within(Rearranged::Playlist(playlist)) {
                    style.border_t_2().border_color(cx.theme().primary)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag, _, cx| this.dropped(drag, at, cx)));
        let row = row.drag_over::<ExternalPaths>(|style, _, _, cx| {
            style.border_t_2().border_color(cx.theme().primary)
        });
        file_drop::target(row, onto, &self.commands)
    }

    /// `element` as a place to drop files, which go `onto`.
    fn files_target<E: InteractiveElement>(&self, element: E, onto: Onto) -> E {
        let element =
            element.drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target));
        file_drop::target(element, onto, &self.commands)
    }

    fn rows_in(
        &mut self,
        range: Range<usize>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        self.sync(cx);
        let Some(shown) = self.shown.as_ref() else {
            return Vec::new();
        };
        let source = shown.source.clone();
        // `None` is the zone after the last row, where a drag can drop to move to the end.
        let places: Vec<Option<Row>> = range
            .clone()
            .map(|index| shown.rows.get(index).copied())
            .collect();
        let current = self.session.read(cx).current.as_ref().and_then(Item::entry);
        let mut elements = Vec::with_capacity(places.len());
        for (index, place) in range.zip(places) {
            let element = match place {
                None => self.end_zone(index, &source, cx),
                Some(Row::Header(first)) => self.group_row(index, first, &source, cx),
                Some(Row::Entry(at)) => {
                    let marked = is_current(current, source.playlist(), at);
                    self.entry_row(Place { index, at, marked }, &source, (window, cx))
                }
            };
            elements.push(element);
        }
        elements
    }

    fn end_zone(&self, index: usize, source: &Source, cx: &Context<Self>) -> AnyElement {
        let row = div().id(("end", index)).w_full().h(tokens::ROW_HEIGHT);
        self.drop_zone(row, source, source.len(), cx)
            .into_any_element()
    }

    fn group_row(
        &mut self,
        index: usize,
        first: usize,
        source: &Source,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.scratch.clear();
        if let (Some(group), Some(track)) = (&self.settings.group, source.track(first)) {
            group.render_into(track, &mut self.scratch);
        }
        let theme = cx.theme();
        let row = div()
            .id(("group", index))
            .w_full()
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .px(tokens::SPACE_2)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.table_row_border)
            .child(SharedString::from(self.scratch.clone()))
            .role(Role::Heading)
            .aria_label(if self.scratch.is_empty() {
                SharedString::from("Untitled group")
            } else {
                SharedString::from(self.scratch.clone())
            });
        self.drop_zone(row, source, first, cx).into_any_element()
    }

    fn entry_row(
        &self,
        place: Place,
        source: &Source,
        (window, cx): Drawing<'_, '_, Self>,
    ) -> AnyElement {
        let Place { index, at, marked } = place;
        let Some(track) = source.track(at) else {
            return div().into_any_element();
        };
        let row = track_rows::track_row(
            self,
            ("entry", index),
            Listed {
                track: Some(track),
                position: at,
                selected: self.selection.contains(at),
                marked,
            },
            &self.settings.columns,
            (window, cx),
        );
        let view = cx.entity().downgrade();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add_selected(to, cx)).ok();
        });
        let tracks = DraggedTracks {
            moves_in: source
                .playlist()
                .filter(|_| source.is_editable())
                .map(|playlist| Rearranged::Playlist(playlist.id())),
            add: Rc::clone(&add),
        };
        let (view, menu) = (cx.entity(), self.row_menu(cx));
        let row = self.drop_zone(row, source, at, cx);
        add_to::draggable(row, tracks, move |cx| {
            drag_label(view.read(cx).selection.len())
        })
        .context_menu(move |popup, window, cx| menu(popup, window, cx))
        .into_any_element()
    }
}

/// Whether the entry at `at` of `playlist` is the one being played.
fn is_current(
    current: Option<Position>,
    playlist: Option<&Arc<aeri_player::Playlist>>,
    at: usize,
) -> bool {
    current.is_some_and(|position| {
        playlist.is_some_and(|playlist| {
            position.playlist == playlist.id()
                && playlist
                    .entries()
                    .get(at)
                    .is_some_and(|entry| entry.id == position.entry)
        })
    })
}

/// A column's title, with an arrow when the playlist is sorted by it.
fn header_title(title: &str, index: usize, sorted: Option<(usize, Direction)>) -> String {
    match sorted {
        Some((column, Direction::Ascending)) if column == index => format!("{title} ▲"),
        Some((column, _)) if column == index => format!("{title} ▼"),
        _ => title.to_owned(),
    }
}

/// Whether a click on a column's title sorts: the playlist must be sortable and the column a key.
const fn can_sort(sortable: bool, has_key: bool) -> bool {
    sortable && has_key
}

impl Render for PlaylistView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        let rows = self.shown.as_ref().map_or(0, |shown| shown.rows.len());
        // The space under the rows takes files to the end. With no playlist, all of the view
        // takes them, as `+` does.
        let below = self
            .shown
            .as_ref()
            .and_then(|shown| shown.source.files_onto(shown.source.len()));
        let nowhere = self.shown.is_none() && matches!(*self.viewed.read(cx), Viewed::Playlist(_));
        let list = uniform_list(
            "playlist-rows",
            rows + 1,
            cx.processor(|this, range, window, cx| this.rows_in(range, window, cx)),
        )
        .track_scroll(&self.scroll)
        .flex_1();
        let list = match below {
            Some(onto) => self.files_target(list, onto),
            None => list,
        };
        let name = match self.shown.as_ref().map(|shown| &shown.source) {
            Some(Source::Playlist(playlist)) => playlist.name().to_owned().into(),
            Some(Source::Selection(_)) => SharedString::from("Library tracks"),
            None => SharedString::from("Playlist"),
        };
        let rows = track_rows::keyed(div().id("playlist"), self, name, (window, cx))
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::remove_selected))
            .on_action(cx.listener(Self::move_to_trash))
            .on_action(cx.listener(Self::add_to_queue))
            .on_action(cx.listener(Self::play_next))
            .on_action(cx.listener(Self::move_selected_up))
            .on_action(cx.listener(Self::move_selected_down))
            .child(list);
        // Only over a view with no rows, so that it never covers any. It takes dropped files as
        // the space under it does.
        let offer = self
            .shown
            .as_ref()
            .is_none_or(|shown| shown.source.len() == 0)
            .then(|| add_folder::offer("playlist-add-folder", &self.models.folders, cx))
            .flatten()
            .map(|offer| match below {
                Some(onto) => self.files_target(offer, onto),
                None => offer,
            });
        // The titles are beside the list and not in it, so that the keys of rows stop at them.
        let view = div()
            .id("playlist-view")
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(window, cx))
            .children(offer)
            .child(rows);
        if nowhere {
            self.files_target(view, Onto::NewPlaylists)
        } else {
            view
        }
    }
}

#[cfg(test)]
mod tests;
