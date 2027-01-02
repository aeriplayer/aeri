//! `filter`: the values of a key as a list; choosing one narrows what the other parts choose.
//! The first row, `(all)`, chooses nothing.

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
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div,
    uniform_list,
};
use serde::Deserialize;

use super::add_to::{self, AddTracks, Destination, DraggedTracks};
use super::list::{self, ListState, ListView, RowFacts, RowMenu};
use crate::actions::{Activate, SelectNext, SelectPrevious};
use crate::browse::{Browse, Part, Scope};
use crate::commands::{Command, Commands};
use crate::models::Models;
use crate::tokens;
use crate::widget::{self, Field, Kind, SettingsError, Widget};

type Counts = Vec<(Arc<str>, usize)>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    key: String,
}

/// What the filter reads from its settings.
pub(crate) struct Settings {
    key: Key,
    /// What a screen reader calls the list, after the key as it was written.
    name: SharedString,
}

pub(crate) struct Filter {
    key: Key,
    name: SharedString,
    list: ListState,
    browse: Entity<Browse>,
    library: Entity<Arc<Snapshot>>,
    session: Entity<PlayerState>,
    commands: Commands,
    scroll: UniformListScrollHandle,
    values: Counts,
    /// What `values` was counted in, so that a change of the other parts is the only recount.
    counted_in: Option<(Arc<Snapshot>, Scope)>,
    chosen: Option<Arc<str>>,
    /// The value the keys are on, `None` for `(all)`. It is held as the value and not as a
    /// row, so that a recount, which moves rows, leaves it where it is.
    current: Option<Arc<str>>,
    counting: Option<Task<()>>,
}

