//! `seekbar`: where in the track playback is, and a slider to move it. A drag previews and
//! seeks once, on release. The slider counts in seconds, as its number is all a screen reader
//! gets of it.

use std::time::Duration;

use aeri_core::PlaybackState;
use aeri_layout::clock;
use aeri_player::Seek;
use aeri_script::Fallbacks;
use gpui_kit::component::label::Label;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};

use crate::commands::{Command, Commands};
use crate::models::Models;
use crate::tokens;
use crate::widget::{Field, NoSettings, SettingsError, Widget};

pub(crate) struct Seekbar {
    slider: Entity<SliderState>,
    playback: Entity<PlaybackState>,
    commands: Commands,
    /// The time under the pointer while the slider is held.
    preview: Option<Duration>,
}

impl Widget for Seekbar {
    const ID: &'static str = "seekbar";
    const NAME: &'static str = "Seekbar";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Scale { end, step, at } = scale(timing(models.playback.read(cx)));
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(end)
                .step(step)
                .default_value(at)
        });
        cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| {
            this.slid(event, cx);
        })
        .detach();
        cx.observe_in(&models.playback, window, |this, _, window, cx| {
            this.follow(window, cx);
        })
        .detach();
        Self {
            slider,
            playback: models.playback.clone(),
            commands: models.commands.clone(),
            preview: None,
        }
    }
}

/// The track's length and how far in playback is, when a track is loaded.
fn timing(state: &PlaybackState) -> Option<(Option<Duration>, Duration)> {
    match state {
        PlaybackState::Active {
            track, position, ..
        } => Some((track.properties.duration, *position)),
        _ => None,
    }
}

/// The slider's numbers, in seconds of playback.
struct Scale {
    end: f32,
    /// What a key or a drag moves by: a two-hundredth of the track, in whole seconds.
    step: f32,
    /// Where playback is, in the whole seconds the readout counts.
    at: f32,
}

/// A track with no length has a slider of one second, which is disabled: a range of nothing has
/// no place for the thumb.
fn scale(timing: Option<(Option<Duration>, Duration)>) -> Scale {
    match timing {
        Some((Some(length), position)) if !length.is_zero() => {
            let end = length.as_secs_f32();
            Scale {
                end,
                step: (end / 200.0).round().max(1.0),
                at: Duration::from_secs(position.as_secs()).as_secs_f32(),
            }
        }
        _ => Scale {
            end: 1.0,
            step: 1.0,
            at: 0.0,
        },
    }
}

/// The time at `value` on the slider of a track of `length`.
fn time_at(value: f32, length: Duration) -> Duration {
    Duration::try_from_secs_f32(value)
        .unwrap_or_default()
        .min(length)
}

/// The time shown beside the slider: where the pointer would seek to while it is held, otherwise
/// where playback is, against the length when the track has one.
fn readout(preview: Option<Duration>, timing: Option<(Option<Duration>, Duration)>) -> String {
    let shown = match (preview, timing) {
        (Some(held), Some((Some(length), _))) => held.min(length),
        (_, Some((_, position))) => position,
        _ => Duration::ZERO,
    };
    timing.and_then(|(length, _)| length).map_or_else(
        || clock(shown.as_secs()),
        |length| format!("{} / {}", clock(shown.as_secs()), clock(length.as_secs())),
    )
}

impl Seekbar {
    fn timing(&self, cx: &gpui_kit::App) -> Option<(Option<Duration>, Duration)> {
        timing(self.playback.read(cx))
    }

    /// Moves the slider to where playback is, unless it is held.
    fn follow(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.is_none() {
            let Scale { end, step, at } = scale(self.timing(cx));
            self.slider.update(cx, |slider, cx| {
                slider.set_max(end, window, cx);
                slider.set_step(step, window, cx);
                slider.set_value(at, window, cx);
            });
        }
        cx.notify();
    }

    fn slid(&mut self, event: &SliderEvent, cx: &mut Context<Self>) {
        let length = self.timing(cx).and_then(|(length, _)| length);
        match *event {
            SliderEvent::Change(value) => {
                self.preview = length.map(|length| time_at(value.end(), length));
            }
            SliderEvent::Release(value) => {
                self.preview = None;
                if let Some(length) = length {
                    let to = time_at(value.end(), length);
                    self.commands.send(Command::Seek(Seek::To(to)), cx);
                }
            }
        }
        cx.notify();
    }
}

impl Render for Seekbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let timing = self.timing(cx);
        let length = timing.and_then(|(length, _)| length);
        let text = readout(self.preview, timing);
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(tokens::SPACE_3)
            .px(tokens::SPACE_2)
            .child(
                div().flex_1().child(
                    Slider::new(&self.slider)
                        .accessibility_label("Position")
                        .disabled(length.is_none()),
                ),
            )
            .child(
                div()
                    .w(px(96.0))
                    .text_right()
                    .child(Label::new(text).id("position-readout")),
            )
    }
}

#[cfg(test)]
mod tests;
