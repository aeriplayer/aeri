//! `volume`: a slider in decibels. A drag previews and sets the
//! volume once, on release, so it is one stored edit.

use aeri_core::Volume;
use aeri_player::{PlayerState, VOLUME_STEP_DB};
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

/// The quietest the slider goes; there it is silence.
const FLOOR_DB: f32 = -60.0;

pub(crate) struct VolumeSlider {
    slider: Entity<SliderState>,
    session: Entity<PlayerState>,
    commands: Commands,
    /// The decibels under the pointer while the slider is held.
    preview: Option<f32>,
}

impl Widget for VolumeSlider {
    const ID: &'static str = "volume";
    const NAME: &'static str = "Volume";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let start = to_db(models.session.read(cx).volume);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(FLOOR_DB)
                .max(0.0)
                .step(VOLUME_STEP_DB)
                .default_value(start)
        });
        cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| {
            this.slid(event, cx);
        })
        .detach();
        cx.observe_in(&models.session, window, |this, _, window, cx| {
            this.follow(window, cx);
        })
        .detach();
        Self {
            slider,
            session: models.session.clone(),
            commands: models.commands.clone(),
            preview: None,
        }
    }
}

/// `volume` as a position on the slider; silence is at the bottom. It is in whole decibels, as
/// the readout is, since the position is what a screen reader reads.
fn to_db(volume: Volume) -> f32 {
    volume.db().max(FLOOR_DB).round_ties_even()
}

/// The volume at a slider position; the bottom is silence.
fn from_db(db: f32) -> Volume {
    if db <= FLOOR_DB {
        Volume::SILENT
    } else {
        Volume::from_db(db.min(0.0))
    }
}

impl VolumeSlider {
    /// Moves the slider to the player's volume, unless it is held.
    fn follow(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.is_none() {
            let db = to_db(self.session.read(cx).volume);
            self.slider
                .update(cx, |slider, cx| slider.set_value(db, window, cx));
        }
        cx.notify();
    }

    fn slid(&mut self, event: &SliderEvent, cx: &mut Context<Self>) {
        match *event {
            SliderEvent::Change(value) => self.preview = Some(value.end()),
            SliderEvent::Release(value) => {
                self.preview = None;
                self.commands
                    .send(Command::SetVolume(from_db(value.end())), cx);
            }
        }
        cx.notify();
    }
}

/// The volume as the readout says it.
fn volume_text(volume: Volume) -> String {
    if volume == Volume::SILENT {
        "silent".to_owned()
    } else {
        format!("{:.0} dB", volume.db())
    }
}

impl Render for VolumeSlider {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self
            .preview
            .map_or_else(|| self.session.read(cx).volume, from_db);
        let text = volume_text(shown);
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(tokens::SPACE_3)
            .px(tokens::SPACE_2)
            .child(
                div()
                    .flex_1()
                    .child(Slider::new(&self.slider).accessibility_label("Volume")),
            )
            .child(
                div()
                    .w(px(56.0))
                    .text_right()
                    .child(Label::new(text).id("volume-readout")),
            )
    }
}

#[cfg(test)]
mod tests;
