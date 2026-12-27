//! `Add to playlist`, which the menu of every list of tracks has, and sending what a node holds
//! once it is found.

use std::rc::Rc;
use std::sync::Arc;

use aeri_core::Track;
use aeri_player::{PlayerState, PlaylistId};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, Context, Entity, SharedString, Task, Window};

use crate::commands::{Command, Commands};

/// Where tracks can be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    /// A playlist made for them.
    New,
    Playlist(PlaylistId),
    Queue,
}

impl Destination {
    /// The command that adds `tracks` here; a new playlist is called `name`.
    pub(crate) fn take(self, name: String, tracks: Arc<[Arc<Track>]>) -> Command {
        match self {
            Self::New => Command::SendToNewPlaylist {
                name,
                tracks,
                play: None,
            },
            Self::Playlist(playlist) => Command::Append { playlist, tracks },
            Self::Queue => Command::EnqueueTracks { tracks },
        }
    }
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

/// Puts `Add to playlist` and then `Add to queue` on `menu`, for a list whose tracks are in no
/// playlist.
pub(crate) fn items(
    menu: PopupMenu,
    session: &Entity<PlayerState>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    add: impl Fn(Destination, &mut App) + 'static,
) -> PopupMenu {
    let add = Rc::new(add);
    let picked = Rc::clone(&add);
    submenu(menu, session, window, cx, move |to, cx| picked(to, cx)).item(
        PopupMenuItem::new("Add to queue").on_click(move |_, _, cx| add(Destination::Queue, cx)),
    )
}

/// Sends what `command` makes of the tracks `found`, once they are. `None` is nothing to find,
/// and sends nothing.
pub(crate) fn send_found(
    found: Option<Task<Arc<[Arc<Track>]>>>,
    commands: &Commands,
    command: impl FnOnce(Arc<[Arc<Track>]>) -> Command + 'static,
    cx: &App,
) {
    let Some(found) = found else {
        return;
    };
    let commands = commands.clone();
    cx.spawn(async move |cx| {
        let tracks = found.await;
        cx.update(|cx| commands.send(command(tracks), cx));
    })
    .detach();
}
