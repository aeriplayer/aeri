//! `playlist-tabs`: one tab per playlist, in the player's order.
//!
//! Clicking a tab chooses which playlist the playlist view shows and leaves the active one, the
//! one whose order plays next, alone. `+` opens a menu of the playlists that can be made or
//! imported, and a tab's menu can export its playlist. Files and dragged tracks dropped on a tab
//! are added to its playlist; files on `+` or the empty part of the strip make new ones.
//!
//! The tabs are the [`list`] laid out sideways: Left and Right show a playlist, Enter renames it
//! and the menu keys open its tab's menu. Escape abandons what is being typed or asked.
//!
//! Tabs that do not fit scroll under the wheel, and `+` stays after them. The tab that is shown,
//! typed into or asked in is scrolled into view when it becomes so, changes its place or
//! changes what it says, and not otherwise, which leaves the strip where the wheel put it.

use std::rc::Rc;

use aeri_layout::{Drop, Selection};
use aeri_player::{PlayerState, PlaylistId};
use aeri_script::{Fallbacks, Query};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, ExternalPaths,
    InteractiveElement, IntoElement, KeyBinding, ParentElement as _, Render, Role, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
    px,
};

use super::add_to::{Destination, DraggedTracks};
use super::list::{self, Drawing, Layout, ListState, ListView, RowFacts, RowMenu};
use super::{DragPreview, control};
use crate::actions::{Activate, SelectNext, SelectPrevious};
use crate::browse::Browse;
use crate::commands::{Command, Commands, LastError, NEW_AUTOPLAYLIST, NEW_PLAYLIST};
use crate::file_drop::{self, Onto};
use crate::models::{Models, Request, Viewed, shown_playlist};
use crate::playlist_files;
use crate::tokens;
use crate::widget::{Field, NoSettings, SettingsError, Widget};

/// The keymap context of the whole strip.
const CONTEXT: &str = "PlaylistTabs";

/// Ends what is being typed into a tab, or asked in one, with nothing changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_tabs, no_json)]
struct Abandon;

/// The tabs' own built-in keys.
pub(crate) fn bindings() -> [KeyBinding; 1] {
    [KeyBinding::new("escape", Abandon, Some(CONTEXT))]
}

/// What is being typed into a tab.
struct Editing {
    target: Target,
    input: Entity<InputState>,
    /// Why the text cannot be used, until it changes.
    error: Option<SharedString>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// A playlist's name.
    Name(PlaylistId),
    /// The query of an autoplaylist.
    Query(PlaylistId),
    /// The query of an autoplaylist that is not made yet, in a tab of its own after the others.
    NewQuery,
}

impl Target {
    /// The playlist being edited, when it exists.
    const fn playlist(self) -> Option<PlaylistId> {
        match self {
            Self::Name(playlist) | Self::Query(playlist) => Some(playlist),
            Self::NewQuery => None,
        }
    }
}

/// A tab being dragged.
#[derive(Clone)]
struct DragTab {
    playlist: PlaylistId,
}

pub(crate) struct PlaylistTabs {
    session: Entity<PlayerState>,
    viewed: Entity<Viewed>,
    browse: Entity<Browse>,
    commands: Commands,
    error: Entity<LastError>,
    fallbacks: Fallbacks,
    editing: Option<Editing>,
    confirming: Option<PlaylistId>,
    /// A playlist that was made, until the state has it and its name can be edited.
    unnamed: Option<PlaylistId>,
    list: ListState,
    /// The playlists in tab order, as last synced.
    order: Vec<PlaylistId>,
    /// The playlist shown, whose tab is the current one, as last synced.
    shown: Option<PlaylistId>,
    /// Scrolls the tabs, whose children are one for each playlist, in tab order.
    scroll: ScrollHandle,
    /// The tab shown, and the one typed into or asked in, as last drawn.
    drawn: [Option<Drawn>; 2],
}

/// What of a tab, when it changes, may leave it out of view.
#[derive(Clone, PartialEq, Eq)]
struct Drawn {
    playlist: PlaylistId,
    index: usize,
    /// What the tab says, which its width follows.
    says: SharedString,
}

