use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{Hsla, TestAppContext, px};

use super::*;

/// The relative luminance of a colour, as WCAG defines it.
fn luminance(colour: Hsla) -> f32 {
    let rgb = colour.to_rgb();
    let channel = |value: f32| {
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let (red, green, blue) = (channel(rgb.r), channel(rgb.g), channel(rgb.b));
    0.0722_f32.mul_add(blue, 0.7152_f32.mul_add(green, 0.2126 * red))
}

/// The contrast ratio of two colours, from 1 to 21.
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// An app set up as aeri sets it up, once.
fn started(cx: &TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        install(cx);
    });
}

fn changed(cx: &TestAppContext, mode: ThemeMode) {
    cx.update(|cx| Theme::change(mode, None, cx));
}

#[gpui_kit::test]
fn both_appearances_carry_the_type_shape_and_accent_of_the_visual_language(cx: &TestAppContext) {
    started(cx);
    for (mode, accent) in [(ThemeMode::Light, &LIGHT), (ThemeMode::Dark, &DARK)] {
        changed(cx, mode);

        cx.update(|cx| {
            let theme = Theme::global(cx);
            assert_eq!(theme.font_size, px(TEXT_SIZE), "{mode:?}");
            assert_eq!(theme.mono_font_size, px(MONO_SIZE), "{mode:?}");
            assert_eq!(theme.radius, px(4.0), "{mode:?}");
            assert_eq!(theme.radius_lg, px(6.0), "{mode:?}");
            assert!(!theme.shadow, "{mode:?}");
            let solid = Hsla::from(gpui_kit::rgb(
                u32::from_str_radix(&accent.solid[1..], 16).expect("a hex colour"),
            ));
            assert_eq!(theme.primary, solid, "{mode:?}");
            assert_eq!(theme.ring, solid, "{mode:?}");
            assert_eq!(theme.list_active_border, solid, "{mode:?}");
        });
    }
}

#[gpui_kit::test]
fn the_accent_is_readable_in_both_appearances(cx: &TestAppContext) {
    started(cx);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        changed(cx, mode);

        cx.update(|cx| {
            let theme = Theme::global(cx);
            let text_on_accent = contrast(theme.primary_foreground, theme.primary);
            let accent_on_background = contrast(theme.primary, theme.background);
            assert!(
                text_on_accent >= 4.5,
                "{mode:?}: text on the accent is {text_on_accent:.2}:1"
            );
            assert!(
                accent_on_background >= 3.0,
                "{mode:?}: the accent on the background is {accent_on_background:.2}:1"
            );
        });
    }
}

#[test]
fn contrast_is_one_for_equal_colours_and_twenty_one_for_black_on_white() {
    let white = Hsla::white();
    let black = Hsla::black();

    assert!((contrast(white, white) - 1.0).abs() < 1e-4);
    assert!((contrast(white, black) - 21.0).abs() < 1e-3);
}
