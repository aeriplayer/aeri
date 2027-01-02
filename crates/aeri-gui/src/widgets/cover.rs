//! `cover`: the cover of the track that is loaded, found by the
//! player, decoded by GPUI and scaled to fit. Nothing is drawn when there is none.

use std::sync::Arc;

use aeri_core::{PlaybackState, Track};
use aeri_player::{Cover, CoverFormat};
use aeri_script::Fallbacks;
use gpui_kit::{
    Context, Entity, Image, ImageFormat, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Render, Role, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Task, Window, div, img,
};

use crate::commands::Commands;
use crate::models::Models;
use crate::presentation::loaded_track;
use crate::tokens;
use crate::widget::{Field, NoSettings, SettingsError, Widget};

pub(crate) struct CoverArt {
    playback: Entity<PlaybackState>,
    commands: Commands,
    /// The track `shown` is the cover of.
    of: Option<Arc<Track>>,
    shown: Option<Arc<Image>>,
    /// The cover being read; replacing it ends the read of the track before.
    reading: Option<Task<()>>,
}

impl Widget for CoverArt {
    const ID: &'static str = "cover";
    const NAME: &'static str = "Cover art";
    const DEFAULTS: &'static str = "";
    const FIELDS: &'static [Field] = &[];
    type File = NoSettings;
    type Settings = ();

    fn settings(table: &toml::Table, _: &Fallbacks) -> Result<(), SettingsError> {
        super::no_settings(Self::ID, table)
    }

    fn new((): (), models: &Models, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&models.playback, |this, _, cx| this.follow(cx))
            .detach();
        let mut this = Self {
            playback: models.playback.clone(),
            commands: models.commands.clone(),
            of: None,
            shown: None,
            reading: None,
        };
        this.follow(cx);
        this
    }
}

/// The image GPUI draws for `cover`, if it can decode its format. JPEG XL has no decoder yet
///, so it is not drawn.
fn image_of(cover: &Cover) -> Option<Arc<Image>> {
    let format = match cover.format {
        CoverFormat::Jpeg => ImageFormat::Jpeg,
        CoverFormat::Png => ImageFormat::Png,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(format, cover.bytes.to_vec())))
}

/// Whether `now` is the track that `was` is, or both are none.
fn same_track(was: Option<&Track>, now: Option<&Track>) -> bool {
    match (was, now) {
        (Some(was), Some(now)) => was.source == now.source,
        (None, None) => true,
        _ => false,
    }
}

impl CoverArt {
    /// Reads the cover again when the loaded track is another one, and not when only the
    /// position has moved.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = loaded_track(self.playback.read(cx)).cloned();
        if same_track(self.of.as_deref(), now.as_deref()) {
            return;
        }
        self.of.clone_from(&now);
        self.shown = None;
        self.reading = None;
        cx.notify();
        if let Some(track) = now {
            let read = self.commands.cover(track, cx);
            self.reading = Some(cx.spawn(async move |this, cx| {
                let found = read.await;
                this.update(cx, |this, cx| {
                    this.shown = found.as_ref().and_then(image_of);
                    cx.notify();
                })
                .ok();
            }));
        }
    }
}

impl Render for CoverArt {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let frame = div().size_full().p(tokens::SPACE_2);
        match &self.shown {
            Some(image) => frame.child(
                div()
                    .id("cover")
                    .role(Role::Image)
                    .aria_label("Cover")
                    .size_full()
                    .child(
                        img(Arc::clone(image))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            ),
            None => frame,
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
