//! `filter`: the values of a key as a list; choosing one narrows what the other parts choose.

use std::rc::Rc;
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::counts;
use aeri_player::{PlayerState, Snapshot};
use aeri_script::{Fallbacks, Key, Query};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window, div, uniform_list,
};
use serde::Deserialize;

use super::add_to::{self, AddTracks, Destination, DraggedTracks};
use crate::browse::{Browse, Part, Scope};
use crate::commands::{Command, Commands};
use crate::models::Models;
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

type Counts = Vec<(Arc<str>, usize)>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    key: String,
}

pub(crate) struct Filter {
    key: Key,
    browse: Entity<Browse>,
    library: Entity<Arc<Snapshot>>,
    session: Entity<PlayerState>,
    commands: Commands,
    scroll: UniformListScrollHandle,
    values: Counts,
    /// What `values` was counted in, so that a change of the other parts is the only recount.
    counted_in: Option<(Arc<Snapshot>, Scope)>,
    chosen: Option<Arc<str>>,
    counting: Option<Task<()>>,
}

impl Widget for Filter {
    const ID: &'static str = "filter";
    type Settings = Key;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Key, SettingsError> {
        let File { key } = widget::read(table)?;
        Key::parse(&key, fallbacks).map_err(|source| SettingsError::Script { key: "key", source })
    }

    fn new(key: Key, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.browse, |this, _, cx| this.recount(cx))
            .detach();
        cx.observe(&models.library, |this, _, cx| this.recount(cx))
            .detach();
        let mut this = Self {
            key,
            browse: models.browse.clone(),
            library: models.library.clone(),
            session: models.session.clone(),
            commands: models.commands.clone(),
            scroll: UniformListScrollHandle::new(),
            values: Vec::new(),
            counted_in: None,
            chosen: None,
            counting: None,
        };
        this.recount(cx);
        this
    }
}

impl Filter {
    fn me(cx: &Context<Self>) -> Part {
        Part::Filter(cx.entity_id())
    }

    /// Counts the values again on the background executor, when what they are counted in has
    /// changed.
    fn recount(&mut self, cx: &Context<Self>) {
        let scope = self.browse.read(cx).scope_without(Self::me(cx));
        let library = Arc::clone(self.library.read(cx));
        if let Some((was, was_scope)) = &self.counted_in
            && Arc::ptr_eq(was, &library)
            && *was_scope == scope
        {
            return;
        }
        self.counted_in = Some((Arc::clone(&library), scope.clone()));
        let key = self.key.clone();
        self.counting = Some(cx.spawn(async move |this, cx| {
            let counted = cx
                .background_spawn(async move {
                    counts(&scope.of(library.tracks()), scope.query.as_ref(), &key)
                })
                .await;
            this.update(cx, |this, cx| {
                this.values = counted;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Chooses `value`, or nothing when it is `None` or already chosen.
    fn choose(&mut self, value: Option<Arc<str>>, cx: &mut Context<Self>) {
        self.chosen = value.filter(|value| self.chosen.as_ref() != Some(value));
        let query = self
            .chosen
            .as_ref()
            .map(|value| Query::equals(&self.key, value));
        let part = Self::me(cx);
        self.browse
            .update(cx, |browse, cx| browse.set(part, query, cx));
        cx.notify();
    }

    /// Sends what `command` makes of the tracks of `value`, or of `(all)` when it is `None`, once
    /// they are found. It is not chosen.
    fn send_tracks_of(
        &self,
        value: Option<&str>,
        command: impl FnOnce(Arc<[Arc<Track>]>) -> Command + 'static,
        cx: &Context<Self>,
    ) {
        let query = value.map(|value| Query::equals(&self.key, value));
        let found = self.browse.read(cx).tracks_if(Self::me(cx), query, cx);
        add_to::send_found(found, &self.commands, command, cx);
    }

    fn add(&self, value: Option<&str>, to: Destination, cx: &Context<Self>) {
        let name = playlist_name(value);
        self.send_tracks_of(value, move |tracks| to.take(name, tracks), cx);
    }

    /// How many rows the list has: `(all)` and then each value.
    const fn rows(&self) -> usize {
        self.values.len() + 1
    }

    /// A click on a value: a double click sends it to a new playlist and plays it, a single one
    /// chooses it.
    fn clicked(&mut self, value: Option<Arc<str>>, clicks: usize, cx: &mut Context<Self>) {
        if clicks == 2 {
            let name = playlist_name(value.as_deref());
            let play = |tracks| Command::SendToNewPlaylist {
                name,
                tracks,
                play: Some(0),
            };
            self.send_tracks_of(value.as_deref(), play, cx);
        } else {
            self.choose(value, cx);
        }
    }

    fn row(
        &self,
        index: usize,
        value: Option<(Arc<str>, usize)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (selected, hover, muted) =
            (theme.list_active, theme.list_hover, theme.muted_foreground);
        let key = value.as_ref().map(|(value, _)| Arc::clone(value));
        let is_chosen = is_chosen(self.chosen.as_ref(), key.as_ref());
        let (label, count) = value.map_or_else(
            || ("(all)".into(), None),
            |(value, count)| (SharedString::from(value.to_string()), Some(count)),
        );
        let session = self.session.clone();
        let view = cx.entity().downgrade();
        let choose = key.clone();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add(key.as_deref(), to, cx))
                .ok();
        });
        let tracks = DraggedTracks {
            moves_in: None,
            add: Rc::clone(&add),
        };
        let name = label.clone();
        let row = div()
            .id(("value", index))
            .w_full()
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .justify_between()
            .px(tokens::SPACE_2)
            .when(is_chosen, |row| row.bg(selected))
            .hover(move |style| style.bg(hover))
            .child(div().overflow_hidden().text_ellipsis().child(label))
            .when_some(count, |row, count| {
                row.child(
                    div()
                        .text_color(muted)
                        .text_size(tokens::TEXT_SMALL)
                        .child(count.to_string()),
                )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.clicked(choose.clone(), event.click_count(), cx);
            }));
        add_to::draggable(row, tracks, move |_| name.clone())
            .context_menu(move |menu, window, cx| {
                let add = Rc::clone(&add);
                add_to::items(menu, &session, window, cx, move |to, cx| add(to, cx))
            })
            .into_any_element()
    }
}

/// What a playlist made from `value`, or from `(all)`, is called.
fn playlist_name(value: Option<&str>) -> String {
    value.unwrap_or("Library").to_owned()
}

/// Whether a row for `key` is the chosen one. `(all)`, which has no key, is never shown chosen.
fn is_chosen(chosen: Option<&Arc<str>>, key: Option<&Arc<str>>) -> bool {
    chosen.is_some() && chosen == key
}

impl Render for Filter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.rows();
        div().size_full().child(
            uniform_list(
                "filter-values",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|index| {
                            let value = index
                                .checked_sub(1)
                                .and_then(|at| this.values.get(at).cloned());
                            this.row(index, value, cx)
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests;
