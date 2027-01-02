//! `queue`: what will play, in order. The playlist view's columns, rows and selection, over
//! the places of the queue.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::{Drop, Selection};
use aeri_player::{QueueId, Queued};
use aeri_script::Fallbacks;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Role, ScrollStrategy, StatefulInteractiveElement, Styled as _, TestSupportExt as _,
    UniformListScrollHandle, Window, div, uniform_list,
};
use serde::Deserialize;

use super::add_to::{self, AddTracks, Destination, DraggedTracks, Rearranged, SELECTION_NAME};
use super::list::{self, Drawing, ListState, ListView, RowMenu};
use super::track_rows::{self, Column, ColumnFile, Listed, TrackRows};
use crate::actions::{
    Activate, AddToQueue, MoveSelectedDown, MoveSelectedUp, PlayNext, RemoveSelected,
};
use crate::commands::Command;
use crate::models::Models;
use crate::tokens;
use crate::widget::{self, Field, Kind, SettingsError, Widget};

/// What the view says while nothing is queued.
const EMPTY: &str = "The queue is empty.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    #[serde(default = "default_columns")]
    columns: Vec<ColumnFile>,
}

fn default_columns() -> Vec<ColumnFile> {
    vec![
        ColumnFile::flexible("Title", "{title}"),
        ColumnFile::flexible("Artist", "{artist}"),
    ]
}

/// What the queue reads from its settings.
pub(crate) struct Settings {
    columns: Vec<Column>,
}

pub(crate) struct QueueView {
    settings: Settings,
    models: Models,
    list: ListState,
    scroll: UniformListScrollHandle,
    /// The queue the rows were last drawn from, which the selection's positions are of.
    shown: Arc<[Queued]>,
    selection: Selection,
    /// Whether a key has moved rows, so that the list scrolls to where they land.
    follow_move: bool,
}

impl Widget for QueueView {
    const ID: &'static str = "queue";
    const NAME: &'static str = "Queue";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[Field {
        key: "columns",
        name: "Columns",
        kind: Kind::Columns {
            sorts: false,
            absent: default_columns,
        },
    }];
    type File = File;
    type Settings = Settings;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Settings, SettingsError> {
        let File { columns } = widget::read::<Self>(table)?;
        let columns = Column::parse_all(columns, |column| {
            // The queue is an order of play, which there is nothing to sort by.
            if column.sort.is_some() {
                return Err(super::invalid("unknown field `sort`".to_owned()));
            }
            Column::parse(column, fallbacks)
        })?;
        Ok(Settings { columns })
    }

    fn new(settings: Settings, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.session, |_, _, cx| cx.notify()).detach();
        Self {
            settings,
            models: models.clone(),
            list: ListState::new(cx),
            shown: Arc::from([]),
            selection: Selection::default(),
            follow_move: false,
            scroll: UniformListScrollHandle::new(),
        }
    }
}

