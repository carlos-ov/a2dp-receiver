//! Light and dark palettes ported from the upstream WPF themes.
//!
//! Every token in `Light.xaml` / `Dark.xaml` has a counterpart here. The egui
//! `Visuals` mapping uses the window, card, text, accent, control, and status
//! colors; the banner and error tokens are kept for the message bar and future
//! widgets so the two themes stay complete.

use a2dp_core::ConnectionTone;
use a2dp_windows::Theme;
use eframe::egui::{Color32, Stroke, Visuals};

/// A complete light or dark palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Window background.
    pub window_background: Color32,
    /// Card/panel background.
    pub card_background: Color32,
    /// Card border.
    pub card_border: Color32,
    /// Separator and faint fill.
    pub divider: Color32,
    /// Primary text.
    pub text_primary: Color32,
    /// Secondary text.
    pub text_secondary: Color32,
    /// Disabled text.
    pub text_disabled: Color32,
    /// Accent.
    pub accent: Color32,
    /// Hovered accent.
    pub accent_hover: Color32,
    /// Pressed accent.
    pub accent_pressed: Color32,
    /// Text on the accent.
    pub accent_foreground: Color32,
    /// Control background.
    pub control_background: Color32,
    /// Control border.
    pub control_border: Color32,
    /// Hovered control.
    pub control_hover: Color32,
    /// Pressed control.
    pub control_pressed: Color32,
    /// Healthy status.
    pub status_ok: Color32,
    /// Warning status.
    pub status_warning: Color32,
    /// Error status.
    pub status_error: Color32,
    /// Neutral status.
    pub status_neutral: Color32,
    /// Message banner background.
    pub banner_background: Color32,
    /// Message banner border.
    pub banner_border: Color32,
}

/// The upstream light palette.
pub const LIGHT: Palette = Palette {
    window_background: Color32::from_rgb(0xF3, 0xF3, 0xF3),
    card_background: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    card_border: Color32::from_rgb(0xE1, 0xE1, 0xE1),
    divider: Color32::from_rgb(0xE8, 0xE8, 0xE8),
    text_primary: Color32::from_rgb(0x1A, 0x1A, 0x1A),
    text_secondary: Color32::from_rgb(0x56, 0x56, 0x56),
    text_disabled: Color32::from_rgb(0x8C, 0x8C, 0x8C),
    accent: Color32::from_rgb(0x2C, 0x6B, 0xA8),
    accent_hover: Color32::from_rgb(0x25, 0x5C, 0x92),
    accent_pressed: Color32::from_rgb(0x1E, 0x4D, 0x7C),
    accent_foreground: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    control_background: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    control_border: Color32::from_rgb(0xCC, 0xCC, 0xCC),
    control_hover: Color32::from_rgb(0xF0, 0xF0, 0xF0),
    control_pressed: Color32::from_rgb(0xE4, 0xE4, 0xE4),
    status_ok: Color32::from_rgb(0x0E, 0x7A, 0x26),
    status_warning: Color32::from_rgb(0x8A, 0x53, 0x00),
    status_error: Color32::from_rgb(0xC4, 0x2B, 0x1C),
    status_neutral: Color32::from_rgb(0x6B, 0x6B, 0x6B),
    banner_background: Color32::from_rgb(0xFF, 0xF4, 0xCE),
    banner_border: Color32::from_rgb(0xD9, 0xBE, 0x6A),
};

/// The upstream dark palette.
pub const DARK: Palette = Palette {
    window_background: Color32::from_rgb(0x1F, 0x1F, 0x1F),
    card_background: Color32::from_rgb(0x2A, 0x2A, 0x2A),
    card_border: Color32::from_rgb(0x3C, 0x3C, 0x3C),
    divider: Color32::from_rgb(0x38, 0x38, 0x38),
    text_primary: Color32::from_rgb(0xF2, 0xF2, 0xF2),
    text_secondary: Color32::from_rgb(0xAB, 0xAB, 0xAB),
    text_disabled: Color32::from_rgb(0x76, 0x76, 0x76),
    accent: Color32::from_rgb(0x5A, 0x9F, 0xD9),
    accent_hover: Color32::from_rgb(0x6F, 0xAF, 0xE2),
    accent_pressed: Color32::from_rgb(0x4A, 0x8C, 0xC4),
    accent_foreground: Color32::from_rgb(0x10, 0x1A, 0x22),
    control_background: Color32::from_rgb(0x33, 0x33, 0x33),
    control_border: Color32::from_rgb(0x4A, 0x4A, 0x4A),
    control_hover: Color32::from_rgb(0x3D, 0x3D, 0x3D),
    control_pressed: Color32::from_rgb(0x2C, 0x2C, 0x2C),
    status_ok: Color32::from_rgb(0x5F, 0xD0, 0x68),
    status_warning: Color32::from_rgb(0xF0, 0xC0, 0x5A),
    status_error: Color32::from_rgb(0xFF, 0x8A, 0x96),
    status_neutral: Color32::from_rgb(0xA0, 0xA0, 0xA0),
    banner_background: Color32::from_rgb(0x3A, 0x33, 0x20),
    banner_border: Color32::from_rgb(0x6E, 0x5F, 0x2E),
};