impl Widget for PlaylistTabs {
    const ID: &'static str = "playlist-tabs";
    const NAME: &'static str = "Playlist tabs";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.viewed, |_, _, cx| cx.notify()).detach();
        cx.observe_in(&models.session, window, |this, _, window, cx| {
            this.session_changed(window, cx);
        })
        .detach();
        cx.observe_in(&models.made, window, |this, made, window, cx| {
            this.unnamed = *made.read(cx);
            this.name_made(window, cx);
        })
        .detach();
        cx.observe(&models.requests, |this, requests, cx| {
            if requests.read(cx).0 == Some(Request::NewPlaylist) {
                this.add(cx);
            }
        })
        .detach();
        Self {
            session: models.session.clone(),
            viewed: models.viewed.clone(),
            browse: models.browse.clone(),
            commands: models.commands.clone(),
            error: models.error.clone(),
            fallbacks: models.fallbacks.clone(),
            editing: None,
            confirming: None,
            unnamed: None,
            list: ListState::new(cx),
            order: Vec::new(),
            shown: None,
            scroll: ScrollHandle::new(),
            drawn: [None, None],
        }
    }
}

impl PlaylistTabs {
    /// The playlist ids, in tab order.
    fn ids(&self, cx: &App) -> Vec<PlaylistId> {
        self.session
            .read(cx)
            .playlists
            .iter()
            .map(|playlist| playlist.id())
            .collect()
    }

    /// Opens the name of the playlist that was made, once the state has it.
    fn name_made(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(made) = self.unnamed
            && self.ids(cx).contains(&made)
        {
            self.unnamed = None;
            self.start_editing(Target::Name(made), window, cx);
        }
    }

