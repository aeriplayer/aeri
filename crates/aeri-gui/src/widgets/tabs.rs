//! `playlist-tabs`: one tab per playlist, in the player's order.
//!
//! Clicking a tab chooses which playlist the playlist view shows and leaves the active one, the
//! one whose order plays next, alone. `+` opens a menu of the playlists that can be made or
//! imported, and a tab's menu can export its playlist. Files and dragged tracks dropped on a tab
//! are added to its playlist; files on `+` or the empty part of the strip make new ones.

use aeri_layout::{Drop, Selection};
use aeri_player::{PlayerState, PlaylistId};
use aeri_script::{Fallbacks, Query};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, ClickEvent, Context, Div, Entity, ExternalPaths,
    InteractiveElement, IntoElement, ParentElement as _, Render, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};

use super::add_to::{Destination, DraggedTracks};
use super::{DragPreview, control};
use crate::browse::Browse;
use crate::commands::{Command, Commands, LastError, NEW_AUTOPLAYLIST, NEW_PLAYLIST};
use crate::file_drop::{self, Onto};
use crate::models::{Models, Request, Viewed, shown_playlist};
use crate::playlist_files;
use crate::tokens;
use crate::widget::{SettingsError, Widget};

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
}

impl Widget for PlaylistTabs {
    const ID: &'static str = "playlist-tabs";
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
        }
    }
}

impl PlaylistTabs {
    /// The playlist ids, in tab order.
    fn ids(&self, cx: &gpui_kit::App) -> Vec<PlaylistId> {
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
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.commit(cx),
                InputEvent::Blur => this.cancel(target, cx),
                _ => {}
            },
        )
        .detach();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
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
            self.viewed
                .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(playlist)));
            self.browse.update(cx, |browse, _| browse.keep_view());
        }
    }

    fn tab(&self, tab: Tab, playlist: &aeri_player::Playlist, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (accent, tint) = (theme.primary, theme.list_active);
        let base = div()
            .id(("tab", tab.index))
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
            Self::plain_tab(base, tab, playlist, cx)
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
        base.child(div().w(px(160.0)).child(Input::new(&editing.input)))
            .when_some(editing.error.clone(), |tab, error| {
                tab.child(
                    div()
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
        base.child(format!("Delete “{name}”?"))
            .child(
                div()
                    .id(("delete", index))
                    .px(tokens::SPACE_2)
                    .text_color(danger)
                    .child("Delete")
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(cx))),
            )
            .child(
                div()
                    .id(("keep", index))
                    .px(tokens::SPACE_2)
                    .child("Keep")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirming = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn plain_tab(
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
        .context_menu(move |menu, _, _| tab_menu(menu, &view, id, auto))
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
    menu.item(item("Export playlist…", |this, id, _, cx| {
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

impl Render for PlaylistTabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.session.read(cx).clone();
        let shown = shown_playlist(&state, *self.viewed.read(cx));
        let tabs: Vec<_> = state
            .playlists
            .iter()
            .zip(tab_states(&state, shown))
            .map(|(playlist, tab)| self.tab(tab, playlist, cx))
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
                .ghost()
                .dropdown_menu(move |menu, _, _| add_menu(menu, &view)),
        ));
        let theme = cx.theme();
        let count = tabs.len();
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
            .children(tabs)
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
mod tests;
