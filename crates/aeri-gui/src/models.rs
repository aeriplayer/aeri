//! What every widget reads: the player's state as a GPUI model (the Phase 7 brief's D5).
//!
//! A widget observes only the models it reads, so a change it does not read does not redraw it.
//! The playback and library models arrive with the first widget that reads them.

use aeri_player::{Player, PlayerState};
use gpui_kit::{App, AppContext as _, Entity};
use tokio::sync::watch;

/// The models fed from the player.
#[derive(Clone)]
pub(crate) struct Models {
    /// Everything but playback position.
    pub(crate) session: Entity<PlayerState>,
}

impl Models {
    /// Models holding what `player` holds now, kept current for as long as the app runs.
    pub(crate) fn new(player: &Player, cx: &mut App) -> Self {
        Self {
            session: fed(player.subscribe(), cx),
        }
    }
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