    /// Drops what was being done to a playlist that is gone, and names one that has arrived.
    fn session_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.ids(cx);
        let held = self.list.focus_handle().contains_focused(window, cx);
        let was_busy = self.editing.is_some() || self.confirming.is_some();
        if self
            .editing
            .as_ref()
            .and_then(|e| e.target.playlist())
            .is_some_and(|id| !ids.contains(&id))
        {
            self.editing = None;
        }
        if self.confirming.is_some_and(|id| !ids.contains(&id)) {
            self.confirming = None;
        }
        // The box or the button that had the focus is gone with its playlist.
        if held && was_busy && self.editing.is_none() && self.confirming.is_none() {
            self.focus_tabs(window, cx);
        }
        self.name_made(window, cx);
        cx.notify();
    }

    fn start_editing(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let playlists = &self.session.read(cx).playlists;
        let list = target
            .playlist()
            .and_then(|id| playlists.iter().find(|list| list.id() == id));
        let text = match (target, list) {
            (Target::Name(_), Some(list)) => list.name().to_owned(),
            (Target::Query(_), Some(list)) => list.query_source().unwrap_or_default().to_owned(),
            (Target::NewQuery, _) => String::new(),
            (Target::Name(_) | Target::Query(_), None) => return,
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        cx.subscribe_in(
            &input,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.commit(cx);
                    if this.editing.is_none() {
                        this.focus_tabs(window, cx);
                    }
                }
                InputEvent::Blur => this.cancel(target, cx),
                _ => {}
            },
        )
        .detach();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.confirming = None;
        self.editing = Some(Editing {
            target,
            input,
            error: None,
        });
        cx.notify();
    }

    fn cancel(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.editing.as_ref().is_some_and(|e| e.target == target) {
            self.editing = None;
            cx.notify();
        }
    }

    fn focus_tabs(&self, window: &mut Window, cx: &mut App) {
        self.list.focus_handle().focus(window, cx);
    }

    fn abandon(&mut self, _: &Abandon, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() && self.confirming.is_none() {
            cx.propagate();
            return;
        }
        self.editing = None;
        self.confirming = None;
        self.focus_tabs(window, cx);
        cx.notify();
    }

    /// Shows the tab after the current one, or before it when `forward` is not set.
    fn step(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.list.focus_handle().is_focused(window) {
            cx.propagate();
            return;
        }
        self.sync(cx);
        let Some(current) = self.current() else {
            return;
        };
        let to = if forward {
            current + 1
        } else {
            current.saturating_sub(1)
        };
        self.go_to(to, cx);
    }

    fn rename_current(&mut self, _: &Activate, window: &mut Window, cx: &mut Context<Self>) {
        if !self.list.focus_handle().is_focused(window) {
            cx.propagate();
            return;
        }
        self.sync(cx);
        if let Some(shown) = self.shown {
            self.start_editing(Target::Name(shown), window, cx);
        }
    }

    /// Scrolls to the tab that has just been shown, typed into or asked in, has moved or says
    /// something else.
    fn follow(&mut self, cx: &App) {
        let asked = self
            .editing
            .as_ref()
            .and_then(|editing| editing.target.playlist())
            .or(self.confirming);
        let state = self.session.read(cx);
        let tabs = tab_states(state, self.shown);
        // The one asked in comes last, so that it wins where the two are apart.
        let now = [self.shown, asked].map(|playlist| {
            let (list, tab) = state
                .playlists
                .iter()
                .zip(&tabs)
                .find(|(list, _)| Some(list.id()) == playlist)?;
            Some(Drawn {
                playlist: list.id(),
                index: tab.index,
                says: tab.spoken(list),
            })
        });
        for (now, before) in now.iter().zip(&self.drawn) {
            if let Some(tab) = now.as_ref().filter(|_| now != before) {
                self.reveal(tab.index);
            }
        }
        self.drawn = now;
    }

    fn show(&mut self, playlist: PlaylistId, cx: &mut Context<Self>) {
        self.viewed
            .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(playlist)));
        self.browse.update(cx, |browse, _| browse.keep_view());
        self.shown = Some(playlist);
        cx.notify();
    }

    /// Moves the tab of `playlist` one place, as a drag would.
    fn move_one(&self, playlist: PlaylistId, forward: bool, cx: &mut Context<Self>) {
        let Some(at) = self.ids(cx).iter().position(|id| *id == playlist) else {
            return;
        };
        let onto = if forward {
            Some(at + 2)
        } else {
            at.checked_sub(1)
        };
        if let Some(onto) = onto.filter(|&onto| onto <= self.ids(cx).len()) {
            self.dropped(&DragTab { playlist }, onto, cx);
        }
    }

    /// Sends what was typed, or says why it cannot be.
    fn commit(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        let text = editing.input.read(cx).value().trim().to_owned();
        let command = match editing.target {
            Target::Name(_) if text.is_empty() => Err("a playlist needs a name".into()),
            Target::Name(playlist) => Ok(Command::RenamePlaylist {
                playlist,
                name: text,
            }),
            Target::Query(playlist) => Query::parse(&text, &self.fallbacks)
                .map(|query| Command::SetQuery { playlist, query })
                .map_err(|error| error.to_string().into()),
            Target::NewQuery => Query::parse(&text, &self.fallbacks)
                .map(|query| Command::CreateAutoplaylist {
                    name: NEW_AUTOPLAYLIST.to_owned(),
                    query,
                })
                .map_err(|error| error.to_string().into()),
        };
        match command {
            Ok(command) => {
                self.commands.send(command, cx);
                self.editing = None;
            }
            Err(error) => editing.error = Some(error),
        }
        cx.notify();
    }

    fn add(&self, cx: &mut Context<Self>) {
        self.commands.send(
            Command::CreatePlaylist {
                name: NEW_PLAYLIST.to_owned(),
            },
            cx,
        );
    }

    fn export(&self, playlist: PlaylistId, cx: &Context<Self>) {
        let playlists = &self.session.read(cx).playlists;
        let Some(name) = playlists
            .iter()
            .find(|list| list.id() == playlist)
            .map(|list| list.name().to_owned())
        else {
            return;
        };
        playlist_files::export(
            self.commands.clone(),
            self.error.clone(),
            playlist,
            &name,
            cx,
        );
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(playlist) = self.confirming.take() {
            self.commands.send(Command::DeletePlaylist { playlist }, cx);
            cx.notify();
        }
    }

    /// The dragged tab dropped just before the tab at `at`, which is the length for the end.
    fn dropped(&self, drag: &DragTab, at: usize, cx: &mut Context<Self>) {
        let ids = self.ids(cx);
        let Some(from) = ids.iter().position(|id| *id == drag.playlist) else {
            return;
        };
        let mut moving = Selection::default();
        moving.click(from);
        let before = match moving.drop_before(at, ids.len()) {
            Drop::Nothing => return,
            Drop::Before(at) => Some(ids[at]),
            Drop::End => None,
        };
        self.commands.send(
            Command::MovePlaylistBefore {
                playlist: drag.playlist,
                before,
            },
            cx,
        );
    }

    fn clicked(
        &mut self,
        playlist: PlaylistId,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.click_count() == 2 {
            self.start_editing(Target::Name(playlist), window, cx);
        } else {
            self.show(playlist, cx);
        }
    }

    fn tab(
        &self,
        tab: Tab,
        playlist: &aeri_player::Playlist,
        (window, cx): Drawing<'_, '_, Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (accent, tint) = (theme.primary, theme.list_active);
        let base = div()
            .id(("tab", tab.index))
            .flex_none()
            .h_full()
            .px(tokens::SPACE_2)
            .flex()
            .items_center()
            .gap(px(4.0))
            .border_b_2()
            .border_color(if tab.shown {
                accent
            } else {
                gpui_kit::transparent_black()
            })
            .when(tab.shown, |tab| tab.bg(tint));
        #[cfg(test)]
        let base = base.debug_selector(|| format!("tab-{}", tab.index));
        let facts = RowFacts {
            name: tab.spoken(playlist),
            position: tab.index,
            selected: tab.shown,
        };
        let base = list::row(base, self, facts, window, cx);
        let id = playlist.id();
        let base = if playlist.is_autoplaylist() {
            base
        } else {
            let end = Onto::Playlist {
                playlist: id,
                before: None,
            };
            tracks_target(self.files_target(base, end), id)
        };
        if let Some(editing) = self
            .editing
            .as_ref()
            .filter(|e| e.target.playlist() == Some(id))
        {
            Self::editing_tab(base, editing, cx)
        } else if self.confirming == Some(id) {
            Self::confirming_tab(base, tab.index, playlist.name(), cx)
        } else {
            self.plain_tab(base, tab, playlist, cx)
        }
    }

    /// `element` as a place to drop files, which go `onto`.
    fn files_target<E: InteractiveElement>(&self, element: E, onto: Onto) -> E {
        let element =
            element.drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target));
        file_drop::target(element, onto, &self.commands)
    }

    fn editing_tab(base: Stateful<Div>, editing: &Editing, cx: &Context<Self>) -> AnyElement {
        let danger = cx.theme().danger;
        let name = match editing.target {
            Target::Name(_) => "Playlist name",
            Target::Query(_) => "Query of the autoplaylist",
            Target::NewQuery => "Query of the new autoplaylist",
        };
        // A box has no description a screen reader would read, so its name carries the error.
        let name = editing.error.as_ref().map_or_else(
            || SharedString::from(name),
            |error| format!("{name}: {error}").into(),
        );
        base.child(
            div()
                .w(px(160.0))
                .child(Input::new(&editing.input).aria_label(name)),
        )
        .when_some(editing.error.clone(), |tab, error| {
            tab.child(
                div()
                    .id("tab-error")
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .text_color(danger)
                    .text_size(tokens::TEXT_SMALL)
                    .child(error),
            )
        })
        .into_any_element()
    }

    fn confirming_tab(
        base: Stateful<Div>,
        index: usize,
        name: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let danger = cx.theme().danger;
        base.child(Label::new(format!("Delete “{name}”?")).id(("delete-question", index)))
            .child(control(
                Button::new(("delete", index))
                    .label("Delete")
                    .accessibility_label(format!("Delete “{name}”"))
                    .ghost()
                    .small()
                    .text_color(danger)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_delete(cx);
                        this.focus_tabs(window, cx);
                    })),
            ))
            .child(control(
                Button::new(("keep", index))
                    .label("Keep")
                    .accessibility_label(format!("Keep “{name}”"))
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirming = None;
                        this.focus_tabs(window, cx);
                        cx.notify();
                    })),
            ))
            .into_any_element()
    }

    fn plain_tab(
        &self,
        base: Stateful<Div>,
        tab: Tab,
        playlist: &aeri_player::Playlist,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = playlist.id();
        let auto = playlist.is_autoplaylist();
        let name = SharedString::from(playlist.name().to_owned());
        let theme = cx.theme();
        let (accent, muted) = (theme.primary, theme.muted_foreground);
        let view = cx.entity().downgrade();
        let index = tab.index;
        let place = Place {
            first: index == 0,
            last: index + 1 == self.order.len(),
        };
        let dragged = name.clone();
        base.when(tab.active, |tab| {
            tab.child(div().text_color(accent).child("●"))
        })
        .child(div().when(auto, gpui_kit::Styled::italic).child(name))
        .when(auto, |tab| {
            tab.child(
                div()
                    .text_color(muted)
                    .text_size(tokens::TEXT_SMALL)
                    .child("auto"),
            )
        })
        .on_click(cx.listener(move |this, event, window, cx| {
            this.clicked(id, event, window, cx);
        }))
        .on_drag(DragTab { playlist: id }, move |_, _, _, cx| {
            let label = dragged.clone();
            cx.new(|_| DragPreview(label))
        })
        .drag_over::<DragTab>(|style, _, _, cx| style.border_l_2().border_color(cx.theme().primary))
        .on_drop(cx.listener(move |this, drag: &DragTab, _, cx| {
            this.dropped(drag, index, cx);
        }))
        .context_menu(move |menu, _, _| tab_menu(menu, &view, id, auto, place))
        .into_any_element()
    }
}