impl QueueView {
    /// The menu of a row, for a right click and for the keys alike.
    fn row_menu(&self, cx: &Context<Self>) -> RowMenu {
        let view = cx.entity().downgrade();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add_selected(to, cx)).ok();
        });
        let session = self.models.session.clone();
        Rc::new(move |menu, window, cx| {
            let add = Rc::clone(&add);
            let menu = add_to::submenu(menu, &session, window, cx, move |to, cx| add(to, cx));
            track_rows::menu_items(menu).menu("Remove from queue", Box::new(RemoveSelected))
        })
    }

    /// The tracks of the selected rows, in queue order.
    fn selected_tracks<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Arc<Track>> {
        let state = self.models.session.read(cx);
        self.selection
            .positions()
            .filter_map(|at| state.track(&self.shown.get(at)?.item))
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        if let Some(focus) = self.current() {
            self.activate_at(focus, cx);
        }
    }

    fn remove_selected(&mut self, _: &RemoveSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let places = self.selected_places();
        if !places.is_empty() {
            self.models
                .commands
                .send(Command::RemoveQueued { places }, cx);
        }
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

    /// Moves the selected places `to`, and says whether that was asked of the player.
    fn move_selected(&self, to: Drop, cx: &mut Context<Self>) -> bool {
        let before = match to {
            Drop::Nothing => return false,
            Drop::Before(at) => Some(self.shown[at].id),
            Drop::End => None,
        };
        let places = self.selected_places();
        self.models
            .commands
            .send(Command::MoveQueued { places, before }, cx);
        true
    }

    /// Queues the selected tracks once more, by file: the rows can come from several playlists
    /// or none.
    fn add_to_queue(&mut self, _: &AddToQueue, _: &mut Window, cx: &mut Context<Self>) {
        self.add_selected(Destination::Queue { before: None }, cx);
    }

    /// As [`add_to_queue`](Self::add_to_queue), at the front.
    fn play_next(&mut self, _: &PlayNext, _: &mut Window, cx: &mut Context<Self>) {
        let to = Destination::play_next(self.models.session.read(cx));
        self.add_selected(to, cx);
    }

    /// Adds the selected tracks, on their own, to `to`.
    fn add_selected(&mut self, to: Destination, cx: &mut Context<Self>) {
        self.sync(cx);
        let tracks: Arc<[_]> = self.selected_tracks(cx).cloned().collect();
        if !tracks.is_empty() {
            let command = to.take(SELECTION_NAME.to_owned(), tracks);
            self.models.commands.send(command, cx);
        }
    }

    /// What `drag` holds, dropped just before the place `onto`, or at the end when it is `None`:
    /// rows of the queue move there, and tracks of another list are queued there. A place that
    /// has gone since its row was drawn means the front, as it does to the player.
    fn dropped(&mut self, drag: &DraggedTracks, onto: Option<QueueId>, cx: &mut Context<Self>) {
        if !drag.moves_within(Rearranged::Queue) {
            (drag.add)(Destination::Queue { before: onto }, cx);
            return;
        }
        self.sync(cx);
        let at = onto.map_or(self.shown.len(), |onto| {
            let found = self.shown.iter().position(|queued| queued.id == onto);
            found.unwrap_or(0)
        });
        let to = self.selection.drop_before(at, self.shown.len());
        self.move_selected(to, cx);
    }

    /// The selected places, in queue order.
    fn selected_places(&self) -> Vec<QueueId> {
        self.selection
            .positions()
            .filter_map(|at| Some(self.shown.get(at)?.id))
            .collect()
    }

    /// `row` as a place where dragged tracks can be dropped, as [`dropped`](Self::dropped)
    /// says.
    fn drop_zone<E: StatefulInteractiveElement>(
        row: E,
        onto: Option<QueueId>,
        cx: &Context<Self>,
    ) -> E {
        row.drag_over::<DraggedTracks>(|style, _, _, cx| {
            style.border_t_2().border_color(cx.theme().primary)
        })
        .on_drop(cx.listener(move |this, drag, _, cx| this.dropped(drag, onto, cx)))
    }

    /// The rows in `range`. The one after the last is empty: a drop there goes to the end.
    fn rows_in(
        &mut self,
        range: Range<usize>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        self.sync(cx);
        range
            .map(|position| {
                let Some(queued) = self.shown.get(position).cloned() else {
                    let row = div()
                        .id("queue-end")
                        .w_full()
                        .h(tokens::ROW_HEIGHT)
                        .test_support();
                    return Self::drop_zone(row, None, cx).into_any_element();
                };
                self.queued_row(position, &queued, (window, cx))
            })
            .collect()
    }

    fn queued_row(
        &self,
        position: usize,
        queued: &Queued,
        (window, cx): Drawing<'_, '_, Self>,
    ) -> AnyElement {
        let state = self.models.session.read(cx);
        let listed = Listed {
            track: state.track(&queued.item).map(Arc::as_ref),
            position,
            selected: self.selection.contains(position),
            marked: false,
        };
        let row = track_rows::track_row(
            self,
            ("queued", position),
            listed,
            &self.settings.columns,
            (window, cx),
        );
        let view = cx.entity().downgrade();
        let tracks = DraggedTracks {
            moves_in: Some(Rearranged::Queue),
            add: Rc::new(move |to, cx| {
                view.update(cx, |this, cx| this.add_selected(to, cx)).ok();
            }),
        };
        let (view, menu) = (cx.entity(), self.row_menu(cx));
        let row = Self::drop_zone(row, Some(queued.id), cx);
        add_to::draggable(row, tracks, move |cx| {
            track_rows::drag_label(view.read(cx).selection.len())
        })
        .context_menu(move |popup, window, cx| menu(popup, window, cx))
        .into_any_element()
    }
}

