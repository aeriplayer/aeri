//! `library-tree`: the library grouped level by level, each level opened when asked for, so a library of 100,000 tracks does not build every leaf. It is a list of [`list`] to the keyboard and a tree to a screen reader.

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
    Action, AnyElement, App, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use serde::Deserialize;

use super::add_folder;
use super::add_to::{self, AddTracks, Destination, DraggedTracks};
use super::list::{self, Drawing, ListState, ListView, RowFacts, RowMenu};
use super::track_rows;
use crate::actions::{Activate, SelectNext, SelectPrevious};
use crate::browse::{Browse, Part};
use crate::commands::{Command, Commands};
use crate::folders::Folders;
use crate::keys::MENU_CONTEXT;
use crate::models::Models;
use crate::tokens;
use crate::widget::{self, Field, Kind, SettingsError, Widget};

type Path = Vec<Arc<str>>;

/// The keymap context of the tree, besides that of a list.
const CONTEXT: &str = "LibraryTree";

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_tree, no_json)]
struct Expand;

#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = aeri_tree, no_json)]
struct Collapse;

/// The keys the tree has besides those of a list, to be bound where those are.
pub(crate) fn bindings() -> [KeyBinding; 2] {
    let context = format!("{CONTEXT} && !{MENU_CONTEXT}");
    let context = Some(context.as_str());
    [
        KeyBinding::new("right", Expand, context),
        KeyBinding::new("left", Collapse, context),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    levels: Vec<String>,
}

pub(crate) struct LibraryTree {
    /// What it chooses as.
    part: Part,
    levels: Vec<Key>,
    browse: Entity<Browse>,
    library: Entity<Arc<Snapshot>>,
    session: Entity<PlayerState>,
    folders: Entity<Folders>,
    commands: Commands,
    scroll: UniformListScrollHandle,
    roots: Values,
    below: HashMap<Path, Values>,
    open: HashSet<Path>,
    chosen: Option<Path>,
    list: ListState,
    /// The nodes in view, as [`rebuild`](Self::rebuild) last made them.
    shown: Rc<[TreeNode]>,
    /// Which of `shown` is the current one.
    current: usize,
    /// The counts being found, by the node they are for; dropping one cancels it.
    counting: HashMap<Path, Task<()>>,
    counting_roots: Option<Task<()>>,
}

impl Widget for LibraryTree {
    const ID: &'static str = "library-tree";
    const NAME: &'static str = "Library tree";
    const DEFAULTS: &'static str = "levels = ['{albumartist}', '{album}']";
    const FIELDS: &'static [Field] = &[Field {
        key: "levels",
        name: "Levels",
        kind: Kind::Keys { one: "Level" },
    }];
    type File = File;
    type Settings = Vec<Key>;

    fn settings(table: &toml::Table, fallbacks: &Fallbacks) -> Result<Vec<Key>, SettingsError> {
        let File { levels } = widget::read::<Self>(table)?;
        if levels.is_empty() {
            return Err(SettingsError::Value {
                key: "levels",
                message: "`levels` needs at least one level".to_owned(),
            });
        }
        levels
            .iter()
            .enumerate()
            .map(|(index, level)| {
                Key::parse(level, fallbacks).map_err(|source| SettingsError::Entry {
                    key: "levels",
                    index,
                    source: Box::new(SettingsError::Script {
                        key: "levels",
                        source,
                    }),
                })
            })
            .collect()
    }

    fn new(levels: Vec<Key>, models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.library, |this, _, cx| this.reload(cx))
            .detach();
        cx.observe(&models.browse, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.folders, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            levels,
            browse: models.browse.clone(),
            library: models.library.clone(),
            session: models.session.clone(),
            folders: models.folders.clone(),
            commands: models.commands.clone(),
            scroll: UniformListScrollHandle::new(),
            roots: Vec::new(),
            below: HashMap::new(),
            open: HashSet::new(),
            chosen: None,
            list: ListState::new(cx),
            part: Part::Tree(cx.entity_id()),
            shown: Rc::from([]),
            current: 0,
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
                this.rebuild();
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
                this.rebuild();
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
        self.rebuild();
        cx.notify();
    }

    /// Makes `shown` what is in view. The current node stays the current one; when it is no
    /// longer in view, the nearest node above it is, or else whatever took its place.
    fn rebuild(&mut self) {
        let shown: Rc<[TreeNode]> =
            visible(&self.roots, self.levels.len(), &self.below, &self.open).into();
        if let Some(was) = self.shown.get(self.current) {
            let kept = (1..=was.path.len()).rev().find_map(|depth| {
                shown
                    .iter()
                    .position(|node| was.path.starts_with(&node.path) && node.path.len() == depth)
            });
            self.current = kept.unwrap_or_else(|| self.current.min(shown.len().saturating_sub(1)));
        }
        self.shown = shown;
    }

    fn current_node(&self) -> Option<&TreeNode> {
        self.shown.get(self.current)
    }

    /// Opens the current node, when it is closed and has a level below it.
    fn expand(&mut self, _: &Expand, _: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.current_node() else {
            return;
        };
        if node.openable && !node.open {
            let path = node.path.clone();
            self.toggle(&path, cx);
        }
        self.reveal(self.current);
    }

    /// Closes the current node, or goes to its parent when there is nothing to close.
    fn collapse(&mut self, _: &Collapse, _: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.current_node() else {
            return;
        };
        if node.open {
            let path = node.path.clone();
            self.toggle(&path, cx);
            self.reveal(self.current);
            return;
        }
        let parent = &node.path[..node.depth];
        if let Some(at) = self.shown.iter().position(|node| node.path == parent) {
            self.go_to(at, cx);
        }
    }

    /// Goes to the node `delta` from the current one, stopping at the ends.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(last) = self.shown.len().checked_sub(1) {
            self.go_to(self.current.saturating_add_signed(delta).min(last), cx);
        }
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(node) = self.current_node() {
            self.play(&node.path, cx);
        }
    }

    fn choose(&mut self, path: Option<Path>, cx: &mut Context<Self>) {
        let query = path
            .as_ref()
            .and_then(|path| path_query(&self.levels, path));
        self.chosen = path;
        let part = self.part;
        self.browse
            .update(cx, |browse, cx| browse.set(part, query, cx));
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
        let found = self.browse.read(cx).tracks_if(self.part, query, cx);
        add_to::send_found(found, &self.commands, command, cx);
    }

    fn add(&self, path: &Path, to: Destination, cx: &App) {
        let name = node_name(path);
        self.send_tracks_of(path, move |tracks| to.take(name, tracks), cx);
    }

    /// Sends the node at `path` to a new playlist and plays it.
    fn play(&self, path: &Path, cx: &App) {
        let name = node_name(path);
        let play = |tracks| Command::SendToNewPlaylist {
            name,
            tracks,
            play: Some(0),
        };
        self.send_tracks_of(path, play, cx);
    }

    /// A click on `node`: a double click plays it, a single one makes it current and chooses it.
    fn clicked(&mut self, node: &TreeNode, clicks: usize, cx: &mut Context<Self>) {
        if clicks == 2 {
            self.play(&node.path, cx);
        } else {
            if let Some(at) = self.shown.iter().position(|shown| shown.path == node.path) {
                self.current = at;
            }
            self.choose(Some(node.path.clone()), cx);
        }
    }

    /// The menu of the node at `path`.
    fn node_menu(&self, path: Path, cx: &Context<Self>) -> RowMenu {
        let view = cx.entity().downgrade();
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add(&path, to, cx)).ok();
        });
        let session = self.session.clone();
        Rc::new(move |menu, window, cx| {
            let add = Rc::clone(&add);
            add_to::items(menu, &session, window, cx, move |to, cx| add(to, cx))
        })
    }

    fn row(
        &self,
        index: usize,
        node: &TreeNode,
        (window, cx): Drawing<'_, '_, Self>,
    ) -> AnyElement {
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
        let (for_click, for_arrow, for_add) = (node.clone(), node.path.clone(), node.path.clone());
        let add: AddTracks = Rc::new(move |to, cx| {
            view.update(cx, |this, cx| this.add(&for_add, to, cx)).ok();
        });
        let tracks = DraggedTracks {
            moves_in: None,
            add,
        };
        let name = SharedString::from(node_name(&node.path));
        let arrow = arrow(node);
        let menu = self.node_menu(node.path.clone(), cx);
        let facts = RowFacts {
            name: format!("{label}, {}", track_rows::drag_label(node.count)).into(),
            position: index,
            selected: is_chosen,
        };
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
        let row = list::row(row, self, facts, window, cx)
            .role(Role::TreeItem)
            .aria_level(node.depth + 1)
            .when(node.openable, |row| row.aria_expanded(node.open));
        add_to::draggable(row, tracks, move |_| name.clone())
            .context_menu(move |popup, window, cx| menu(popup, window, cx))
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

impl ListView for LibraryTree {
    fn list(&self) -> &ListState {
        &self.list
    }

    fn list_mut(&mut self) -> &mut ListState {
        &mut self.list
    }

    /// The rows are rebuilt as soon as what they show changes.
    fn sync(&mut self, _: &App) {}

    fn len(&self) -> usize {
        self.shown.len()
    }

    fn current(&self) -> Option<usize> {
        self.current_node().map(|_| self.current)
    }

    fn go_to(&mut self, position: usize, cx: &mut Context<Self>) {
        if let Some(node) = self.shown.get(position) {
            let path = node.path.clone();
            self.current = position;
            self.reveal(position);
            self.choose(Some(path), cx);
        }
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
        self.current_node()
            .map(|node| self.node_menu(node.path.clone(), cx))
    }
}

impl Render for LibraryTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nodes = Rc::clone(&self.shown);
        let list = uniform_list(
            "library-tree-nodes",
            nodes.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                range
                    .filter_map(|index| nodes.get(index).map(|node| (index, node)))
                    .map(|(index, node)| this.row(index, node, (window, cx)))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let element = div()
            .id("library-tree")
            .w_full()
            .flex_1()
            .min_h_0()
            .child(list);
        let tree = list::keyed(element, self, CONTEXT, "Library".into(), (window, cx))
            .role(Role::Tree)
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(Self::expand))
            .on_action(cx.listener(Self::collapse))
            .test_support();
        // Beside the list and not in it, so that the keys of rows do not press its button.
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(add_folder::offer("tree-add-folder", &self.folders, cx))
            .child(tree)
    }
}

#[cfg(test)]
mod tests;