/// `element` as a place to drop tracks dragged from a list, which are added to `playlist`.
fn tracks_target<E: InteractiveElement>(element: E, playlist: PlaylistId) -> E {
    element
        .drag_over::<DraggedTracks>(|style, _, _, cx| style.bg(cx.theme().drop_target))
        .on_drop(move |dragged: &DraggedTracks, _, cx| {
            (dragged.add)(Destination::Playlist(playlist), cx);
        })
}

/// Where a tab is, and how it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tab {
    index: usize,
    /// The playlist the playlist view shows.
    shown: bool,
    /// The playlist whose order plays next.
    active: bool,
}

impl Tab {
    /// What a screen reader calls this tab of `playlist`; that it is shown, it is told apart.
    fn spoken(self, playlist: &aeri_player::Playlist) -> SharedString {
        let mut name = playlist.name().to_owned();
        if playlist.is_autoplaylist() {
            name.push_str(", autoplaylist");
        }
        if self.active {
            name.push_str(", plays next");
        }
        name.into()
    }
}

/// Which ways a tab cannot move.
#[derive(Clone, Copy)]
struct Place {
    first: bool,
    last: bool,
}

/// How each playlist's tab stands: which one the playlist view shows, and which one plays next.
fn tab_states(state: &PlayerState, shown: Option<PlaylistId>) -> Vec<Tab> {
    state
        .playlists
        .iter()
        .enumerate()
        .map(|(index, playlist)| Tab {
            index,
            shown: shown == Some(playlist.id()),
            active: state.active == Some(playlist.id()),
        })
        .collect()
}

