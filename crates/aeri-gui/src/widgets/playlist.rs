//! `playlist`: the playlist on screen, as rows of columns under group headers. Files dropped
//! on an ordinary playlist are added where they land. Rows can be dragged onto a playlist's tab,
//! and an ordinary playlist's also among themselves, which moves them.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::Track;
use aeri_layout::{Drop, Row, Selection, row_of, rows, ungrouped};
use aeri_player::{EntryId, Item, Job, PlayerState, PlaylistId, Position, Seek, Snapshot, TrackId};
use aeri_script::{Direction, Fallbacks, Format, Key, SortKey};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, Entity, ExternalPaths, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    Render, ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use serde::Deserialize;

use super::add_to::{self, AddTracks, Destination, DraggedTracks};
use crate::actions::{
    Activate, AddToQueue, EditTags, ExtendNext, ExtendPrevious, MoveOrRename, RemoveSelected,
    ScanReplayGain, SeekBack, SeekForward, SelectAll, SelectNext, SelectPrevious,
};
use crate::browse::Browse;
use crate::commands::{Command, Commands, LastError};
use crate::file_drop::{self, Onto};
use crate::models::{Models, Viewed, shown_playlist};
use crate::relocate;
use crate::replay_gain;
use crate::tag_editor;
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

/// What a playlist made from the selected rows, or from the chosen tracks, is called.
const SELECTION_NAME: &str = "Selection";

/// The keymap context the playlist's bindings apply in.
pub(crate) const CONTEXT: &str = "Playlist";

/// How far the arrow keys seek.
const SEEK_STEP: Duration = Duration::from_secs(5);

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "lowercase")]
enum Align {
    #[default]
    Left,
    Right,
    Center,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    group: Option<String>,
    columns: Vec<ColumnFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ColumnFile {
    title: String,
    format: String,
    width: Option<u16>,
    #[serde(default)]
    align: Align,
    sort: Option<String>,
}

/// One column: a format rendered for each entry, under a title.
pub(crate) struct Column {
    title: SharedString,
    format: Format,
    width: Option<Pixels>,
    align: Align,
    /// What a click on the title sorts by: `sort` in the settings, or the column's own format
    /// when that is a key, and nothing when it is neither.
    sort: Option<Key>,
}

/// What the playlist view reads from its settings.
pub(crate) struct Settings {
    group: Option<Format>,
    columns: Vec<Column>,
}

fn script(key: &'static str) -> impl Fn(aeri_script::ParseError) -> SettingsError {
    move |source| SettingsError::Script { key, source }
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
    library: Entity<Arc<Snapshot>>,
    error: Entity<LastError>,
    commands: Commands,
    fallbacks: Fallbacks,
    files_format: SharedString,
    /// Handed to the tag editor, whose preview shows its own.
    jobs: Entity<Arc<[Job]>>,
    /// Handed to the `ReplayGain` dialog.
    models: Models,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    shown: Option<Shown>,
    /// The browser's choice the selection of the library's tracks was last shown for.
    choice: Option<u64>,
    /// The library that the library's tracks shown were found in, which has their ids.
    found_in: Option<Arc<Snapshot>>,
    selection: Selection,
    sorted: Option<(usize, Direction)>,
    scratch: String,
}

impl Widget for PlaylistView {
    const ID: &'static str = "playlist";
    type Settings = Settings;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Settings, SettingsError> {
        let File { group, columns } = widget::read(table)?;
        let group = group
            .map(|source| Format::parse(&source, fallbacks))
            .transpose()
            .map_err(script("group"))?;
        let columns = columns
            .into_iter()
            .map(|column| {
                let ColumnFile {
                    title,
                    format,
                    width,
                    align,
                    sort,
                } = column;
                let sort = match sort {
                    Some(source) => Some(Key::parse(&source, fallbacks).map_err(script("sort"))?),
                    None => Key::parse(&format, fallbacks).ok(),
                };
                Ok(Column {
                    title: title.into(),
                    format: Format::parse(&format, fallbacks).map_err(script("format"))?,
                    width: width.map(|width| px(f32::from(width))),
                    align,
                    sort,
                })
            })
            .collect::<Result<_, SettingsError>>()?;
        Ok(Settings { group, columns })
    }