/// Returns the palette for a Windows theme.
pub const fn palette(theme: Theme) -> Palette {
    match theme {
        Theme::Light => LIGHT,
        Theme::Dark => DARK,
    }
}

/// Builds egui visuals from the upstream palette.
pub fn visuals(theme: Theme) -> Visuals {
    let palette = palette(theme);
    let mut visuals = match theme {
        Theme::Light => Visuals::light(),
        Theme::Dark => Visuals::dark(),
    };

    visuals.override_text_color = Some(palette.text_primary);
    visuals.weak_text_color = Some(palette.text_secondary);
    visuals.panel_fill = palette.window_background;
    visuals.window_fill = palette.card_background;
    visuals.window_stroke = Stroke::new(1.0, palette.card_border);
    visuals.faint_bg_color = palette.divider;
    visuals.extreme_bg_color = palette.control_background;
    visuals.selection.bg_fill = palette.accent;
    visuals.selection.stroke = Stroke::new(1.0, palette.accent_foreground);
    visuals.hyperlink_color = palette.accent;

    visuals.widgets.noninteractive.bg_fill = palette.card_background;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.card_border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text_primary);

    visuals.widgets.inactive.bg_fill = palette.control_background;
    visuals.widgets.inactive.weak_bg_fill = palette.control_background;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.control_border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette.text_primary);

    visuals.widgets.hovered.bg_fill = palette.control_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.control_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette.accent_hover);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, palette.text_primary);

    visuals.widgets.active.bg_fill = palette.control_pressed;
    visuals.widgets.active.weak_bg_fill = palette.control_pressed;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, palette.accent_pressed);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, palette.text_primary);

    visuals.widgets.open = visuals.widgets.active;

    visuals
}

/// The status color for a connection tone.
pub const fn tone_color(tone: ConnectionTone, palette: &Palette) -> Color32 {
    match tone {
        ConnectionTone::Ok => palette.status_ok,
        ConnectionTone::Warning => palette.status_warning,
        ConnectionTone::Progress => palette.accent,
        ConnectionTone::Neutral => palette.status_neutral,
    }
}

/// The color used for a warning or error message.
pub const fn warning_color(palette: &Palette) -> Color32 {
    palette.status_warning
}

/// The color used for a successful action such as Copy.
pub const fn success_color(palette: &Palette) -> Color32 {
    palette.status_ok
}

#[cfg(test)]
mod tests {
    use super::{DARK, LIGHT, palette, visuals};
    use a2dp_core::ConnectionTone;
    use a2dp_windows::Theme;
    use eframe::egui::Color32;

    #[test]
    fn the_light_palette_matches_the_upstream_tokens() {
        assert_eq!(LIGHT.window_background, Color32::from_rgb(0xF3, 0xF3, 0xF3));
        assert_eq!(LIGHT.card_background, Color32::from_rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(LIGHT.text_primary, Color32::from_rgb(0x1A, 0x1A, 0x1A));
        assert_eq!(LIGHT.accent, Color32::from_rgb(0x2C, 0x6B, 0xA8));
        assert_eq!(LIGHT.status_ok, Color32::from_rgb(0x0E, 0x7A, 0x26));
        assert_eq!(LIGHT.banner_border, Color32::from_rgb(0xD9, 0xBE, 0x6A));
    }

    #[test]
    fn the_dark_palette_matches_the_upstream_tokens() {
        assert_eq!(DARK.window_background, Color32::from_rgb(0x1F, 0x1F, 0x1F));
        assert_eq!(DARK.card_background, Color32::from_rgb(0x2A, 0x2A, 0x2A));
        assert_eq!(DARK.text_primary, Color32::from_rgb(0xF2, 0xF2, 0xF2));
        assert_eq!(DARK.accent, Color32::from_rgb(0x5A, 0x9F, 0xD9));
        assert_eq!(DARK.status_ok, Color32::from_rgb(0x5F, 0xD0, 0x68));
        assert_eq!(DARK.banner_border, Color32::from_rgb(0x6E, 0x5F, 0x2E));
    }

    #[test]
    fn palette_and_visuals_follow_the_theme() {
        assert_eq!(palette(Theme::Light), LIGHT);
        assert_eq!(palette(Theme::Dark), DARK);

        let light = visuals(Theme::Light);
        let dark = visuals(Theme::Dark);
        assert!(!light.dark_mode);
        assert!(dark.dark_mode);
        assert_eq!(light.panel_fill, LIGHT.window_background);
        assert_eq!(dark.panel_fill, DARK.window_background);
    }

    #[test]
    fn every_tone_has_a_distinct_status_color() {
        let colors = [
            super::tone_color(ConnectionTone::Ok, &LIGHT),
            super::tone_color(ConnectionTone::Warning, &LIGHT),
            super::tone_color(ConnectionTone::Progress, &LIGHT),
            super::tone_color(ConnectionTone::Neutral, &LIGHT),
        ];

        for (index, color) in colors.iter().enumerate() {
            for other in colors.iter().skip(index + 1) {
                assert_ne!(color, other);
            }
        }
    }
}
