//! `playlist`: the playlist on screen, as rows of columns under group headers (the Phase 7
//! brief's Step 6).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::{Drop, Row, Selection, row_of, rows, ungrouped};
use aeri_player::{EntryId, PlayerState, PlaylistId};
use aeri_script::{Direction, Fallbacks, Format, Key, SortKey};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FocusHandle,
    FontWeight, InteractiveElement as _, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use serde::Deserialize;

use crate::browse::Browse;
use crate::commands::{Command, Commands};
use crate::models::{Models, Viewed, shown_playlist};
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

/// The playlist's commands, each an action with a stable id (the Phase 7 brief's Step 12).
#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct Activate;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct RemoveSelected;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct SelectAll;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct SelectNext;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct SelectPrevious;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct ExtendNext;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = playlist)]
pub(crate) struct ExtendPrevious;

/// What a playlist made from the selection is called.
const SELECTION_NAME: &str = "Selection";

/// The keymap context the playlist's bindings apply in.
const CONTEXT: &str = "Playlist";

/// Select all, with the platform's secondary modifier until the keymap file (Step 12) names it.
const SELECT_ALL: &str = if cfg!(target_os = "macos") {
    "cmd-a"
} else {
    "ctrl-a"
};

/// Binds the playlist's default keys.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", Activate, Some(CONTEXT)),
        KeyBinding::new("delete", RemoveSelected, Some(CONTEXT)),
        KeyBinding::new("backspace", RemoveSelected, Some(CONTEXT)),
        KeyBinding::new(SELECT_ALL, SelectAll, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(CONTEXT)),
        KeyBinding::new("shift-down", ExtendNext, Some(CONTEXT)),
        KeyBinding::new("shift-up", ExtendPrevious, Some(CONTEXT)),
    ]);
}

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

/// The playlist on screen when its entries are dragged: which playlist, and nothing else, since
/// what moves is the selection when it drops.
#[derive(Clone)]
struct Drag {
    playlist: PlaylistId,
}

struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px(tokens::SPACE_2)
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(self.0.clone())
    }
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

    fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Playlist(a), Self::Playlist(b)) => Arc::ptr_eq(a, b),
            (Self::Selection(a), Self::Selection(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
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
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    shown: Option<Shown>,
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
            commands: models.commands.clone(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            shown: None,
            selection: Selection::default(),
            sorted: None,
            scratch: String::new(),
        }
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
    /// `Arc` as before (the brief's D5), and keeping the selection on the entries it was on.
    fn sync(&mut self, cx: &App) {
        let now = self.source_to_show(cx);
        let unchanged = match (&self.shown, &now) {
            (Some(shown), Some(now)) => shown.source.same_as(now),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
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
        } else if self.selection.len() > 1 && self.selection.contains(position) {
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
    fn dropped(&mut self, drag: &Drag, at: usize, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(playlist) = self.shown.as_ref().and_then(Shown::playlist) else {
            return;
        };
        if playlist.id() != drag.playlist {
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

    /// `row` as a place the dragged selection can be dropped before the entry at `at`.
    fn drop_zone(row: Stateful<Div>, at: usize, cx: &Context<Self>) -> Stateful<Div> {
        row.drag_over::<Drag>(|style, _, _, cx| style.border_t_2().border_color(cx.theme().primary))
            .on_drop(cx.listener(move |this, drag: &Drag, _, cx| this.dropped(drag, at, cx)))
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
                let mut title = column.title.to_string();
                if let Some((sorted, direction)) = self.sorted
                    && sorted == index
                {
                    title.push_str(if direction == Direction::Ascending {
                        " ▲"
                    } else {
                        " ▼"
                    });
                }
                let cell = cell(column).id(("column", index)).child(title);
                if sortable && column.sort.is_some() {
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
        let current = self.session.read(cx).current;
        let mut elements = Vec::with_capacity(places.len());
        for (index, place) in range.zip(places) {
            let element = match place {
                None => Self::end_zone(index, source.len(), cx),
                Some(Row::Header(first)) => self.group_row(index, first, &source, cx),
                Some(Row::Entry(at)) => {
                    let marked = current.is_some_and(|position| {
                        source.playlist().is_some_and(|playlist| {
                            position.playlist == playlist.id()
                                && playlist
                                    .entries()
                                    .get(at)
                                    .is_some_and(|entry| entry.id == position.entry)
                        })
                    });
                    self.entry_row(Place { index, at, marked }, &source, cx)
                }
            };
            elements.push(element);
        }
        elements
    }

    fn end_zone(index: usize, len: usize, cx: &Context<Self>) -> AnyElement {
        Self::drop_zone(
            div().id(("end", index)).w_full().h(tokens::ROW_HEIGHT),
            len,
            cx,
        )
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
        Self::drop_zone(row, first, cx).into_any_element()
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
        let selected_colour = theme.list_active;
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
            .when(selected, |row| row.bg(selected_colour))
            .hover(move |style| style.bg(hover))
            .children(cells)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| this.mouse_down(at, event, window, cx)),
            )
            .on_click(cx.listener(move |this, event, window, cx| {
                this.clicked(at, event, window, cx);
            }));
        if marked {
            row = row.font_weight(FontWeight::SEMIBOLD);
        }
        if let Some(playlist) = source.playlist().filter(|_| source.is_editable()) {
            let playlist = playlist.id();
            let view = cx.entity();
            row = row.on_drag(Drag { playlist }, move |_, _, _, cx| {
                let label = drag_label(view.read(cx));
                cx.new(|_| DragPreview(label))
            });
        }
        Self::drop_zone(row, at, cx).into_any_element()
    }
}

/// The text that follows the pointer while the selection is dragged.
fn drag_label(view: &PlaylistView) -> SharedString {
    match view.selection.len() {
        1 => SharedString::from("1 track"),
        count => SharedString::from(format!("{count} tracks")),
    }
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
        div()
            .id("playlist")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::remove_selected))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::extend_next))
            .on_action(cx.listener(Self::extend_previous))
            .child(self.header(cx))
            .child(
                uniform_list(
                    "playlist-rows",
                    rows + 1,
                    cx.processor(|this, range, _, cx| this.rows_in(range, cx)),
                )
                .track_scroll(&self.scroll)
                .flex_1(),
            )
    }
}

#[cfg(test)]
mod tests;
