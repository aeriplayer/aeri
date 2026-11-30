//! `transport`: previous, play or pause, stop and next, with playback order and stop-after-current
//! in a menu (the Phase 7 brief's Step 8).

use aeri_core::{PlaybackState, Transport as Motion};
use aeri_player::{PlaybackOrder, PlayerState};
use aeri_script::Fallbacks;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px,
};

use crate::commands::{Command, Commands};
use crate::models::Models;
use crate::tokens;
use crate::widget::{SettingsError, Widget};

pub(crate) struct Transport {
    session: Entity<PlayerState>,
    playback: Entity<PlaybackState>,
    commands: Commands,
    /// What the play button was last drawn as, so that position alone does not redraw it.
    drawn: (Command, &'static str),
}

impl Widget for Transport {
    const ID: &'static str = "transport";
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.session, |_, _, cx| cx.notify()).detach();
        cx.observe(&models.playback, |this, playback, cx| {
            let state = playback.read(cx);
            let now = (play_command(state), play_label(state));
            if now != this.drawn {
                this.drawn = now;
                cx.notify();
            }
        })
        .detach();
        let state = models.playback.read(cx);
        Self {
            drawn: (play_command(state), play_label(state)),
            session: models.session.clone(),
            playback: models.playback.clone(),
            commands: models.commands.clone(),
        }
    }
}

/// What the play button does: start when nothing is loaded, else pause or resume.
pub(crate) const fn play_command(state: &PlaybackState) -> Command {
    match state {
        PlaybackState::Active { .. } => Command::TogglePause,
        _ => Command::Play,
    }
}

/// The play button's label: pause while audio is moving, play otherwise.
pub(crate) const fn play_label(state: &PlaybackState) -> &'static str {
    match state {
        PlaybackState::Active {
            transport: Motion::Playing,
            ..
        } => "Pause",
        _ => "Play",
    }
}

/// What a playback order is called in the menu.
const fn order_label(order: PlaybackOrder) -> &'static str {
    match order {
        PlaybackOrder::Default => "In order",
        PlaybackOrder::RepeatTrack => "Repeat track",
        PlaybackOrder::RepeatPlaylist => "Repeat playlist",
        PlaybackOrder::Shuffle => "Shuffle",
        _ => "Other",
    }
}

/// One line of the order menu: what it says, whether it is ticked, and what choosing it does.
#[derive(Debug, PartialEq)]
struct Choice {
    label: &'static str,
    checked: bool,
    command: Command,
}

/// The menu's lines: one per playback order with the current one ticked, and below them whether
/// to stop after the current track, which choosing flips.
fn menu_choices(order: PlaybackOrder, stop_after_current: bool) -> ([Choice; 4], Choice) {
    let of_order = |choice: PlaybackOrder| Choice {
        label: order_label(choice),
        checked: order == choice,
        command: Command::SetOrder(choice),
    };
    (
        ORDERS.map(of_order),
        Choice {
            label: "Stop after current",
            checked: stop_after_current,
            command: Command::SetStopAfterCurrent(!stop_after_current),
        },
    )
}

fn menu_item(choice: &Choice, commands: &Commands) -> PopupMenuItem {
    let commands = commands.clone();
    let command = choice.command.clone();
    PopupMenuItem::new(choice.label)
        .checked(choice.checked)
        .on_click(move |_, _, cx| commands.send(command.clone(), cx))
}

const ORDERS: [PlaybackOrder; 4] = [
    PlaybackOrder::Default,
    PlaybackOrder::RepeatTrack,
    PlaybackOrder::RepeatPlaylist,
    PlaybackOrder::Shuffle,
];

impl Render for Transport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.playback.read(cx).clone();
        let button = |id: &'static str, label: &'static str, command: Command| {
            let commands = self.commands.clone();
            let button = Button::new(id)
                .label(label)
                .on_click(move |_, _, cx| commands.send(command.clone(), cx));
            let slot = div();
            #[cfg(test)]
            let slot = gpui_kit::InteractiveElement::debug_selector(slot, || id.to_owned());
            slot.child(button)
        };
        let session = self.session.clone();
        let commands = self.commands.clone();
        let order = session.read(cx).order;
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(tokens::SPACE_2)
            .px(tokens::SPACE_2)
            .child(button("previous", "Previous", Command::Previous))
            .child(button("play", play_label(&state), play_command(&state)))
            .child(button("stop", "Stop", Command::Stop))
            .child(button("next", "Next", Command::Next))
            .child(div().w(px(8.0)))
            .child(
                Button::new("order")
                    .label(order_label(order))
                    .dropdown_menu(move |menu, _, cx| {
                        let current = session.read(cx).clone();
                        let (orders, stop) =
                            menu_choices(current.order, current.stop_after_current);
                        let mut menu = menu;
                        for choice in orders {
                            menu = menu.item(menu_item(&choice, &commands));
                        }
                        menu.separator().item(menu_item(&stop, &commands))
                    }),
            )
    }
}

#[cfg(test)]
mod tests;
