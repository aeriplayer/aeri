//! `playlist-tabs`: one tab per playlist, in the player's order (the Phase 7 brief's Step 7).
//!
//! Clicking a tab chooses which playlist the playlist view shows and leaves the active one, the
//! one whose order plays next, alone.

use aeri_layout::{Drop, Selection};
use aeri_player::{PlayerState, PlaylistId};
use aeri_script::{Fallbacks, Query};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, ClickEvent, Context, Div, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};

use crate::commands::{Command, Commands};
use crate::models::{Models, Request, Viewed, shown_playlist};
use crate::tokens;
use crate::widget::{SettingsError, Widget};

/// What a new playlist is called until it is renamed.
const NEW_NAME: &str = "New playlist";

/// What is being typed into a tab.
struct Editing {
    playlist: PlaylistId,
    what: What,
    input: Entity<InputState>,
    /// Why the text cannot be used, until it changes.
    error: Option<SharedString>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    Name,
    Query,
}

/// A tab being dragged.
#[derive(Clone)]
struct DragTab {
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

pub(crate) struct PlaylistTabs {
    session: Entity<PlayerState>,
    viewed: Entity<Viewed>,
    commands: Commands,
    fallbacks: Fallbacks,
    editing: Option<Editing>,
    confirming: Option<PlaylistId>,
    /// The playlists there were when `+` was pressed, while the new one is awaited.
    creating: Option<Vec<PlaylistId>>,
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
        cx.observe(&models.requests, |this, requests, cx| {
            if requests.read(cx).0 == Some(Request::NewPlaylist) {
                this.add(cx);
            }
        })
        .detach();
        Self {
            session: models.session.clone(),
            viewed: models.viewed.clone(),
            commands: models.commands.clone(),
            fallbacks: models.fallbacks.clone(),
            editing: None,
            confirming: None,
            creating: None,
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

    /// Shows the playlist that `+` made once it arrives, ready to be named, and drops what was
    /// being done to a playlist that is gone.
    fn session_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.ids(cx);
        if let Some(known) = &self.creating
            && let Some(new) = ids.iter().find(|id| !known.contains(id)).copied()
        {
            self.creating = None;
            self.viewed
                .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(new)));
            self.start_editing(new, What::Name, window, cx);
        }
        if self
            .editing
            .as_ref()
            .is_some_and(|e| !ids.contains(&e.playlist))
        {
            self.editing = None;
        }
        if self.confirming.is_some_and(|id| !ids.contains(&id)) {
            self.confirming = None;
        }
        cx.notify();
    }

    fn start_editing(
        &mut self,
        playlist: PlaylistId,
        what: What,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.session.read(cx);
        let Some(list) = state.playlists.iter().find(|list| list.id() == playlist) else {
            return;
        };
        let text = match what {
            What::Name => list.name().to_owned(),
            What::Query => list.query_source().unwrap_or_default().to_owned(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        cx.subscribe_in(
            &input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.commit(cx),
                InputEvent::Blur => this.cancel(playlist, cx),
                _ => {}
            },
        )
        .detach();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.editing = Some(Editing {
            playlist,
            what,
            input,
            error: None,
        });
        cx.notify();
    }

    fn cancel(&mut self, playlist: PlaylistId, cx: &mut Context<Self>) {
        if self
            .editing
            .as_ref()
            .is_some_and(|e| e.playlist == playlist)
        {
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
        let playlist = editing.playlist;
        match editing.what {
            What::Name if text.is_empty() => {
                editing.error = Some("a playlist needs a name".into());
                cx.notify();
                return;
            }
            What::Name => self.commands.send(
                Command::RenamePlaylist {
                    playlist,
                    name: text,
                },
                cx,
            ),
            What::Query => match Query::parse(&text, &self.fallbacks) {
                Ok(query) => self
                    .commands
                    .send(Command::SetQuery { playlist, query }, cx),
                Err(error) => {
                    editing.error = Some(error.to_string().into());
                    cx.notify();
                    return;
                }
            },
        }
        self.editing = None;
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        self.creating = Some(self.ids(cx));
        self.commands.send(
            Command::CreatePlaylist {
                name: NEW_NAME.to_owned(),
            },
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
            self.start_editing(playlist, What::Name, window, cx);
        } else {
            self.viewed
                .update(cx, |viewed, _| *viewed = Viewed::Playlist(Some(playlist)));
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
        if let Some(editing) = self.editing.as_ref().filter(|e| e.playlist == id) {
            Self::editing_tab(base, editing, cx)
        } else if self.confirming == Some(id) {
            Self::confirming_tab(base, tab.index, playlist.name(), cx)
        } else {
            Self::plain_tab(base, tab, playlist, cx)
        }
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
            this.start_editing(id, What::Name, window, cx);
        }))
        .item(item("Delete…", |this, id, _, cx| {
            this.confirming = Some(id);
            cx.notify();
        }));
    if auto {
        menu.item(item("Edit query…", |this, id, window, cx| {
            this.start_editing(id, What::Query, window, cx);
        }))
    } else {
        menu
    }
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
            .child(
                add.h_full()
                    .px(tokens::SPACE_3)
                    .flex()
                    .items_center()
                    .flex_1()
                    .child("+")
                    .on_click(cx.listener(|this, _, _, cx| this.add(cx)))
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
mod tests;
