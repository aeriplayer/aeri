//! `library-tree`: the library grouped level by level, each level opened when asked for, so a library of 100,000 tracks does not build every leaf.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use aeri_core::Track;
use aeri_layout::{TreeNode, Values, counts, path_query, visible};
use aeri_player::{PlayerState, Snapshot};
use aeri_script::{Fallbacks, Key};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, UniformListScrollHandle, Window, div, px, uniform_list,
};
use serde::Deserialize;

use super::add_to::{self, AddTracks, Destination, DraggedTracks};
use crate::browse::{Browse, Part};
use crate::commands::{Command, Commands};
use crate::models::Models;
use crate::tokens;
use crate::widget::{self, SettingsError, Widget};

type Path = Vec<Arc<str>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    levels: Vec<String>,
}

pub(crate) struct LibraryTree {
    levels: Vec<Key>,
    browse: Entity<Browse>,
    library: Entity<Arc<Snapshot>>,
    session: Entity<PlayerState>,
    commands: Commands,
    scroll: UniformListScrollHandle,
    roots: Values,
    below: HashMap<Path, Values>,
    open: HashSet<Path>,
    chosen: Option<Path>,
    /// The counts being found, by the node they are for; dropping one cancels it.
    counting: HashMap<Path, Task<()>>,
    counting_roots: Option<Task<()>>,
}

impl Widget for LibraryTree {
    const ID: &'static str = "library-tree";
    type Settings = Vec<Key>;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Vec<Key>, SettingsError> {
        let File { levels } = widget::read(table)?;
        if levels.is_empty() {
            return Err(super::invalid(
                "`levels` needs at least one level".to_owned(),
            ));
        }
        levels
            .iter()
            .map(|level| {
                Key::parse(level, fallbacks).map_err(|source| SettingsError::Script {
                    key: "levels",
                    source,
                })
            })
            .collect()
    }

    fn new(levels: Vec<Key>, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.library, |this, _, cx| this.reload(cx))
            .detach();
        cx.observe(&models.browse, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            levels,
            browse: models.browse.clone(),
            library: models.library.clone(),
            session: models.session.clone(),
            commands: models.commands.clone(),
            scroll: UniformListScrollHandle::new(),
            roots: Vec::new(),
            below: HashMap::new(),
            open: HashSet::new(),
            chosen: None,
            counting: HashMap::new(),
            counting_roots: None,
        };
        this.reload(cx);
        this
    }
}

