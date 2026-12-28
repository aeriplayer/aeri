//! `queue`: what will play, in order. The playlist view's columns, rows and selection, over
//! the places of the queue.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::Selection;
use aeri_player::{QueueId, Queued};
use aeri_script::Fallbacks;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollStrategy, Styled as _, UniformListScrollHandle, Window, div,
    uniform_list,
};
use serde::Deserialize;

use super::add_to::Destination;
use super::track_rows::{self, Column, ColumnFile, Listed, TrackRows};
use crate::actions::{Activate, AddToQueue, RemoveSelected};
use crate::commands::Command;
use crate::models::Models;
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

/// What the view says while nothing is queued.
const EMPTY: &str = "The queue is empty.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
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
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The queue the rows were last drawn from, which the selection's positions are of.
    shown: Arc<[Queued]>,
    selection: Selection,
    scratch: String,
}

impl Widget for QueueView {
    const ID: &'static str = "queue";
    type Settings = Settings;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Settings, SettingsError> {
        let File { columns } = widget::read(table)?;
        let columns = columns
            .into_iter()
            .map(|column| {
                // The queue is an order of play, which there is nothing to sort by.
                if column.sort.is_some() {
                    return Err(super::invalid("unknown field `sort`".to_owned()));
                }
                Column::parse(column, fallbacks)
            })
            .collect::<Result<_, _>>()?;
        Ok(Settings { columns })
    }

    fn new(settings: Settings, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.session, |_, _, cx| cx.notify()).detach();
        Self {
            settings,
            models: models.clone(),
            focus: cx.focus_handle(),
            shown: Arc::from([]),
            selection: Selection::default(),
            scratch: String::new(),
            scroll: UniformListScrollHandle::new(),
        }
    }
}

impl QueueView {
    /// The tracks of the selected rows, in queue order.
    fn selected_tracks<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Arc<Track>> {
        let state = self.models.session.read(cx);
        self.selection
            .positions()
            .filter_map(|at| state.track(&self.shown.get(at)?.item))
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        if let Some(focus) = self.selection.focus() {
            self.activate_at(focus, cx);
        }
    }

    fn remove_selected(&mut self, _: &RemoveSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let places: Vec<_> = self
            .selection
            .positions()
            .filter_map(|at| Some(self.shown.get(at)?.id))
            .collect();
        if !places.is_empty() {
            self.models
                .commands
                .send(Command::RemoveQueued { places }, cx);
        }
    }

    /// Queues the selected tracks once more, by file: the rows can come from several playlists
    /// or none.
    fn add_to_queue(&mut self, _: &AddToQueue, _: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let tracks: Arc<[_]> = self.selected_tracks(cx).cloned().collect();
        if !tracks.is_empty() {
            let command = Destination::Queue.take(String::new(), tracks);
            self.models.commands.send(command, cx);
        }
    }

    fn rows_in(&mut self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        self.sync(cx);
        let state = self.models.session.read(cx);
        range
            .filter_map(|position| {
                let queued = self.shown.get(position)?;
                let listed = Listed {
                    track: state.track(&queued.item).map(Arc::as_ref),
                    position,
                    selected: self.selection.contains(position),
                    marked: false,
                };
                let row = track_rows::track_row(
                    ("queued", position),
                    listed,
                    &self.settings.columns,
                    &mut self.scratch,
                    cx,
                );
                Some(
                    row.context_menu(|menu, _, _| {
                        track_rows::menu_items(menu)
                            .menu("Remove from queue", Box::new(RemoveSelected))
                    })
                    .into_any_element(),
                )
            })
            .collect()
    }
}

impl TrackRows for QueueView {
    /// Takes the queue as it is now, keeping the selection on the places it was on.
    fn sync(&mut self, cx: &App) {
        let now = &self.models.session.read(cx).queue;
        if Arc::ptr_eq(&self.shown, now) {
            return;
        }
        let was = std::mem::replace(&mut self.shown, Arc::clone(now));
        if self.selection.is_empty() {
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
    }

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn selection(&mut self) -> &mut Selection {
        &mut self.selection
    }

    fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    fn reveal(&self, position: usize) {
        self.scroll
            .scroll_to_item(position, ScrollStrategy::Nearest);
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        let titles = self
            .settings
            .columns
            .iter()
            .map(|column| track_rows::cell(column).child(column.title.clone()));
        let header = track_rows::header(titles, cx);
        let body = if self.shown.is_empty() {
            div()
                .flex_1()
                .p(tokens::SPACE_2)
                .text_color(cx.theme().muted_foreground)
                .child(Label::new(EMPTY))
                .into_any_element()
        } else {
            uniform_list(
                "queue-rows",
                self.shown.len(),
                cx.processor(|this, range, _, cx| this.rows_in(range, cx)),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .into_any_element()
        };
        track_rows::keyed(div().id("queue"), &self.focus, cx)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::remove_selected))
            .on_action(cx.listener(Self::add_to_queue))
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests;