impl Widget for Filter {
    const ID: &'static str = "filter";
    const NAME: &'static str = "Filter";
    const DEFAULTS: &'static str = "key = '{genre}'";
    const FIELDS: &'static [Field] = &[Field {
        key: "key",
        name: "Key",
        kind: Kind::Key,
    }];
    type File = File;
    type Settings = Settings;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Settings, SettingsError> {
        let File { key: written } = widget::read::<Self>(table)?;
        let key = Key::parse(&written, fallbacks)
            .map_err(|source| SettingsError::Script { key: "key", source })?;
        // `{genre}` and `genre` are the same key, and neither is read with its braces.
        let bare = written
            .strip_prefix('{')
            .and_then(|written| written.strip_suffix('}'))
            .unwrap_or(&written);
        let name = format!("Filter by {bare}").into();
        Ok(Settings { key, name })
    }

    fn new(settings: Settings, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let Settings { key, name } = settings;
        cx.observe(&models.browse, |this, _, cx| this.recount(cx))
            .detach();
        cx.observe(&models.library, |this, _, cx| this.recount(cx))
            .detach();
        let mut this = Self {
            key,
            name,
            list: ListState::new(cx),
            browse: models.browse.clone(),
            library: models.library.clone(),
            session: models.session.clone(),
            commands: models.commands.clone(),
            scroll: UniformListScrollHandle::new(),
            values: Vec::new(),
            counted_in: None,
            chosen: None,
            current: None,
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
        let value = value.filter(|value| self.chosen.as_ref() != Some(value));
        self.set_chosen(value, cx);
    }

    /// Makes `value` what is chosen, or nothing when it is `None`.
    fn set_chosen(&mut self, value: Option<Arc<str>>, cx: &mut Context<Self>) {
        self.chosen = value;
        let query = self
            .chosen
            .as_ref()
            .map(|value| Query::equals(&self.key, value));
        let part = Self::me(cx);
        self.browse
            .update(cx, |browse, cx| browse.set(part, query, cx));
        cx.notify();
    }

    /// The value of the row at `position`, `None` for `(all)`.
    fn value_at(&self, position: usize) -> Option<Arc<str>> {
        let (value, _) = self.values.get(position.checked_sub(1)?)?;
        Some(Arc::clone(value))
    }

    /// The row of the current value, or `(all)`'s when a recount has taken the value away.
    fn current_row(&self) -> usize {
        let found = self
            .current
            .as_ref()
            .and_then(|current| self.values.iter().position(|(value, _)| value == current));
        found.map_or(0, |at| at + 1)
    }

    /// Moves `delta` rows from the current one and chooses what is there.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = self.rows() - 1;
        let to = self.current_row().saturating_add_signed(delta).min(last);
        self.go_to(to, cx);
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    /// Enter does what a double click does, to the current value.
    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        self.play(self.value_at(self.current_row()).as_deref(), cx);
    }

    /// Sends the tracks of `value`, or of `(all)`, to a new playlist and plays it.
    fn play(&self, value: Option<&str>, cx: &Context<Self>) {
        let name = playlist_name(value);
        let play = |tracks| Command::SendToNewPlaylist {
            name,
            tracks,
            play: Some(0),
        };
        self.send_tracks_of(value, play, cx);
    }

    /// The menu of `value`, or of `(all)`, which a right click and the menu keys both open.
    fn menu_of(&self, value: Option<Arc<str>>, cx: &Context<Self>) -> (AddTracks, RowMenu) {
        let view = cx.entity().downgrade();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add(value.as_deref(), to, cx))
                .ok();
        });
        let (session, items) = (self.session.clone(), Rc::clone(&add));
        let menu: RowMenu = Rc::new(move |menu, window, cx| {
            let add = Rc::clone(&items);
            add_to::items(menu, &session, window, cx, move |to, cx| add(to, cx))
        });
        (add, menu)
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
    /// chooses it. Either makes it the current one.
    fn clicked(&mut self, value: Option<Arc<str>>, clicks: usize, cx: &mut Context<Self>) {
        self.current.clone_from(&value);
        if clicks == 2 {
            self.play(value.as_deref(), cx);
        } else {
            self.choose(value, cx);
        }
    }

    fn row(
        &self,
        index: usize,
        value: Option<(Arc<str>, usize)>,
        (window, cx): list::Drawing<'_, '_, Self>,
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
        let choose = key.clone();
        let (add, menu) = self.menu_of(key, cx);
        let tracks = DraggedTracks {
            moves_in: None,
            add: Rc::clone(&add),
        };
        let dragged = label.clone();
        let facts = RowFacts {
            name: count.map_or_else(|| label.clone(), |count| format!("{label}, {count}").into()),
            position: index,
            selected: is_chosen,
        };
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
        add_to::draggable(list::row(row, self, facts, window, cx), tracks, move |_| {
            dragged.clone()
        })
        .context_menu(move |popup, window, cx| menu(popup, window, cx))
        .into_any_element()
    }
}

impl ListView for Filter {
    fn list(&self) -> &ListState {
        &self.list
    }

    fn list_mut(&mut self) -> &mut ListState {
        &mut self.list
    }

    /// The rows are the last count, which [`Filter::recount`] replaces whole.
    fn sync(&mut self, _: &App) {}

    fn len(&self) -> usize {
        self.rows()
    }

    /// Never `None`: there is always `(all)`.
    fn current(&self) -> Option<usize> {
        Some(self.current_row())
    }

    /// Unlike a click, going to the chosen value leaves it chosen, and going nowhere new
    /// chooses nothing, which would bring the selection back over a playlist on screen.
    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        self.current = self.value_at(position);
        self.reveal(position);
        if self.chosen != self.current {
            self.set_chosen(self.current.clone(), cx);
        }
        cx.notify();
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

    fn menu(&self, cx: &Context<Self>) -> Option<RowMenu> {
        Some(self.menu_of(self.value_at(self.current_row()), cx).1)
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = uniform_list(
            "filter-values",
            self.rows(),
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                range
                    .map(|index| {
                        let value = index
                            .checked_sub(1)
                            .and_then(|at| this.values.get(at).cloned());
                        this.row(index, value, (window, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let element = div().id("filter").size_full().child(rows);
        list::keyed(element, self, "Filter", self.name.clone(), (window, cx))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::activate))
    }
}

#[cfg(test)]
mod keyboard_tests;
#[cfg(test)]
mod tests;
