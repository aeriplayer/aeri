//! What every widget reads: the player's state as a GPUI model.
//!
//! A widget observes only the models it reads, so a change it does not read does not redraw it.
//! The playback and library models arrive with the first widget that reads them.

use aeri_core::PlaybackState;
use aeri_layout::LayoutName;
use aeri_player::{Job, Player, PlayerState, PlaylistId, SettingsState, Snapshot};
use aeri_script::Fallbacks;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, Entity};
use tokio::sync::watch;

use crate::browse::Browse;
use crate::commands::{Commands, LastError, Made};
use crate::folders::Folders;
use crate::moved::{Moved, Sources};
use crate::replay_gain::Scan;

/// The models fed from the player.
#[derive(Clone)]
pub(crate) struct Models {
    /// Everything but playback position.
    pub(crate) session: Entity<PlayerState>,
    /// What the engine is doing, with the position in the track: it changes ten times a second
    /// while playing, so only what reads it should observe it.
    pub(crate) playback: Entity<PlaybackState>,
    /// The library's tracks, as the library last published them.
    pub(crate) library: Entity<Arc<Snapshot>>,
    /// The jobs that are running.
    pub(crate) jobs: Entity<Arc<[Job]>>,
    /// The library's folders.
    pub(crate) folders: Entity<Folders>,
    /// The tracks whose files may have moved.
    pub(crate) moved: Entity<Moved>,
    /// The loudness scan and its result.
    pub(crate) replay_gain: Entity<Scan>,
    /// What the playlist view shows.
    pub(crate) viewed: Entity<Viewed>,
    /// The playlist just made, which the playlist view then shows and its tab names.
    pub(crate) made: Entity<Made>,
    /// What the tree, the filters and the search box choose.
    pub(crate) browse: Entity<Browse>,
    /// What the keys that belong to no widget ask of the ones that can do it.
    pub(crate) requests: Entity<Requests>,
    /// Where widgets send what they ask of the player.
    pub(crate) commands: Commands,
    /// The player's fallback table, for parsing what the user types.
    pub(crate) fallbacks: Fallbacks,
    /// The settings, saved and running.
    pub(crate) settings: Entity<SettingsState>,
    /// The error of the last command, until the next one succeeds.
    pub(crate) error: Entity<LastError>,
}

/// What a key asks of a widget that has to be in the window to do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    /// Put the cursor in the search box.
    FocusSearch,
    /// Make a playlist.
    NewPlaylist,
    /// Turn edit mode on.
    EditLayout,
    /// Show the layout of this name.
    SwitchLayout(LayoutName),
    /// Ask what to save the layout as.
    SaveLayoutAs,
    /// Ask whether to put the built-in layout back.
    ResetLayout,
}

/// The last thing a key asked of the widgets; a widget that can do it observes this.
#[derive(Debug, Default)]
pub(crate) struct Requests(pub(crate) Option<Request>);

/// What the playlist view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Viewed {
    /// A playlist: the one chosen, which is the active one until something chooses another.
    Playlist(Option<PlaylistId>),
    /// What the library tree, the filters and the search box choose.
    Selection,
}

impl Default for Viewed {
    fn default() -> Self {
        Self::Playlist(None)
    }
}

/// The playlist the playlist view shows: the one chosen if it still exists, else the active
/// one, else the first; none while it shows the selection.
pub(crate) fn shown_playlist(state: &PlayerState, viewed: Viewed) -> Option<PlaylistId> {
    let Viewed::Playlist(chosen) = viewed else {
        return None;
    };
    let exists = |id: &PlaylistId| state.playlists.iter().any(|playlist| playlist.id() == *id);
    chosen
        .filter(exists)
        .or_else(|| state.active.filter(exists))
        .or_else(|| state.playlists.first().map(|playlist| playlist.id()))
}

impl Models {
    /// Models holding what `player` holds now, kept current for as long as the app runs.
    pub(crate) fn new(player: Player, cx: &mut App) -> Self {
        let error = cx.new(|_| None);
        let library = fed(player.library(), cx);
        let viewed = cx.new(|_| Viewed::default());
        let browse = {
            let (library, viewed) = (library.clone(), viewed.clone());
            let fallbacks = player.fallbacks();
            cx.new(|cx| Browse::new(library, viewed, &fallbacks, cx))
        };
        let session = fed(player.subscribe(), cx);
        let jobs = fed(player.jobs(), cx);
        let playback = fed(player.playback(), cx);
        let fallbacks = player.fallbacks();
        let made = cx.new(|_| None);
        let settings = fed(player.settings(), cx);
        show_made(&made, &viewed, cx);
        let commands = Commands::to(player, error.clone(), made.clone());
        let sources = Sources {
            library: library.clone(),
            session: session.clone(),
            jobs: jobs.clone(),
            commands: commands.clone(),
            error: error.clone(),
        };
        let replay_gain = cx.new(|_| Scan::new(commands.clone(), jobs.clone(), error.clone()));
        let folders = {
            let (commands, library, error) = (commands.clone(), library.clone(), error.clone());
            cx.new(|cx| Folders::new(commands, library, error, cx))
        };
        Self {
            replay_gain,
            folders,
            library,
            browse,
            requests: cx.new(|_| Requests::default()),
            fallbacks,
            settings,
            session,
            playback,
            jobs,
            moved: cx.new(|cx| Moved::new(sources, cx)),
            viewed,
            made,
            commands,
            error,
        }
    }
}

/// Makes the playlist view show each playlist that `made` names.
pub(crate) fn show_made(made: &Entity<Made>, viewed: &Entity<Viewed>, cx: &mut App) {
    let viewed = viewed.clone();
    cx.observe(made, move |made, cx| {
        if let Some(playlist) = *made.read(cx) {
            viewed.update(cx, |viewed, cx| {
                *viewed = Viewed::Playlist(Some(playlist));
                cx.notify();
            });
        }
    })
    .detach();
}

/// A model of `receiver`'s value, updated on GPUI's executor whenever it changes. The task ends
/// when the model is dropped or the player stops.
pub(crate) fn fed<T: Clone + 'static>(mut receiver: watch::Receiver<T>, cx: &mut App) -> Entity<T> {
    let model = cx.new(|_| receiver.borrow_and_update().clone());
    let weak = model.downgrade();
    cx.spawn(async move |cx| {
        while receiver.changed().await.is_ok() {
            let value = receiver.borrow_and_update().clone();
            let updated = weak.update(cx, |model, cx| {
                *model = value;
                cx.notify();
            });
            if updated.is_err() {
                break;
            }
        }
    })
    .detach();
    model
}