/// The context menu of the tab of `playlist`.
fn tab_menu(
    menu: PopupMenu,
    view: &WeakEntity<PlaylistTabs>,
    playlist: PlaylistId,
    auto: bool,
    place: Place,
) -> PopupMenu {
    let item =
        |label: &'static str,
         what: fn(&mut PlaylistTabs, PlaylistId, &mut Window, &mut Context<PlaylistTabs>)| {
            let view = view.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                view.update(cx, |this, cx| what(this, playlist, window, cx))
                    .ok();
            })
        };
    let menu = menu
        .item(item("Rename", |this, id, window, cx| {
            this.start_editing(Target::Name(id), window, cx);
        }))
        .item(item("Delete…", |this, id, _, cx| {
            this.confirming = Some(id);
            cx.notify();
        }));
    let menu = if auto {
        menu.item(item("Edit query…", |this, id, window, cx| {
            this.start_editing(Target::Query(id), window, cx);
        }))
    } else {
        menu
    };
    menu.item(
        item("Move left", |this, id, _, cx| this.move_one(id, false, cx)).disabled(place.first),
    )
    .item(item("Move right", |this, id, _, cx| this.move_one(id, true, cx)).disabled(place.last))
    .item(item("Export playlist…", |this, id, _, cx| {
        this.export(id, cx);
    }))
}

/// The menu of `+`.
fn add_menu(menu: PopupMenu, view: &WeakEntity<PlaylistTabs>) -> PopupMenu {
    let item =
        |label: &'static str,
         what: fn(&mut PlaylistTabs, &mut Window, &mut Context<PlaylistTabs>)| {
            let view = view.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                view.update(cx, |this, cx| what(this, window, cx)).ok();
            })
        };
    menu.item(item("New playlist", |this, _, cx| this.add(cx)))
        .item(item("New autoplaylist…", |this, window, cx| {
            this.start_editing(Target::NewQuery, window, cx);
        }))
        .item(item("Import playlist…", |this, _, cx| {
            playlist_files::import(this.commands.clone(), this.error.clone(), cx);
        }))
}