impl LibraryTree {
    /// Counts the first level again, and then what is open, when the library has changed. What
    /// is open stays shown until it is counted again; what is closed is forgotten.
    fn reload(&mut self, cx: &Context<Self>) {
        self.below.retain(|path, _| self.open.contains(path));
        self.counting.clear();
        let library = Arc::clone(self.library.read(cx));
        let key = self.levels[0].clone();
        self.counting_roots = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { counts(library.tracks(), None, &key) })
                .await;
            this.update(cx, |this, cx| {
                this.roots = found;
                // A node closed since the library changed still holds what it held before.
                this.below.retain(|path, _| this.open.contains(path));
                // What was open is counted again, now that the library is as it is.
                let open: Vec<Path> = this.open.iter().cloned().collect();
                for path in open {
                    this.count_below(path, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Counts the level below `path` among the tracks that `path` holds, on the background
    /// executor.
    fn count_below(&mut self, path: Path, cx: &Context<Self>) {
        let Some(key) = self.levels.get(path.len()).cloned() else {
            return;
        };
        let Some(scope) = path_query(&self.levels, &path) else {
            return;
        };
        let library = Arc::clone(self.library.read(cx));
        let for_path = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { counts(library.tracks(), Some(&scope), &key) })
                .await;
            this.update(cx, |this, cx| {
                this.below.insert(for_path.clone(), found);
                this.counting.remove(&for_path);
                cx.notify();
            })
            .ok();
        });
        self.counting.insert(path, task);
    }

    fn toggle(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.open.remove(path) {
            self.open.insert(path.clone());
            if !self.below.contains_key(path) {
                self.count_below(path.clone(), cx);
            }
        }
        cx.notify();
    }

    fn choose(&mut self, path: Option<Path>, cx: &mut Context<Self>) {
        let query = path
            .as_ref()
            .and_then(|path| path_query(&self.levels, path));
        self.chosen = path;
        self.browse
            .update(cx, |browse, cx| browse.set(Part::Tree, query, cx));
        cx.notify();
    }

    fn is_chosen(&self, path: &Path) -> bool {
        self.chosen.as_ref() == Some(path)
    }

    /// Sends what `command` makes of the tracks of the node at `path`, once they are found. The
    /// node is not chosen.
    fn send_tracks_of(
        &self,
        path: &Path,
        command: impl FnOnce(Arc<[Arc<Track>]>) -> Command + 'static,
        cx: &App,
    ) {
        let query = path_query(&self.levels, path);
        let found = self.browse.read(cx).tracks_if(Part::Tree, query, cx);
        add_to::send_found(found, &self.commands, command, cx);
    }

    fn add(&self, path: &Path, to: Destination, cx: &App) {
        let name = node_name(path);
        self.send_tracks_of(path, move |tracks| to.take(name, tracks), cx);
    }

    /// A click on `node`: a double click sends it to a new playlist and plays it, a single one
    /// chooses it.
    fn clicked(&mut self, node: &TreeNode, clicks: usize, cx: &mut Context<Self>) {
        if clicks == 2 {
            let name = node_name(&node.path);
            let play = |tracks| Command::SendToNewPlaylist {
                name,
                tracks,
                play: Some(0),
            };
            self.send_tracks_of(&node.path, play, cx);
        } else {
            self.choose(Some(node.path.clone()), cx);
        }
    }

    fn row(&self, index: usize, node: &TreeNode, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (selected, hover, muted) =
            (theme.list_active, theme.list_hover, theme.muted_foreground);
        let is_chosen = self.is_chosen(&node.path);
        let depth = f32::from(u16::try_from(node.depth).unwrap_or(u16::MAX));
        let label = SharedString::from(
            node.path
                .last()
                .map_or_else(String::new, ToString::to_string),
        );
        let view = cx.entity().downgrade();
        let session = self.session.clone();
        let (for_click, for_arrow, for_add) = (node.clone(), node.path.clone(), node.path.clone());
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add(&for_add, to, cx)).ok();
        });
        let tracks = DraggedTracks {
            moves_in: None,
            add: Rc::clone(&add),
        };
        let name = SharedString::from(node_name(&node.path));
        let arrow = arrow(node);
        let row = div()
            .id(("node", index))
            .w_full()
            .h(tokens::ROW_HEIGHT)
            .flex()
            .items_center()
            .pl(px(14.0_f32.mul_add(depth, 8.0)))
            .pr(tokens::SPACE_2)
            .when(is_chosen, |row| row.bg(selected))
            .hover(move |style| style.bg(hover))
            .child(
                div()
                    .id(("arrow", index))
                    .w(px(14.0))
                    .text_color(muted)
                    .child(arrow)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle(&for_arrow, cx);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(label),
            )
            .child(
                div()
                    .text_color(muted)
                    .text_size(tokens::TEXT_SMALL)
                    .child(node.count.to_string()),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.clicked(&for_click, event.click_count(), cx);
            }));
        add_to::draggable(row, tracks, move |_| name.clone())
            .context_menu(move |menu, window, cx| {
                let add = Rc::clone(&add);
                add_to::items(menu, &session, window, cx, move |to, cx| add(to, cx))
            })
            .into_any_element()
    }
}

/// The arrow before a node's name: none when there is nothing below it, otherwise whether it is
/// open.
const fn arrow(node: &TreeNode) -> &'static str {
    if !node.openable {
        ""
    } else if node.open {
        "▾"
    } else {
        "▸"
    }
}

/// What a playlist made from a node is called: the node's own value and the ones above it.
fn node_name(path: &[Arc<str>]) -> String {
    path.iter()
        .map(|value| &**value)
        .collect::<Vec<_>>()
        .join(" — ")
}

impl Render for LibraryTree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nodes = visible(&self.roots, self.levels.len(), &self.below, &self.open);
        let count = nodes.len();
        div().size_full().child(
            uniform_list(
                "library-tree-nodes",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|index| nodes.get(index).map(|node| (index, node)))
                        .map(|(index, node)| this.row(index, node, cx))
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
