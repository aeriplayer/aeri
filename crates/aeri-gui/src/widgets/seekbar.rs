//! `seekbar`: where in the track playback is, and a slider to move it
//!. A drag previews and seeks once, on release.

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
use crate::widget::{SettingsError, Widget};

/// The slider counts in this many steps from the start of the track to its end, so one range
/// serves every track.
const RANGE: f32 = 10_000.0;

pub(crate) struct Seekbar {
    slider: Entity<SliderState>,
    playback: Entity<PlaybackState>,
    commands: Commands,
    /// Where the pointer is while the slider is held, as a share of the track.
    preview: Option<f32>,
}

impl Widget for Seekbar {
    const ID: &'static str = "seekbar";
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let start = timing(models.playback.read(cx))
            .map_or(0.0, |(length, position)| share_of(position, length));
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(RANGE)
                .step(RANGE / 200.0)
                .default_value(start * RANGE)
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

/// How far into a track of `length` the share `share` of it is.
fn at_share(length: Duration, share: f32) -> Duration {
    length.mul_f32(share.clamp(0.0, 1.0))
}

/// The share of a track of `length` that `position` is, which is nothing for a track with no
/// length.
fn share_of(position: Duration, length: Option<Duration>) -> f32 {
    length
        .filter(|length| !length.is_zero())
        .map_or(0.0, |length| {
            (position.as_secs_f32() / length.as_secs_f32()).clamp(0.0, 1.0)
        })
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

/// The time shown beside the slider: where the pointer would seek to while it is held, otherwise
/// where playback is, against the length when the track has one.
fn readout(preview: Option<f32>, timing: Option<(Option<Duration>, Duration)>) -> String {
    let shown = match (preview, timing) {
        (Some(share), Some((Some(length), _))) => at_share(length, share),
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
            let share = self
                .timing(cx)
                .map_or(0.0, |(length, position)| share_of(position, length));
            self.slider
                .update(cx, |slider, cx| slider.set_value(share * RANGE, window, cx));
        }
        cx.notify();
    }

    fn slid(&mut self, event: &SliderEvent, cx: &mut Context<Self>) {
        match *event {
            SliderEvent::Change(value) => self.preview = Some(value.end() / RANGE),
            SliderEvent::Release(value) => {
                self.preview = None;
                if let Some((Some(length), _)) = self.timing(cx) {
                    let to = at_share(length, value.end() / RANGE);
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
