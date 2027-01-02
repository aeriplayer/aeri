//! `transport`: previous, play or pause, stop and next, with playback order and stop-after-current
//! in one menu and the `ReplayGain` mode in another.

use aeri_core::{PlaybackState, ReplayGainMode, Transport as Motion};
use aeri_player::{PlaybackOrder, PlayerState};
use aeri_script::Fallbacks;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::commands::{Command, Commands};
use crate::models::Models;
use crate::tokens;
use crate::widget::{Field, NoSettings, SettingsError, Widget};
use crate::widgets::control;

pub(crate) struct Transport {
    session: Entity<PlayerState>,
    playback: Entity<PlaybackState>,
    commands: Commands,
    /// What the play button was last drawn as, so that position alone does not redraw it.
    drawn: (Command, &'static str),
}

impl Widget for Transport {
    const ID: &'static str = "transport";
    const NAME: &'static str = "Transport";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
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

/// What a `ReplayGain` mode is called in the menu.
const fn gain_label(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "Off",
        ReplayGainMode::Track => "Track",
        ReplayGainMode::Album => "Album",
        _ => "Other",
    }
}

/// The `ReplayGain` menu's lines: one per mode with the current one ticked.
fn gain_choices(mode: ReplayGainMode) -> [Choice; 3] {
    GAIN_MODES.map(|choice| Choice {
        label: gain_label(choice),
        checked: mode == choice,
        command: Command::SetReplayGain(choice),
    })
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

const GAIN_MODES: [ReplayGainMode; 3] = [
    ReplayGainMode::Off,
    ReplayGainMode::Track,
    ReplayGainMode::Album,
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
            slot.child(control(button))
        };
        let session = self.session.clone();
        let commands = self.commands.clone();
        let order = session.read(cx).order;
        let gain = format!("ReplayGain: {}", gain_label(session.read(cx).replay_gain));
        let gain_session = self.session.clone();
        let gain_commands = self.commands.clone();
        let order_slot = div();
        #[cfg(test)]
        let order_slot =
            gpui_kit::InteractiveElement::debug_selector(order_slot, || "order".to_owned());
        let gain_slot = div();
        #[cfg(test)]
        // Selected by what it says, so that a test can read it.
        let gain_slot = gpui_kit::InteractiveElement::debug_selector(gain_slot, || gain.clone());
        div()
            .id("transport")
            .role(Role::Toolbar)
            .aria_label("Transport")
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
                order_slot.child(control(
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
                )),
            )
            .child(gain_slot.child(
                control(Button::new("replay-gain").label(gain).dropdown_menu(
                    move |menu, _, cx| {
                        gain_choices(gain_session.read(cx).replay_gain)
                            .iter()
                            .fold(menu, |menu, choice| {
                                menu.item(menu_item(choice, &gain_commands))
                            })
                    },
                )),
            ))
    }
}

#[cfg(test)]
mod tests;