impl ListView for QueueView {
    fn list(&self) -> &ListState {
        &self.list
    }

    fn list_mut(&mut self) -> &mut ListState {
        &mut self.list
    }

    /// Takes the queue as it is now, keeping the selection on the places it was on.
    fn sync(&mut self, cx: &App) {
        let now = &self.models.session.read(cx).queue;
        if Arc::ptr_eq(&self.shown, now) {
            return;
        }
        let was = std::mem::replace(&mut self.shown, Arc::clone(now));
        if self.selection.focus().is_none() {
            return;
        }
        let places: HashMap<QueueId, usize> = self
            .shown
            .iter()
            .enumerate()
            .map(|(at, queued)| (queued.id, at))
            .collect();
        self.selection
            .remap(|at| places.get(&was.get(at)?.id).copied());
        if std::mem::take(&mut self.follow_move)
            && let Some(current) = self.current()
        {
            self.reveal(current);
        }
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn current(&self) -> Option<usize> {
        self.selection.current(ListView::len(self))
    }

    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        track_rows::go_to(self, position, cx);
    }

    fn reveal(&self, position: usize) {
        self.scroll
            .scroll_to_item(position, ScrollStrategy::Nearest);
    }

    fn page_from(&self, from: usize, forward: bool) -> usize {
        let page = list::rows_per_page(&self.scroll);
        if forward {
            from + page
        } else {
            from.saturating_sub(page)
        }
    }

    fn context_row(&mut self, position: usize) {
        track_rows::context_row(self, position);
    }

    fn menu(&self, cx: &Context<Self>) -> Option<RowMenu> {
        Some(self.row_menu(cx))
    }
}

impl TrackRows for QueueView {
    fn selection(&mut self) -> &mut Selection {
        &mut self.selection
    }

    fn selected_files(&self, cx: &App) -> Vec<PathBuf> {
        self.selected_tracks(cx)
            .filter_map(|track| track.source.file().map(Path::to_path_buf))
            .collect()
    }

    fn models(&self) -> &Models {
        &self.models
    }

    fn activate_at(&self, position: usize, cx: &mut App) {
        if let Some(queued) = self.shown.get(position) {
            let command = Command::PlayQueued { place: queued.id };
            self.models.commands.send(command, cx);
        }
    }
}

impl Render for QueueView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        let columns = &self.settings.columns;
        let titles = columns.iter().enumerate().map(|(index, column)| {
            track_rows::cell(column)
                .id(("column", index))
                .role(Role::ColumnHeader)
                .aria_label(track_rows::column_name(&column.title, index))
                .aria_position_in_set(index + 1)
                .aria_size_of_set(columns.len())
                .child(column.title.clone())
        });
        let header = track_rows::header(titles, cx)
            .id("columns")
            .role(Role::Row)
            .aria_label("Column titles");
        let rows = if self.shown.is_empty() {
            div()
                .size_full()
                .p(tokens::SPACE_2)
                .text_color(cx.theme().muted_foreground)
                .child(Label::new(EMPTY).id("queue-empty"))
                .into_any_element()
        } else {
            uniform_list(
                "queue-rows",
                self.shown.len() + 1,
                cx.processor(|this, range, window, cx| this.rows_in(range, window, cx)),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        // Takes what is dropped on no row, to the end: all of an empty queue, and the space under
        // the rows. It shows only while empty, as each row shows its own place.
        let empty = self.shown.is_empty();
        let body = div()
            .id("queue-body")
            .flex_1()
            .min_h_0()
            .drag_over::<DraggedTracks>(move |style, _, _, cx| {
                if empty {
                    style.bg(cx.theme().drop_target)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(|this, drag, _, cx| this.dropped(drag, None, cx)))
            .child(rows);
        track_rows::keyed(div().id("queue"), self, "Queue".into(), (window, cx))
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::remove_selected))
            .on_action(cx.listener(Self::move_selected_up))
            .on_action(cx.listener(Self::move_selected_down))
            .on_action(cx.listener(Self::add_to_queue))
            .on_action(cx.listener(Self::play_next))
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod drop_tests;
#[cfg(test)]
mod tests;
