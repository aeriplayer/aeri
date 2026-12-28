//! The visual language: every size and color the interface uses, in one place.
//!
//! Widgets read these constants and the theme's colors and write no literal of their own. The
//! theme is `gpui-component`'s, installed here with two configs, one per appearance, so a later
//! theme file overrides in one place. A step is defined when something uses it.

use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeConfig, ThemeRegistry};
use gpui_kit::{App, Pixels, Subscription, Window, px};

const TEXT_SIZE: f32 = 13.0;
const TEXT_SMALL_SIZE: f32 = 11.0;
const MONO_SIZE: f32 = 12.0;
const ROW_HEIGHT_SIZE: f32 = 22.0;
const RADIUS_SIZE: usize = 4;
const RADIUS_LARGE_SIZE: usize = 6;

/// Secondary text.
pub(crate) const TEXT_SMALL: Pixels = px(TEXT_SMALL_SIZE);
/// The height of every row in every list and table.
pub(crate) const ROW_HEIGHT: Pixels = px(ROW_HEIGHT_SIZE);
/// The height of the row of menus.
pub(crate) const MENU_ROW_HEIGHT: Pixels = px(28.0);
/// Spacing, on a 4-point grid: 4, 8, 12, 16, 24.
pub(crate) const SPACE_2: Pixels = px(8.0);
pub(crate) const SPACE_3: Pixels = px(12.0);
pub(crate) const SPACE_4: Pixels = px(16.0);

/// The one accent color in one appearance, as `#rrggbb[aa]`, the format of a theme file.
struct Accent {
    solid: &'static str,
    hover: &'static str,
    active: &'static str,
    /// Text on the accent.
    text: &'static str,
    /// The accent at 18%, for the selection and the active row.
    tint: &'static str,
}

const LIGHT: Accent = Accent {
    solid: "#2563eb",
    hover: "#1d4ed8",
    active: "#1e40af",
    text: "#ffffff",
    tint: "#2563eb2e",
};

const DARK: Accent = Accent {
    solid: "#60a5fa",
    hover: "#93c5fd",
    active: "#3b82f6",
    text: "#0a0a0a",
    tint: "#60a5fa2e",
};

/// Installs the themes and makes the current one follow the system appearance.
pub(crate) fn install(cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let light = Rc::new(themed(registry.default_light_theme(), &LIGHT));
    let dark = Rc::new(themed(registry.default_dark_theme(), &DARK));
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    Theme::sync_system_appearance(None, cx);
}

/// Makes `window` change the theme when the system changes its appearance, for as long as the
/// returned subscription lives.
pub(crate) fn follow_the_system(window: &Window) -> Subscription {
    window.observe_window_appearance(|window, cx| {
        Theme::sync_system_appearance(Some(window), cx);
    })
}

/// `base` with the type, shape and accent of the visual language.
fn themed(base: &ThemeConfig, accent: &Accent) -> ThemeConfig {
    let mut config = base.clone();
    config.font_size = Some(TEXT_SIZE);
    config.mono_font_size = Some(MONO_SIZE);
    config.radius = Some(RADIUS_SIZE);
    config.radius_lg = Some(RADIUS_LARGE_SIZE);
    config.shadow = Some(false);
    let colors = &mut config.colors;
    colors.primary = Some(accent.solid.into());
    colors.primary_hover = Some(accent.hover.into());
    colors.primary_active = Some(accent.active.into());
    colors.primary_foreground = Some(accent.text.into());
    colors.ring = Some(accent.solid.into());
    colors.selection = Some(accent.tint.into());
    colors.list_active = Some(accent.tint.into());
    colors.list_active_border = Some(accent.solid.into());
    colors.table_active = Some(accent.tint.into());
    colors.table_active_border = Some(accent.solid.into());
    config
}

#[cfg(test)]
mod tests;