    fn new(settings: Settings, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.session, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.viewed, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.browse, |_, _, cx| cx.notify()).detach();
        Self {
            settings,
            session: models.session.clone(),
            viewed: models.viewed.clone(),
            browse: models.browse.clone(),
            library: models.library.clone(),
            error: models.error.clone(),
            commands: models.commands.clone(),
            fallbacks: models.fallbacks.clone(),
            files_format: models.files_format.clone(),
            jobs: models.jobs.clone(),
            models: models.clone(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            shown: None,
            choice: None,
            found_in: None,
            selection: Selection::default(),
            sorted: None,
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

impl PlaylistView {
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
    fn sync(&mut self, cx: &App) {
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
                // Looking ids up sorts the library by path, which nothing selected is not worth.
                let selected = self.selection.positions().next().is_some();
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

    fn len(&self) -> usize {
        self.shown.as_ref().map_or(0, |shown| shown.source.len())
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

    /// The files of the selected rows.
    fn selected_files(&self) -> Vec<PathBuf> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        self.selection
            .positions()
            .filter_map(|at| shown.source.track(at)?.source.file().map(Path::to_path_buf))
            .collect()
    }

    /// Adds the tracks of the selected rows to `to`.
    fn add_selected(&mut self, to: Destination, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(shown) = &self.shown else {
            return;
        };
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

    fn edit_tags(&mut self, _: &EditTags, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let files = self.selected_files();
        if !files.is_empty() {
            let host = tag_editor::Host {
                library: &self.library,
                error: &self.error,
                commands: &self.commands,
                jobs: &self.jobs,
            };
            tag_editor::open(files, &host, window, cx);
        }
    }

    fn move_or_rename(&mut self, _: &MoveOrRename, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let files = self.selected_files();
        if !files.is_empty() {
            let host = relocate::Host {
                library: &self.library,
                commands: &self.commands,
                jobs: &self.jobs,
                fallbacks: &self.fallbacks,
                format: &self.files_format,
            };
            relocate::open(files, &host, window, cx);
        }
    }

    fn scan_replay_gain(
        &mut self,
        _: &ScanReplayGain,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync(cx);
        let files = self.selected_files();
        if !files.is_empty() {
            replay_gain::dialog::open(files, &self.models, window, cx);
        }
    }

    fn is_editable(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| shown.source.is_editable())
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

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        if let Some(focus) = self.selection.focus() {
            self.activate_at(focus, cx);
        }
    }

    fn seek(&self, to: Seek, cx: &mut Context<Self>) {
        self.commands.send(Command::Seek(to), cx);
    }

    fn seek_forward(&mut self, _: &SeekForward, _: &mut Window, cx: &mut Context<Self>) {
        self.seek(Seek::Forward(SEEK_STEP), cx);
    }

    fn seek_back(&mut self, _: &SeekBack, _: &mut Window, cx: &mut Context<Self>) {
        self.seek(Seek::Back(SEEK_STEP), cx);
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

    fn add_to_queue(&mut self, _: &AddToQueue, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(playlist) = self.shown.as_ref().and_then(Shown::playlist) else {
            self.add_selected(Destination::Queue, cx);
            return;
        };
        let playlist = playlist.id();
        let entries = self.selected_entries();
        if !entries.is_empty() {
            self.commands
                .send(Command::Enqueue { playlist, entries }, cx);
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        self.selection.all(self.len());
        cx.notify();
    }

    fn step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        self.sync(cx);
        if let Some(to) = self.selection.step(delta, extend, self.len())
            && let Some(shown) = &self.shown
        {
            self.scroll
                .scroll_to_item(row_of(&shown.rows, to), ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, false, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, false, cx);
    }

    fn extend_next(&mut self, _: &ExtendNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, true, cx);
    }

    fn extend_previous(&mut self, _: &ExtendPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, true, cx);
    }

    fn mouse_down(
        &mut self,
        position: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if event.modifiers.shift {
            self.selection.extend(position);
        } else if event.modifiers.secondary(cx) {
            self.selection.toggle(position);
        } else if !self.selection.contains(position) {
            self.selection.click(position);
        }
        cx.notify();
    }

    /// What the row's context menu acts on: the row alone, unless it is one of those selected.
    fn right_mouse_down(&mut self, position: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.selection.contains(position) {
            self.selection.click(position);
        }
        cx.notify();
    }

    /// A press and release on the same row that did not become a drag: a double-click plays the
    /// row, and a plain click on one of several selected rows selects it alone.
    fn clicked(
        &mut self,
        position: usize,
        event: &ClickEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers();
        if modifiers.shift || modifiers.secondary(cx) {
            return;
        }
        if event.click_count() == 2 {
            self.activate_at(position, cx);
        } else if narrows_to_row(self.selection.len(), self.selection.contains(position)) {
            self.selection.click(position);
            cx.notify();
        }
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

    /// The selection dropped just before the entry at `at`, which is the length for the end.
    fn dropped(&mut self, drag: &DraggedTracks, at: usize, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(playlist) = self.shown.as_ref().and_then(Shown::playlist) else {
            return;
        };
        if !drag.moves_within(playlist.id()) {
            return;
        }
        let before = match self.selection.drop_before(at, playlist.len()) {
            Drop::Nothing => return,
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
                if drag.moves_within(playlist) {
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

    fn header(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let sortable = self.is_editable();
        let cells = self
            .settings
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let title = header_title(&column.title, index, self.sorted);
                let cell = cell(column).id(("column", index)).child(title);
                if can_sort(sortable, column.sort.is_some()) {
                    cell.on_click(cx.listener(move |this, _, _, cx| this.sort_by(index, cx)))
                } else {
                    cell
                }
            });
        div()
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .px(tokens::SPACE_2)
            .gap(tokens::SPACE_2)
            .bg(theme.table_head)
            .text_color(theme.table_head_foreground)
            .text_size(tokens::TEXT_SMALL)
            .border_b_1()
            .border_color(theme.border)
            .children(cells)
    }

    fn rows_in(&mut self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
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
                    self.entry_row(Place { index, at, marked }, &source, cx)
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
            .child(SharedString::from(self.scratch.clone()));
        self.drop_zone(row, source, first, cx).into_any_element()
    }

    fn entry_row(&mut self, place: Place, source: &Source, cx: &Context<Self>) -> AnyElement {
        let Place { index, at, marked } = place;
        let Some(track) = source.track(at) else {
            return div().into_any_element();
        };
        let mut cells = Vec::with_capacity(self.settings.columns.len());
        for column in &self.settings.columns {
            self.scratch.clear();
            column.format.render_into(track, &mut self.scratch);
            cells.push(cell(column).child(SharedString::from(self.scratch.clone())));
        }
        let theme = cx.theme();
        let (selected, hover, accent) =
            (self.selection.contains(at), theme.list_hover, theme.primary);
        let selected_color = theme.list_active;
        let mut row = div()
            .id(("entry", index))
            .w_full()
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .px(tokens::SPACE_2)
            .gap(tokens::SPACE_2)
            .border_l_2()
            .border_color(if marked {
                accent
            } else {
                gpui_kit::transparent_black()
            })
            .when(selected, |row| row.bg(selected_color))
            .hover(move |style| style.bg(hover))
            .children(cells)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| this.mouse_down(at, event, window, cx)),
            )
            .on_click(cx.listener(move |this, event, window, cx| {
                this.clicked(at, event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.right_mouse_down(at, window, cx)),
            );
        if marked {
            row = row.font_weight(FontWeight::SEMIBOLD);
        }
        let view = cx.entity().downgrade();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add_selected(to, cx)).ok();
        });
        let tracks = DraggedTracks {
            moves_in: source
                .playlist()
                .filter(|_| source.is_editable())
                .map(|playlist| playlist.id()),
            add: Rc::clone(&add),
        };
        let (view, session) = (cx.entity(), self.session.clone());
        let row = self.drop_zone(row, source, at, cx);
        add_to::draggable(row, tracks, move |cx| {
            drag_label(view.read(cx).selection.len())
        })
        .context_menu(move |menu, window, cx| {
            let add = Rc::clone(&add);
            let menu = add_to::submenu(menu, &session, window, cx, move |to, cx| add(to, cx));
            menu.menu("Add to queue", Box::new(AddToQueue))
                .menu("Edit tags…", Box::new(EditTags))
                .menu("Move or rename…", Box::new(MoveOrRename))
                .menu("Scan ReplayGain…", Box::new(ScanReplayGain))
        })
        .into_any_element()
    }
}

/// Whether a plain click on a row narrows the selection to it: it does when the row is one of
/// several selected.
const fn narrows_to_row(selected: usize, row_is_selected: bool) -> bool {
    selected > 1 && row_is_selected
}

/// The text that follows the pointer while `count` rows are dragged.
fn drag_label(count: usize) -> SharedString {
    match count {
        1 => SharedString::from("1 track"),
        count => SharedString::from(format!("{count} tracks")),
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

/// An empty cell of `column`'s width and alignment, for its text.
fn cell(column: &Column) -> Div {
    let cell = div().overflow_hidden().whitespace_nowrap().text_ellipsis();
    let cell = match column.width {
        Some(width) => cell.w(width).flex_none(),
        None => cell.flex_1().min_w_0(),
    };
    match column.align {
        Align::Left => cell,
        Align::Right => cell.text_right(),
        Align::Center => cell.text_center(),
    }
}

impl Render for PlaylistView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            cx.processor(|this, range, _, cx| this.rows_in(range, cx)),
        )
        .track_scroll(&self.scroll)
        .flex_1();
        let list = match below {
            Some(onto) => self.files_target(list, onto),
            None => list,
        };
        let view = div()
            .id("playlist")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::seek_forward))
            .on_action(cx.listener(Self::seek_back))
            .on_action(cx.listener(Self::remove_selected))
            .on_action(cx.listener(Self::add_to_queue))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::extend_next))
            .on_action(cx.listener(Self::extend_previous))
            .on_action(cx.listener(Self::edit_tags))
            .on_action(cx.listener(Self::move_or_rename))
            .on_action(cx.listener(Self::scan_replay_gain))
            .child(self.header(cx))
            .child(list);
        if nowhere {
            self.files_target(view, Onto::NewPlaylists)
        } else {
            view
        }
    }
}

#[cfg(test)]
mod tests;