impl ListView for PlaylistTabs {
    const LAYOUT: Layout = Layout::Tabs;

    fn list(&self) -> &ListState {
        &self.list
    }

    fn list_mut(&mut self) -> &mut ListState {
        &mut self.list
    }

    fn sync(&mut self, cx: &App) {
        let state = self.session.read(cx);
        self.shown = shown_playlist(state, *self.viewed.read(cx));
        self.order = self.ids(cx);
    }

    fn len(&self) -> usize {
        self.order.len()
    }

    fn current(&self) -> Option<usize> {
        self.order.iter().position(|id| Some(*id) == self.shown)
    }

    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        if let Some(&playlist) = self.order.get(position) {
            self.show(playlist, cx);
            self.reveal(position);
        }
    }

    fn reveal(&self, position: usize) {
        self.scroll.scroll_to_item(position);
    }

    /// All the tabs are one page.
    fn page_from(&self, _: usize, forward: bool) -> usize {
        if forward { usize::MAX } else { 0 }
    }

    fn menu(&self, cx: &Context<Self>) -> Option<RowMenu> {
        let view = cx.entity().downgrade();
        let playlists = &self.session.read(cx).playlists;
        let shown = playlists
            .iter()
            .enumerate()
            .find(|(_, list)| Some(list.id()) == self.shown);
        shown.map(|(at, list)| {
            let (id, auto) = (list.id(), list.is_autoplaylist());
            let place = Place {
                first: at == 0,
                last: at + 1 == playlists.len(),
            };
            let menu: RowMenu = Rc::new(move |menu, _, _| tab_menu(menu, &view, id, auto, place));
            menu
        })
    }
}

impl Render for PlaylistTabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        self.follow(cx);
        let state = self.session.read(cx).clone();
        let tabs: Vec<_> = state
            .playlists
            .iter()
            .zip(tab_states(&state, self.shown))
            .map(|(playlist, tab)| self.tab(tab, playlist, (window, cx)))
            .collect();
        let new_query = self
            .editing
            .as_ref()
            .filter(|editing| editing.target == Target::NewQuery)
            .map(|editing| {
                let base = div()
                    .id("new-autoplaylist")
                    .h_full()
                    .px(tokens::SPACE_2)
                    .flex()
                    .items_center()
                    .gap(px(4.0));
                Self::editing_tab(base, editing, cx)
            });
        let view = cx.entity().downgrade();
        let menu = div().flex_none();
        #[cfg(test)]
        let menu = menu.debug_selector(|| "add-menu".to_owned());
        let menu = self.files_target(menu, Onto::NewPlaylists).child(control(
            Button::new("add-menu")
                .label("+")
                .accessibility_label("Add playlist")
                .ghost()
                .dropdown_menu(move |menu, _, _| add_menu(menu, &view)),
        ));
        let strip = div()
            .id("tab-strip")
            .h_full()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            .children(tabs);
        #[cfg(test)]
        let strip = strip.debug_selector(|| "tab-strip".to_owned());
        let list = list::keyed(
            div().id("playlists"),
            self,
            "Tabs",
            "Playlists".into(),
            (window, cx),
        )
        .h_full()
        .min_w_0()
        .flex()
        .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
            this.step(false, window, cx);
        }))
        .on_action(cx.listener(|this, _: &SelectNext, window, cx| {
            this.step(true, window, cx);
        }))
        .on_action(cx.listener(Self::rename_current))
        .child(strip);
        let theme = cx.theme();
        let count = self.order.len();
        let add = div().id("add-playlist");
        #[cfg(test)]
        let add = add.debug_selector(|| "add-playlist".to_owned());
        div()
            .size_full()
            .flex()
            .items_center()
            .bg(theme.table_head)
            .border_b_1()
            .border_color(theme.border)
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::abandon))
            .child(list)
            .children(new_query)
            .child(menu)
            .child(
                self.files_target(add, Onto::NewPlaylists)
                    .h_full()
                    .flex_1()
                    .drag_over::<DragTab>(|style, _, _, cx| {
                        style.border_l_2().border_color(cx.theme().primary)
                    })
                    .on_drop(cx.listener(move |this, drag: &DragTab, _, cx| {
                        this.dropped(drag, count, cx);
                    })),
            )
    }
}

#[cfg(test)]
mod drag_tests;
#[cfg(test)]
mod key_tests;
#[cfg(test)]
mod tests;
