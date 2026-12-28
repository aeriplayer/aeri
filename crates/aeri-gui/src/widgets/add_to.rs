//! Adding tracks from the lists that show them: `Add to playlist`, which each one's menu has,
//! dragging its rows onto a tab, and sending what a node holds once it is found.

use std::rc::Rc;
use std::sync::Arc;

use aeri_core::Track;
use aeri_player::{PlayerState, PlaylistId, QueueId};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    App, AppContext as _, Context, Entity, SharedString, StatefulInteractiveElement, Task, Window,
};

use super::DragPreview;
use crate::commands::{Command, Commands};

/// What a new playlist of selected rows is called, where they have no name of their own.
pub(crate) const SELECTION_NAME: &str = "Selection";

/// Where tracks can be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    /// A playlist made for them.
    New,
    Playlist(PlaylistId),
    /// The queue, just before the place given, or at its end.
    Queue {
        before: Option<QueueId>,
    },
}

impl Destination {
    /// The front of the queue, as `session` has it, which is where `Play next` puts tracks. Empty,
    /// the queue has no front, and its end is the same place.
    pub(crate) fn play_next(session: &PlayerState) -> Self {
        let before = session.queue.first().map(|queued| queued.id);
        Self::Queue { before }
    }

    /// The command that adds `tracks` here; a new playlist is called `name`.
    pub(crate) fn take(self, name: String, tracks: Arc<[Arc<Track>]>) -> Command {
        match self {
            Self::New => Command::SendToNewPlaylist {
                name,
                tracks,
                play: None,
            },
            Self::Playlist(playlist) => Command::Append { playlist, tracks },
            Self::Queue { before } => Command::EnqueueTracks { tracks, before },
        }
    }
}

/// Adds the tracks a list's menu or drag holds to the destination given.
pub(crate) type AddTracks = Rc<dyn Fn(Destination, &mut App)>;

/// A list whose rows can be rearranged by dragging them among themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rearranged {
    Playlist(PlaylistId),
    Queue,
}

/// Rows of a list of tracks being dragged, and what adds their tracks to where they are dropped.
pub(crate) struct DraggedTracks {
    /// The list these are rows of, when dropping them among its rows moves them.
    pub(crate) moves_in: Option<Rearranged>,
    pub(crate) add: AddTracks,
}

impl DraggedTracks {
    /// Whether dropping these among the rows of `list` moves them.
    pub(crate) fn moves_within(&self, list: Rearranged) -> bool {
        self.moves_in == Some(list)
    }
}

/// Lets `element` be dragged as `tracks`, with what `label` says following the pointer.
pub(crate) fn draggable<E: StatefulInteractiveElement>(
    element: E,
    tracks: DraggedTracks,
    label: impl Fn(&App) -> SharedString + 'static,
) -> E {
    element.on_drag(tracks, move |_, _, _, cx| {
        let label = label(cx);
        cx.new(|_| DragPreview(label))
    })
}

/// Puts the `Add to playlist` submenu on `menu`: a new playlist, then each playlist that is not
/// filled by a query, in tab order. `add` receives the one picked.
pub(crate) fn submenu(
    menu: PopupMenu,
    session: &Entity<PlayerState>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    add: impl Fn(Destination, &mut App) + 'static,
) -> PopupMenu {
    let playlists: Vec<(SharedString, Destination)> = session
        .read(cx)
        .playlists
        .iter()
        .filter(|playlist| !playlist.is_autoplaylist())
        .map(|playlist| {
            let name = SharedString::from(playlist.name().to_owned());
            (name, Destination::Playlist(playlist.id()))
        })
        .collect();
    let add = Rc::new(add);
    menu.submenu("Add to playlist", window, cx, move |menu, _, _| {
        let item = |label: SharedString, to| {
            let add = Rc::clone(&add);
            PopupMenuItem::new(label).on_click(move |_, _, cx| add(to, cx))
        };
        playlists.iter().fold(
            menu.scrollable(true)
                .item(item("New playlist".into(), Destination::New))
                .separator(),
            |menu, (name, to)| menu.item(item(name.clone(), *to)),
        )
    })
}

/// Puts `Add to playlist`, `Play next` and then `Add to queue` on `menu`, for a list whose
/// tracks are in no playlist.
pub(crate) fn items(
    menu: PopupMenu,
    session: &Entity<PlayerState>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    add: impl Fn(Destination, &mut App) + 'static,
) -> PopupMenu {
    let add = Rc::new(add);
    let (picked, next) = (Rc::clone(&add), Rc::clone(&add));
    let session_then = session.clone();
    submenu(menu, session, window, cx, move |to, cx| picked(to, cx))
        .item(PopupMenuItem::new("Play next").on_click(move |_, _, cx| {
            let to = Destination::play_next(session_then.read(cx));
            next(to, cx);
        }))
        .item(
            PopupMenuItem::new("Add to queue").on_click(move |_, _, cx| {
                add(Destination::Queue { before: None }, cx);
            }),
        )
}

/// Sends what `command` makes of the tracks `found`, once they are.
pub(crate) fn send_found(
    found: Task<Arc<[Arc<Track>]>>,
    commands: &Commands,
    command: impl FnOnce(Arc<[Arc<Track>]>) -> Command + 'static,
    cx: &App,
) {
    let commands = commands.clone();
    cx.spawn(async move |cx| {
        let tracks = found.await;
        cx.update(|cx| commands.send(command(tracks), cx));
    })
    .detach();
}
